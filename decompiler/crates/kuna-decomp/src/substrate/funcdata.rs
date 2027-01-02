//! Per-function IR ownership and mutation, from `decompiler/cpp/funcdata.{hh,cc}`.
//!
//! [`Funcdata`] owns the [`VarnodeBank`], [`PcodeOpBank`] and basic/structured
//! [`BlockGraph`]s. Its helpers coordinate cross-arena changes, including block
//! operation lists and the Varnode bank's read-replacement and definition lookup
//! callbacks. [`ArchHandle`] shares configuration and engine services.
//!
//! The live local map is [`ScopeLocal`](crate::varmap::ScopeLocal), and the
//! prototype is [`FuncProto`]. Variable properties, coverage and phase state
//! are maintained by the implementations below, not deferred placeholders.
//!
//! # The Funcdata impl map
//!
//! `Funcdata` is one struct with its impl blocks split by owning phase — the
//! split IS the documentation of which phase mutates what:
//!
//! - `substrate/funcdata.rs`          — construction, arenas, core accessors
//! - `substrate/funcdata_op.rs`       — op creation/mutation primitives
//! - `substrate/funcdata_varnode.rs`  — varnode creation/lookup primitives
//! - `substrate/funcdata_block.rs`    — CFG surgery + the jump-table drivers
//! - `substrate/funcdata_encode.rs`   — marshaling
//! - `substrate/funcdata_printraw.rs` — raw printing
//! - `p2_lift/funcdata_resolveflow.rs`— flow resolution (P2)
//! - `p5_types/funcdata_union.rs`     — union facet resolution (P5)
//! - `p6_variables/funcdata_facing.rs`, `funcdata_merge.rs`,
//!   `funcdata_spacebase.rs`          — variable/merge/stack tiers (P6)
//! - `p9_emit/coreaction_casts.rs`    — cast insertion hooks (P9)

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::types::{int2, int4, uint4, uint8, uintm, Wrap};

use crate::block::{block_flags, BasicData, BlockGraph, BlockKind, FlowBlock};
use crate::fspec::{FuncCallSpecs, FuncProto, ParamActive};
use crate::op::PcodeOpBank;
use crate::context::{ArchHandle, BlockId, OpId, VarnodeId};
use crate::varnode::{DefOpInfo, VarnodeBank};

/// Boolean properties associated with a [`Funcdata`] (C++ anonymous `enum` in
/// `class Funcdata`, `funcdata.hh:57-74`).
///
/// Verbatim transcription of the C++ flag bits.
pub mod funcdata_flags {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint4;

    /// Set if Varnodes have HighVariables assigned
    pub const highlevel_on: uint4 = 1;
    /// Set if Basic blocks have been generated
    pub const blocks_generated: uint4 = 2;
    /// Set if at least one basic block is currently unreachable
    pub const blocks_unreachable: uint4 = 4;
    /// Set if processing has started
    pub const processing_started: uint4 = 8;
    /// Set if processing completed
    pub const processing_complete: uint4 = 0x10;
    /// Set if data-type analysis will be performed
    pub const typerecovery_on: uint4 = 0x20;
    /// Set if data-type recovery is started
    pub const typerecovery_start: uint4 = 0x40;
    /// Set if there is no code available for this function
    pub const no_code: uint4 = 0x80;
    /// Set if \b this Funcdata object is dedicated to jump-table recovery
    pub const jumptablerecovery_on: uint4 = 0x100;
    /// Don't try to recover jump-tables, always truncate
    pub const jumptablerecovery_dont: uint4 = 0x200;
    /// Analysis must be restarted (because of new override info)
    pub const restart_pending: uint4 = 0x400;
    /// Set if function contains unimplemented instructions
    pub const unimplemented_present: uint4 = 0x800;
    /// Set if function flowed into bad data
    pub const baddata_present: uint4 = 0x1000;
    /// Set if we are performing double precision recovery
    pub const double_precis_on: uint4 = 0x2000;
    /// Set if data-type propagation passes reached maximum
    pub const typerecovery_exceeded: uint4 = 0x4000;
    /// Set if normalization will be performed
    pub const normalization_on: uint4 = 0x8000;
    /// (kuna `loweredswitch auto`) Simplification dropped a call this pass lifted.
    pub const kuna_dropped_call: uint4 = 0x10000;
    /// (kuna `loweredswitch auto`) Detection's restart request is the latest.
    pub const kuna_install_probe: uint4 = 0x20000;
}

/// \brief Container for data structures associated with a single function
/// (C++ `class Funcdata`, `funcdata.hh:56`).
///
/// Holds the primary data structures for decompiling a function: control-flow
/// ([`bblocks`](Funcdata::bblocks_ref)/[`sblocks`](Funcdata::sblocks_ref)),
/// data-flow ([`vbank`](Funcdata::vbank)/[`obank`](Funcdata::obank)), and the
/// flag/phase state machine.  Most W4+ subsystems (`heritage`, `covermerge`,
/// `activeoutput`, `localoverride`, `qlst`) are seam-noted and omitted until
/// their waves; the `unionMap` (`union_map`) union-field resolution cache is
/// ported (W8, [`crate::funcdata_union`]) and the `lanedMap` ([`laned_map`])
/// laned-register access map is ported (W10, [`ActionLaneDivide`]).
///
/// [`laned_map`]: Funcdata
/// [`ActionLaneDivide`]: crate::coreaction_render::ActionLaneDivide
///
/// Sort key for [`Funcdata::laned_map`], the faithful transcription of the C++
/// `VarnodeData::operator<` (`pcoderaw.hh:67`): space index ascending, offset
/// ascending, then BIG sizes first.  The size component is wrapped in
/// [`std::cmp::Reverse`] so the derived [`Ord`] yields the descending-size
/// ordering of the C++ `return (size > op2.size)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LanedKey {
    /// `space->getIndex()` (C++ first comparison key).
    space_index: int4,
    /// `offset` (C++ second comparison key).
    offset: u64,
    /// `size`, reversed so larger sizes sort first (C++ `size > op2.size`).
    size_rev: std::cmp::Reverse<u32>,
}

impl LanedKey {
    /// Build the key from a storage `(addr, size)`, mirroring how the C++ fills a
    /// `VarnodeData{space, offset, size}` before inserting into `lanedMap`.
    pub(crate) fn new(addr: &Address, size: int4) -> LanedKey {
        let space_index = addr.get_space().map(|s| s.get_index() as int4).unwrap_or(0);
        LanedKey {
            space_index,
            offset: addr.get_offset(),
            size_rev: std::cmp::Reverse(size as u32),
        }
    }
}

/// (kuna `framelayout`) One recovered stack-frame slot: the name, data type and
/// byte size a `restructure_varnode` pass gave it.
///
/// Recorded per pass into [`Funcdata::record_frame_slots`] so a slot that a later
/// pass's dataflow folded away is still reportable on the `decompile-all --json`
/// `variables` surface.  Carries no IR identity -- it is a description of the
/// frame, not a Varnode.
#[derive(Clone, Debug)]
pub struct FrameSlot {
    /// The symbol name the pass minted (`local_18`, `v3`, ...).
    pub name: String,
    /// The recovered data type.
    pub dtype: std::rc::Rc<crate::dtype::Datatype>,
    /// Byte size of the slot.
    pub size: int4,
}

/// (kuna `--assert`) A local-scope Symbol a `name`/`type` directive touched on
/// this pass: see [`Funcdata::kuna_directive_symbols`].
#[derive(Clone, Debug)]
pub struct DirectiveSymbol {
    pub symbol: crate::database::SymbolId,
    /// The identifier the pass printed for the variable the Symbol stands for.
    pub printed: String,
    /// For a Symbol a directive mapped over a register-resident local, that
    /// storage, width and analysis-local high identity. The identity is used only
    /// within the batch; replay continues to use the scoped definition witness.
    pub bound: Option<(Address, int4, crate::context::HighVariableId)>,
    /// Did a `type` directive in the batch retype it.
    pub retyped: bool,
    /// The type a `type` directive gave the whole printed variable, when it keeps
    /// the variable's width and kind (`kuna_stablenames::retypes_as_unit`).
    pub unit_type: Option<crate::kuna_stablenames::UnitRetype>,
    /// The width the stack local was declared at before a `type` directive gave it a scalar
    /// of another one (`p3_dataflow/kuna_resizedlocal.rs`).
    pub resized: Option<int4>,
}

/// (kuna `structheadless`) Per-function state of the headless-record rule.
#[derive(Default)]
struct HeadlessState {
    /// The pointer type each parameter a headless record was installed over
    /// had just before: storage, size, type.
    priors: Vec<(Address, int4, Rc<crate::dtype::Datatype>)>,
    /// The call inputs a record view cast was put on: call, slot, the type the
    /// value had before the cast and the one it is cast to.
    view_casts: Vec<(OpId, int4, [Rc<crate::dtype::Datatype>; 2])>,
}

pub struct Funcdata {
    /// (kuna `switchextent`) The jump tables the function's extent dispatches
    /// through, and those a Swift enum's case indexes, once a flow with a
    /// computed jump decoded it (`p2_lift/kuna_switchextent.rs`).
    pub(crate) kuna_extent_tables: Option<std::rc::Rc<crate::kuna_switchextent::ExtentTables>>,
    /// (kuna `switchextent`) The tables of the functions after this one, once
    /// a table that is the function's last asked for them.
    pub(crate) kuna_later_tables: Option<std::rc::Rc<Vec<u64>>>,
    /// (kuna `switchextent`) The table whose sanity check asked the flow for
    /// [`Self::kuna_later_tables`], shared with the jump-table partial.
    pub(crate) kuna_later_wanted: std::rc::Rc<std::cell::Cell<Option<u64>>>,
    pub(crate) open_dispatch_returns: Vec<crate::p2_lift::kuna_opendispatch::ReturnGuard>,
    /// Proven Thumb returns and their branch-target registers.
    pub(crate) kuna_thumb_links: Vec<(crate::context::OpId, Address)>,
    pub(crate) kuna_x87_empty_returns: Vec<Address>,
    /// (kuna `flagwidth`) The zero tests each instruction performs, read from
    /// its raw p-code before simplification (`p3_dataflow/kuna_flagwidth.rs`).
    pub(crate) kuna_flag_tests: Box<crate::kuna_flagwidth::FlagTests>,
    /// (kuna `rulecache`) The subvariable traces that declined in this rule-pool
    /// run (`p3_dataflow/kuna_rulecache.rs`).
    pub(crate) rule_cache: crate::p3_dataflow::kuna_rulecache::RuleCache,
    /// (kuna `varargsave`) Set when the first heritage pass folded this
    /// function's variadic register-save prologue (`p4_calls/kuna_varargsave.rs`).
    pub(crate) kuna_vararg_save: bool,
    /// (kuna `varargsave`) The first unnamed general and vector argument register
    /// of a register-save prologue that matched but was not folded: the function
    /// is variadic, and the registers it saves from these on are no parameters.
    pub(crate) kuna_vararg_named: Option<(u32, u32)>,
    /// (kuna `varargsave`) Set where a matched prologue's `va_list` puts a named
    /// argument on the stack that the recovered prototype does not hold: the
    /// named list is then not the whole one, and the list the function files
    /// for its callers says so (`NamedParams::stack_named`), so they refuse
    /// every argument past it.
    pub(crate) kuna_vararg_incomplete: bool,
    /// (kuna `varargsave`) The bytes of named arguments on the stack that a
    /// matched prologue's `va_list` states, until the recovered prototype shows
    /// whether it holds them (`kuna_varargsave::mark_variadic`).
    pub(crate) kuna_vararg_named_stack: Option<i64>,
    /// (kuna `varargsave`) The first unnamed general and vector argument register
    /// of any matched register-save prologue, folded or not, from which a
    /// variadic function's statement says what its named list proves.
    pub(crate) kuna_vararg_layout: Option<(u32, u32)>,
    /// (kuna `passthrough`) Each argument a call's binding refused, as the CALL
    /// op and the argument's storage: one no slot of the callee's stated list
    /// binds truthfully, which the C names in a warning at the call
    /// (`p4_calls/kuna_passthrough.rs`, `warn_refused`). A host that reads the
    /// analysed function learns from it that the call's list is incomplete.
    kuna_refused_args: Vec<(crate::context::OpId, Address, int4, String)>,
    /// (kuna `passthrough`) Each CALL op whose binding could not rewrite its
    /// inputs: the op keeps its old inputs, which the binding found are not
    /// bound to their slots, and every one of them is in `kuna_refused_args`.
    kuna_unbound_calls: Vec<crate::context::OpId>,
    /// (kuna `passthrough`) For each CALL op the binding refused an argument of,
    /// how many of its inputs after the target are bound at their true places:
    /// all of them once the refused ones are removed, none where the binding
    /// could not rewrite the inputs.
    kuna_bound_arguments: Vec<(crate::context::OpId, u32)>,
    /// (kuna `passthrough`) The registers a CALL op returns the later members of
    /// a float struct in, where the next call takes them: written by the call,
    /// though its convention's effect list does not say so.
    kuna_returned_members: Vec<(crate::context::OpId, Address, int4)>,
    /// The single positional result entry, before copies change the RETURN operand.
    pub(crate) kuna_result_entry: Option<usize>,
    /// (kuna) The argument registers the first heritage saw spilled to their
    /// Windows x64 home slots (`p4_calls/kuna_homespill.rs`).
    pub(crate) kuna_home_spills: Vec<(Address, int4)>,
    /// (kuna `arraysize`) The frame offsets whose address a call held where an
    /// argument goes and its recovered list dropped (`p6_variables/kuna_splitinit.rs`).
    pub(crate) kuna_dropped_frame_args: Vec<i64>,
    /// (kuna) The undeclared argument registers the first heritage saw written
    /// for each locked call (`p4_calls/kuna_lockedcallargs.rs`).
    pub(crate) kuna_locked_call_writes: Vec<crate::kuna_lockedcallargs::UndeclaredWrites>,
    /// (kuna) The instructions whose `INT_AND` realigns the frame, recorded at
    /// the first heritage pass (`p3_dataflow/kuna_framealign.rs`).
    pub(crate) kuna_frame_realigns: Vec<Address>,
    /// (kuna) Whether the function subtracts the entry stack pointer from the
    /// realigned one, so [`Self::kuna_frame_realigns`] keep their masks.
    pub(crate) kuna_frame_bases_subtracted: bool,
    pub(crate) kuna_frame_rounding_assumed: std::cell::Cell<bool>,
    pub(crate) kuna_mba_rewrote: bool,
    pub(crate) kuna_mba_rewrites: u32,
    pub(crate) kuna_mba_merged_copies: crate::kuna_fasthash::FxHashSet<OpId>,
    pub(crate) kuna_mba_work: std::cell::Cell<u64>,
    pub(crate) kuna_mba_effort: std::cell::Cell<u64>,
    pub(crate) kuna_mba_round: std::cell::Cell<crate::kuna_mba::Round>,
    pub(crate) kuna_folded_reads: crate::kuna_foldedreads::FoldedReads,
    /// (kuna) Whether the image says a call enters the function, read once
    /// (`p3_dataflow/kuna_framealign.rs`).
    pub(crate) kuna_call_entered: std::cell::Cell<Option<bool>>,
    /// (kuna) Whether the stack pointer takes the frame register's entry value,
    /// recorded at the first heritage pass (`p3_dataflow/kuna_framealign.rs`).
    pub(crate) kuna_frame_inherited: bool,
    /// (kuna `coverage`) The bytes of every instruction the flow decoded
    /// ([`crate::flow::decoded_ranges`]).
    pub(crate) kuna_flow_ranges: Vec<(u64, u64)>,
    /// (kuna `retbranch`) Addresses of the CBRANCHes whose target is the next
    /// instruction, recorded after the flow (`p3_dataflow/kuna_retbranch.rs`).
    pub(crate) kuna_skip_branches: std::collections::BTreeSet<u64>,
    /// (kuna `flowgraph`) The instruction-level control-flow graph of the flow
    /// ([`crate::kuna_flowgraph::capture`]).
    pub(crate) kuna_flow_graph: Option<std::sync::Arc<crate::kuna_flowgraph::FlowGraph>>,
    /// (kuna) Why the current structure tree is incomplete, if it is. Reported once
    /// the tree is final, since an earlier one can fail and be built again.
    pub(crate) kuna_structure_failure: Option<String>,
    /// (kuna `stackguard fold`) The reads of the TLS base a removed canary check
    /// loaded the canary through.
    pub(crate) kuna_guard_reads: std::collections::BTreeSet<OpId>,
    /// (kuna) Whether the function's code is unoptimized, decided once after
    /// the first heritage pass, or kept before it from the pass a re-rolled
    /// switch rewrote (`p3_dataflow/kuna_unoptimized.rs`).
    pub(crate) kuna_unoptimized: Option<bool>,
    /// (kuna `dedupitetail latch`) Loop latches joined so far, and whether this
    /// decompile runs without the join (`p8_structure/kuna_latchjoin.rs`).
    pub(crate) kuna_latch_joins: u32,
    /// (kuna `testjoin`) How many of those joins were test joins.
    pub(crate) kuna_test_joins: u32,
    pub(crate) kuna_latch_join_withdrawn: bool,
    /// (kuna `dedupitetail thread`) Latch tests put back so far, and whether this
    /// decompile runs without putting them back (`p8_structure/kuna_latchthread.rs`).
    pub(crate) kuna_latch_threads: u32,
    pub(crate) kuna_latch_thread_withdrawn: bool,
    /// The blocks the joined latches were placed in.
    pub(crate) kuna_latch_blocks: Vec<crate::context::BlockId>,
    /// (kuna testjoin) The blocks `kuna_testjoin` joined two test copies into.
    pub(crate) kuna_test_blocks: Vec<crate::context::BlockId>,
    /// (kuna) Whether the pass that decided `kuna_unoptimized` saw the
    /// function address its frame through a frame pointer.
    pub(crate) kuna_frame_pointer: bool,
    /// (kuna `returndup auto`) The return statements read at the first
    /// heritage pass (`p8_structure/kuna_o0returns.rs`).
    pub(crate) kuna_o0returns: Option<Box<crate::p8_structure::kuna_o0returns::Record>>,
    /// (kuna `iteregion auto`) The conditional values read at the first
    /// heritage pass (`p8_structure/kuna_o0select.rs`).
    pub(crate) kuna_o0select: Option<Box<crate::p8_structure::kuna_o0select::Record>>,
    /// (kuna `loweredswitch auto`) How the conditional branches of an
    /// unoptimized function were compiled, read at the first heritage pass
    /// (`p2_lift/kuna_o0switch.rs`).
    pub(crate) kuna_o0switch: Option<Box<crate::p2_lift::kuna_o0switch::Record>>,
    /// (kuna `loopcontinue auto`) The jump statements read at the first
    /// heritage pass (`p8_structure/kuna_o0jumps.rs`).
    pub(crate) kuna_o0jumps: Option<Box<crate::p8_structure::kuna_o0jumps::Record>>,
    /// (kuna `gotoreduce auto`) The goto statements read at the first heritage
    /// pass (`p8_structure/kuna_o0gotos.rs`).
    pub(crate) kuna_o0gotos: Option<Box<crate::p8_structure::kuna_o0gotos::Record>>,
    pub(crate) kuna_fpu_trunc_views: Vec<OpId>,
    /// Materialized allocation operations and their native lifetime-end blocks.
    pub(crate) kuna_stack_scopes: Vec<(OpId, BlockId)>,
    /// Entry stores read through a post-call join, not a direct SSA use.
    pub(crate) joined_frame_stores: Vec<VarnodeId>,
    /// Native restore values retained while call-input recovery is incomplete.
    pub(crate) kuna_stack_scope_holds: Vec<VarnodeId>,
    /// Native call-SP values retained only during dynamic stack recovery.
    pub(crate) kuna_stack_call_sp: std::collections::BTreeMap<OpId, Option<VarnodeId>>,
    /// Allocation recovery is off for this function (survives `clear`).
    kuna_stack_alloc_withdrawn: bool,
    /// Recovery changed this analysis without materializing an allocation.
    kuna_stack_alloc_spoiled: Option<Option<String>>,
    /// Recovery or the stack alias gather changed this analysis.
    kuna_stack_alloc_touched: std::cell::Cell<bool>,
    /// An allocation was materialized in this analysis.
    kuna_stack_alloc_settled: bool,
    /// This analysis's allocation and decline notes, stated as header warnings
    /// once the pipeline is done: a restarted pass recomputes them.
    kuna_stack_alloc_notes: Vec<String>,
    /// Boolean properties associated with \b this function (C++ `flags`)
    flags: uint4,
    /// Creation index of first Varnode created after start of cleanup
    /// (C++ `clean_up_index`)
    clean_up_index: uint4,
    /// Creation index of first Varnode created after HighVariables are created
    /// (C++ `high_level_index`)
    high_level_index: uint4,
    /// Creation index of first Varnode created after ActionSetCasts
    /// (C++ `cast_phase_index`)
    cast_phase_index: uint4,
    /// Minimum Varnode size to check as LanedRegister (C++ `minLanedSize`)
    min_laned_size: int4,
    /// Current storage locations which may be laned registers (C++
    /// `Funcdata::lanedMap`, a `map<VarnodeData,const LanedRegister *>`).
    ///
    /// Keyed by `(space-index, offset, Reverse(size))` — the faithful transcription
    /// of `VarnodeData::operator<` (space index ascending, offset ascending, BIG
    /// sizes first).  The value is the matching [`LanedRegister`](crate::transform::LanedRegister),
    /// cloned from the architecture's immutable `lanerecords` (the C++ stores the
    /// `const LanedRegister *`).  Populated by [`check_for_laned_register`] when a
    /// laned-register-sized Varnode is created and read/cleared by
    /// `ActionLaneDivide`.
    ///
    /// [`check_for_laned_register`]: crate::funcdata::Funcdata::check_for_laned_register
    ///
    /// The value carries the storage `Address` and byte `size` (the C++
    /// `VarnodeData` the key was built from) alongside the matching record, so
    /// `ActionLaneDivide` can recover the `(addr, sz)` pair to iterate the
    /// Varnodes at that location (the C++ reads them off the `VarnodeData` key).
    laned_map: std::collections::BTreeMap<LanedKey, (Address, int4, crate::transform::LanedRegister)>,
    /// Number of bytes of binary data in function body (C++ `size`)
    size: int4,
    /// Global configuration data (C++ `glb`).  // STUB(W4)
    glb: ArchHandle,
    /// Name of function (C++ `name`)
    name: String,
    /// Name to display in output (C++ `displayName`)
    display_name: String,
    /// Starting code address of binary data (C++ `baseaddr`)
    baseaddr: Address,
    /// Prototype of this function (C++ `funcp`).  The real [`crate::fspec::FuncProto`]
    /// (W10 un-seam): proto-recovery actions read/mutate the recovered model,
    /// lock state, and (via [`Self::get_active_output`]) the return-value trials.
    funcp: FuncProto,
    /// Data for assessing which return values are produced by \b this function
    /// (C++ `activeoutput`); `None` until [`Self::init_active_output`] turns on
    /// the proto-recovery output gathering (`ActionPrototypeTypes`).
    activeoutput: Option<ParamActive>,
    /// Local variables (symbols in the function scope) (C++ `localmap`, a
    /// `ScopeLocal *`).  `None` when filled in by decode.
    ///
    /// In C++ the `ScopeLocal` is a child of `glb->symboltab`; the merged Rust
    /// tree carries the global `Database` on the console `Architecture` (not on
    /// `glb`), so the `ScopeLocal` owns its own self-contained `Database` — see
    /// [`crate::varmap::ScopeLocal`].  The IR-mutating restructure/sync over the
    /// live varnode graph remains a documented seam (LOSS-109).
    localmap: Option<crate::varmap::ScopeLocal>,
    /// (kuna `framelayout`) Every stack-frame slot any `restructure_varnode` pass
    /// ever recovered, keyed by signed stack offset -> `(name, type, size)`.
    ///
    /// `restructure_varnode` re-derives the frame from the LIVE stack Varnodes on
    /// every pass and clears the previous pass's unlocked symbols first, so a slot
    /// whose store/load pair the dataflow later folded into a COPY (and then away)
    /// is present in an early layout and absent from the final one.  The emitted C
    /// is right to drop it -- there is no longer an expression to declare -- but the
    /// *frame* still has it, and the `decompile-all --json` `variables` surface is
    /// meant to report the recovered frame, the way IDA's stack view and Binary
    /// Ninja's variable list do.  This side table accumulates the union so
    /// `extract_variables` can report it; it never feeds back into the IR.
    frame_slots: std::cell::RefCell<std::collections::BTreeMap<i64, FrameSlot>>,
    /// (kuna `slotptr`) What each `restructure_varnode` pass saw stored into, and
    /// touched in, the stack frame; read only by `extract_variables`.
    slot_evidence: std::cell::RefCell<crate::kuna_slotptr::SlotEvidence>,
    /// (kuna `castobject`) Every stack object a `restructure_varnode` pass
    /// re-declared, as `(offset, size, type)`; read by
    /// [`crate::kuna_castobject::reconcile`] once the variables are merged.
    cast_objects: std::cell::RefCell<Vec<(kuna_base::types::uintb, int4, std::rc::Rc<crate::dtype::Datatype>)>>,
    /// (kuna `libctypes`) The frame slots a `restructure_varnode` pass gave back
    /// a libc record, as (signed offset, record name); later passes give them
    /// back too ([`crate::p6_variables::kuna_libcslot::release_shared`]).
    libc_released: std::cell::RefCell<Vec<(i64, String)>>,
    /// (kuna `stackstruct`) Every frame record a `restructure_varnode` pass laid
    /// out; later passes keep it while no access contradicts its bounds.
    stack_records: std::cell::RefCell<Vec<crate::p6_variables::kuna_stackstruct::StackRecord>>,
    /// (kuna `stackstoreguard`) Set once a `restructure_varnode` pass lays out a
    /// guarded store's reach; later passes keep doing so
    /// (`p6_variables/kuna_storereach.rs`).
    store_reach_committed: std::cell::Cell<bool>,
    /// (kuna `stackstoreguard`) What the latest `restructure_varnode` pass says
    /// the final layout must satisfy (`p6_variables/kuna_storereach.rs`).
    store_reach_checks: std::cell::RefCell<crate::p6_variables::kuna_storereach::ReachChecks>,
    /// (kuna `stackstoreguard`) The STOREs of any width heritage guarded a
    /// written stack range against (`p3_dataflow/kuna_stackstoreguard.rs`).
    indexed_guard_stores: std::cell::RefCell<std::collections::BTreeSet<OpId>>,
    /// (kuna `stackstoreguard`) The INDIRECTs heritage placed for those STOREs.
    indexed_guard_indirects: std::cell::RefCell<std::collections::BTreeSet<OpId>>,
    /// (kuna `stackstoreguard`) Every signed stack range a layout pass found
    /// only the guard keeps (`p6_variables/kuna_storereach.rs`).
    guard_only_seen: std::cell::RefCell<Vec<(kuna_base::types::intb, kuna_base::types::intb)>>,
    /// (kuna `stackstoreguard`) Every signed stack range a layout pass saw the
    /// code use by name (`p6_variables/kuna_storereach.rs`).
    touched_seen: std::cell::RefCell<Vec<(kuna_base::types::intb, kuna_base::types::intb)>>,
    /// (kuna `stackstoreguard`) How the guard treats this function. Survives
    /// `clear()`.
    stack_store_guard: std::cell::Cell<crate::p6_variables::kuna_storereach::StoreGuard>,
    /// (kuna `stackstoreguard`) Set when only the slots that the function also writes by
    /// name are guarded, the drive's try after the guard on every slot was spoiled.
    /// Survives `clear()`.
    stack_store_guard_written: std::cell::Cell<bool>,
    /// (kuna `stackstoreguard`) Where the guarded slots start that the function also writes
    /// by name.
    named_slots: std::cell::RefCell<std::collections::BTreeSet<u64>>,
    /// (kuna `stackstoreguard`) Set when the final layout spoils the guard on those slots too.
    named_slots_spoiled: std::cell::Cell<bool>,
    /// (kuna `stackstoreguard`) Set when the final layout spoiled what the
    /// guard needs; the drive then analyzes the function again.
    stack_store_guard_spoiled: std::cell::Cell<bool>,
    /// (kuna `stackstoreguard`) An earlier analysis gave a guard up over a pointer it could
    /// not follow: follow the walks of this function's stores, and lay out what they may
    /// write as one local.
    stack_store_walks: std::cell::Cell<crate::p6_variables::kuna_storereach::StoreWalks>,
    /// (kuna `stackstoreguard`) A guard was spoiled, or removed though its store may reach
    /// the slot, over a pointer `pointer_pieces` cannot follow.
    unfollowed_store_seen: std::cell::Cell<bool>,
    /// (kuna `stackstoreguard`) Set when a layout pass ran an array on over the
    /// zero stores after it (`p6_variables/kuna_storereach.rs`).
    zero_run_seen: std::cell::Cell<bool>,
    /// (kuna `stackstoreguard`) Set when no pass may (the drive's try after such
    /// a layout spoiled the guard). Survives `clear()`.
    zero_runs_off: std::cell::Cell<bool>,
    /// (kuna `stackstoreguard`) Set when an unbounded indexed STORE guards only
    /// four elements from its base (the drive's second try). Survives `clear()`.
    stack_store_guard_narrow: std::cell::Cell<bool>,
    /// (kuna `stackstoreguard`) Set when an unbounded indexed STORE's whole
    /// window guarded a slot the four-element window would not.
    stack_store_guard_widened: std::cell::Cell<bool>,
    stack_byte_copy_ops: std::collections::BTreeSet<OpId>,
    /// (kuna `condstmts`) Block start addresses structured as complex from the
    /// first structuring on; set by the drive and kept across `clear()`.
    kuna_condstmts_seed: std::collections::BTreeSet<Address>,
    /// (kuna `condstmts`) Block start addresses the final structure folded into a
    /// condition operand over the cap.
    kuna_condstmts_hits: std::collections::BTreeSet<Address>,
    /// (kuna `condfold noreturn`) Block starts structured as not complex because
    /// they test a chain into a no-return call.
    kuna_fatalchain_relaxed: std::collections::BTreeSet<Address>,
    /// (kuna `condfold noreturn`) Set while a structuring must not relax.
    kuna_fatalchain_hold: bool,
    /// (kuna `condfold auto`) A kept structuring folded a chain into an
    /// ordinary block.
    kuna_chainfold_any: bool,
    /// (kuna `condfold auto`) Set by the drive: fold no chain into an ordinary
    /// block.  Survives `clear()`.
    kuna_chainfold_withdrawn: bool,
    /// (kuna `condfold auto`) A structuring that folded into an ordinary block
    /// printed a goto: later structurings of this analysis do not relax.
    kuna_chainfold_given_up: bool,
    /// (kuna `condfold auto`) The structuring of an unoptimized function may
    /// fold a chain into an ordinary block.
    kuna_chainfold_granted: bool,
    /// (kuna `earlyrestart`) Set when heritage bumped a space's dead-code delay
    /// in this pass: the analysis is about to be thrown away and redone.
    kuna_restart_now: bool,
    /// (kuna `deadwaves`) While a rule pool's pass records it, every op
    /// dead-op removal took out and the Varnodes it read
    /// (`infra/action.rs (ActionPool::apply_wave)`).
    dead_wave_log: Option<(Vec<OpId>, Vec<VarnodeId>)>,
    pub(crate) kuna_new_masks: crate::kuna_rulemasks::NewMasks,
    /// (kuna `deadcascade`) Does dead-op removal in the running pool pass take
    /// the dead chain behind the removed op out with it?
    dead_cascade_now: bool,
    /// (kuna decompile-all watchdog) What was left of the per-function budget
    /// when the drive handed this function back; rendering it may use no more.
    render_budget: Option<std::time::Duration>,
    /// (kuna decompile-all watchdog) How long following this function's flow
    /// took outside a drive (the console's `load`); a drive that adopts it
    /// charges that to its budget.
    flow_spent: std::time::Duration,
    /// List of jump-tables for this function (C++ `jumpvec`).
    ///
    /// The real `JumpTable` (`jumptable.{hh,cc}`) now lives here: the recovery
    /// chain (`recoverJumpTable`/`stageJumpTable`/`switchOverJumpTables`) populates
    /// it with the recovered address tables.
    jumpvec: Vec<crate::jumptable::JumpTable>,
    /// Container of Varnode objects for \b this function (C++ `vbank`)
    vbank: VarnodeBank,
    /// Machine homes retained when equivalent values replace their Varnodes.
    kuna_storage_sources: crate::kuna_fasthash::FxHashMap<VarnodeId, Vec<crate::kuna_varsources::StorageSource>>,
    pub(crate) kuna_guarded_reads: crate::p3_dataflow::kuna_stackreadscope::ReadScopes,
    kuna_call_transport: crate::kuna_fasthash::FxHashSet<VarnodeId>,
    kuna_call_transport_projections: crate::kuna_fasthash::FxHashMap<VarnodeId, int4>,
    kuna_denied_storage_writes: crate::kuna_fasthash::FxHashMap<(int4, u64, int4), Vec<(u64, int4)>>,
    kuna_meaningful_storage_writes: crate::kuna_fasthash::FxHashMap<(int4, u64, int4), Vec<(u64, int4)>>,
    /// Machine reads counted per storage write ([`crate::kuna_varhomes`]).
    pub(crate) kuna_home_reads: crate::kuna_varhomes::HomeReads,
    /// Container of PcodeOp objects for \b this function (C++ `obank`)
    obank: PcodeOpBank,
    /// Unstructured basic blocks (C++ `bblocks`)
    bblocks: BlockGraph,
    /// Reachability of stores in the current unstructured graph.
    pub(crate) store_paths: std::cell::RefCell<crate::kuna_globalstorekeep::StorePaths>,
    /// Structured block hierarchy on top of basic blocks (C++ `sblocks`)
    sblocks: BlockGraph,
    /// The HighVariable / VariableGroup / VariablePiece arena (W7, STUB(W7)).
    ///
    /// The C++ `HighVariable`s are allocated by `new HighVariable` from
    /// `Funcdata::assignHigh`/`Merge` and reverse-linked from each member
    /// `vn->high`; per ADR 0001 they live in this [`crate::variable::HighVariableBank`] keyed by
    /// [`crate::context::HighVariableId`], the back-link being the `Varnode::high`
    /// field already wired in `varnode.rs`.
    high_bank: crate::variable::HighVariableBank,
    /// SSA-construction manager (C++ `Heritage heritage`, `funcdata.hh:90`).
    ///
    /// Owns the heritage pass state (`pass`, the disjoint cover, the augmented
    /// dominator tree, the per-space info list) across the multiple
    /// `ActionHeritage` invocations in the universalAction loop, exactly as the
    /// C++ `Funcdata` member does.  Driven through [`op_heritage`](Funcdata::op_heritage).
    heritage: crate::heritage::Heritage,
    /// List of calls this function makes (C++ `vector<FuncCallSpecs *> qlst`,
    /// `funcdata.hh:89`).  Populated by `FlowInfo::setupCallSpecs`/
    /// `setupCallindSpecs` during flow analysis (the call op's in0 is an
    /// \e fspec annotation whose offset is the index into this vector), walked by
    /// the call-site recovery actions (`ActionFuncLink`/`ActionActiveParam`/
    /// `ActionActiveReturn`/`ActionDefaultParams`) and the printer's `opCall`.
    ///
    /// In C++ the `qlst` holds raw `FuncCallSpecs *` and the fspec address offset
    /// *is* that pointer; here the entries live inline and the offset is the
    /// vector index (the faithful equivalent — see `newVarnodeCallSpecs`).
    qlst: Vec<FuncCallSpecs>,
    /// Proofs belong to this entry's flow only, and are rebuilt after clear/restart.
    pub(crate) ppc32_pic_calls: std::collections::BTreeMap<u64, crate::kuna_ppc32piccalls::CallBinding>,
    /// Calls whose stack arguments the caller is proven to count (Carmel).
    pub(crate) kuna_reclaimed_args: std::collections::BTreeMap<
        OpId,
        crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_reclaimedargs::Reclaimed,
    >,
    /// The registers each call is proven to leave as they were (Carmel).
    pub(crate) kuna_kept_registers: std::collections::BTreeMap<
        OpId,
        crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_keptregisters::Held,
    >,
    /// (kuna tailform) Where flow warned that a call does not return.
    kuna_noreturn_notes: Vec<Address>,
    /// HighVariable merging engine (C++ `Merge covermerge`, `funcdata.hh:91`).
    ///
    /// The C++ `Funcdata` owns a single `Merge` whose `copyTrims` accumulator
    /// (the trim COPYs `mergeAddrTied`/`mergeMarker` insert) **persists** across
    /// the merge actions so the later `ActionDominantCopy` (`processCopyTrims`)
    /// can replace them with a single dominant COPY.  The Rust engine takes
    /// `&mut dyn MergeContext` (= `&mut Funcdata`), so the field is move-out /
    /// move-back through [`Self::with_covermerge`] (the same self-mutation idiom
    /// as `op_heritage`); `None` until first use, built lazily by
    /// [`Self::ensure_covermerge`].  `pub(crate)` so the `funcdata_merge` bridge
    /// module can take/replace it.
    pub(crate) covermerge: Option<crate::merge::Merge>,
    /// (kuna perf) The block table every Cover walk shares while a merge pass
    /// runs ([`Self::with_covermerge`]), which edits ops but never blocks.
    pub(crate) cover_blocks: Option<BlockTable>,
    /// Revision of the call/store set and its basic-block positions.
    affecting_ops_revision: u64,
    /// Overrides of data-flow, prototypes, etc. that are local to \b this function
    /// (C++ `Override localoverride`, `funcdata.hh:99`).  The console
    /// `override flow|prototype|...` commands write here (C++ `dcp->fd->getOverride()`),
    /// and `FlowInfo` reads `hasFlowOverride()`/`getFlowOverride(addr)` from it at
    /// flow time (`flow.cc:43,434`).
    localoverride: crate::overrides::Override,
    /// A map from data-flow edges to the resolved field of a `TypeUnion` being
    /// accessed (C++ `map<ResolveEdge,ResolvedUnion> unionMap`, `funcdata.hh:101`).
    ///
    /// The W8 cast-insertion / union-resolution subsystem
    /// ([`crate::coreaction_cleanup::ActionSetCasts`]) and the per-op
    /// `getInputCast`/`resolveInFlow` surface read and write this through
    /// `getUnionField`/`setUnionField`/`forceFacingType`/`inheritUnionField`
    /// ([`crate::funcdata_union`]).  Keyed by [`crate::unionresolve::ResolveEdge`]
    /// (its [`Ord`] is the verbatim C++ `operator<`), so a `BTreeMap` reproduces
    /// the C++ `std::map` iteration / `emplace` semantics exactly (HashMap is
    /// clippy-banned and would not preserve the ordered `find`).
    pub(crate) union_map: std::collections::BTreeMap<
        crate::unionresolve::ResolveEdge,
        crate::unionresolve::ResolvedUnion,
    >,
    pub(crate) stack_write_views: std::collections::BTreeMap<OpId, crate::kuna_stackviews::StorageView>,
    pub(crate) local_stack_views: crate::kuna_localstackviews::LocalStackViews,
    pub(crate) stack_parameter_store_extents: std::collections::BTreeMap<u64, i32>,
    pub(crate) stack_objects: Vec<crate::kuna_stackobjects::StackObject>,
    pub(crate) stack_object_assertions: Vec<crate::kuna_stackobjectasserts::ObjectAssertion>,
    pub(crate) stack_object_bound_uses: std::collections::BTreeSet<(crate::kuna_stackobjects::SourcePoint, i32)>,
    pub(crate) stack_alias_holds: Option<std::collections::BTreeSet<VarnodeId>>,
    pub(crate) stack_frame_published: Option<i64>,
    /// (kuna `slotbarrier`) Does the function hold an INDIRECT that names itself
    /// as its cause (`kuna_slotbarrier::is_spontaneous`)?
    pub(crate) spontaneous_indirects: bool,
    /// (kuna `slotbarrier`) The instructions that read memory atomically
    /// (`kuna_slotbarrier::seed`).
    pub(crate) atomic_reads: std::collections::BTreeSet<Address>,
    pub(crate) kuna_loopkeep: crate::p4_calls::kuna_loopkeep::Kept,
    /// An empty TASKING handler at a stated interrupt table entry.
    pub(crate) carmel_empty_vector: Option<u8>,
    /// (kuna `carmelc tasking`) Mode registers assumed zero at the entry, until it is
    /// known whether a live statement depends on them.
    pub(crate) kuna_assumed_modes:
        crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_carmelqueues::Assumed,
    /// (kuna) The constant targets assumed for this function's computed calls
    /// ([`crate::p4_calls::kuna_loopkeep::settle`]). `clear` keeps them.
    pub(crate) kuna_loop_targets: crate::p4_calls::kuna_loopkeep::Assumed,
    /// (kuna) Marks that flow found too late ([`crate::flow::kuna_latemarks`]).
    pub(crate) kuna_late_marks: crate::flow::kuna_latemarks::LateMarks,
    pub(crate) callee_memory: std::collections::HashMap<
        (int4, kuna_base::types::uintb),
        std::rc::Rc<crate::kuna_calleememory::CalleeMemory>,
    >,
    /// Warning/header comments produced during flow analysis (C++
    /// `Funcdata::warning`/`warningHeader` push directly into
    /// `glb->commentdb`; `funcdata.cc:119,135`).
    ///
    /// The merged Rust tree owns the `CommentDatabase` on the console
    /// `Architecture`, not on the W3 `glb` ([`crate::context::ArchHandle`]), so a
    /// `Funcdata` produced during flow follow buffers its analysis comments here
    /// and the decompile drive ([`crate::decompile_drive`]) flushes them into
    /// `arch.commentdb` once it has the `&mut Architecture` back (the same
    /// re-seed precedent as `mapped_symbols`/`pending_prototypes`).  Each entry is
    /// `(comment_type, placement_address, text)`; the function address is
    /// `baseaddr`.
    pending_comments: Vec<(kuna_base::types::uint4, Address, String)>,
    /// (kuna `tailmerge`) The tail-call sites whose call was merged into
    /// another site's; the drive drops their published `tail-call` warnings.
    pub(crate) kuna_tailmerge_dropped: Vec<Address>,
    /// (kuna `tailmerge`) The surviving CALL of each merge, for the argument check.
    pub(crate) kuna_tailmerge_calls: Vec<OpId>,
    /// (kuna `structsynth`) Did the last `ActionInferTypes` pass reach the
    /// lattice fixpoint -- i.e. run a full propagation that changed nothing?
    ///
    /// `ActionInferTypes::apply` returns 0 unconditionally (a type change is
    /// deliberately not a data-flow change), so nothing in the schedule waits for
    /// propagation to settle and an action placed after it fires on the FIRST of
    /// up to seven passes.  A pass that wants a decided pointer picture reads
    /// this instead.
    kuna_infertypes_settled: bool,
    /// (kuna `structheadless`) What a function with a headless record keeps;
    /// boxed, since most functions have none and a `Funcdata` is moved whole.
    kuna_headless: Option<Box<HeadlessState>>,
    /// Scheduled constant-pointer pass count for the opt-in array-base guard.
    pub(crate) kuna_global_array_anchor_passes: Option<u8>,
    /// (kuna `regnarrow`) How many `fullloop` passes narrowed register-local webs.
    pub(crate) kuna_regnarrow_runs: u8,
    /// (kuna `regnarrow`) The narrow values those passes created.
    pub(crate) kuna_regnarrow_values: std::collections::BTreeSet<VarnodeId>,
    /// (kuna `regsigned`) The sign-extended narrow values those passes created.
    pub(crate) kuna_regsigned_values: std::collections::BTreeSet<VarnodeId>,
    /// (kuna `regnarrow`) Seeds whose web the flow could not rebuild.
    pub(crate) kuna_regnarrow_failed: std::collections::BTreeSet<VarnodeId>,
    /// (kuna `calltargettype`) The function-pointer type each indirect call
    /// states, for a call whose target is cast at the call: the cast names it.
    kuna_call_target_types: std::collections::HashMap<OpId, std::rc::Rc<crate::dtype::Datatype>>,
    kuna_field_calls: Vec<crate::kuna_calltargettype::FieldCall>,
    /// (kuna) Why the decompile pipeline aborted for this function, when it did.
    ///
    /// A caught per-function abort (`LOSS-131`) unwinds and discards the
    /// half-built `Funcdata`, so the console keeps rendering the *previous*,
    /// un-decompiled one — which has no structured blocks.  The driver stamps
    /// the recoverable error text here
    /// ([`Self::set_kuna_pipeline_failure`]) so the printer says the pipeline
    /// failed, and why, instead of blaming structuring (`PrintC::emit_function_document`).
    kuna_pipeline_failure: Option<String>,
    pub(crate) kuna_call_mechanisms: crate::kuna_callmechanisms::State,
    /// (kuna) The entry COPYs that stand for stated register values ([`crate::kuna_entryregister`]).
    pub(crate) kuna_entry_values: Vec<OpId>,
    /// The \e fspec handles this function's call-spec annotations registered
    /// in the fspec-space side table, released when the function is dropped.
    pub(crate) kuna_fspec_handles: Vec<kuna_base::types::uintb>,
    /// (kuna) The flow overrides `FlowInfo::process` asked for and
    /// [`Self::override_flow`] refused, as `(instruction, flow type, reason)`.
    ///
    /// A refusal is a REJECTED caller assertion, not a reason to discard the
    /// function: nothing was mutated before the refusal, so the IR is exactly the
    /// one this run would have produced without the directive.  Recording it here
    /// is what lets the front-ends report the rejection (`--assert` ledger, exit
    /// code) while still emitting the C.
    kuna_rejected_flow: Vec<(Address, kuna_base::types::uint4, String)>,
    /// (kuna `--assert callee`) The caller-stated indirect-call destinations
    /// the followed flow did not apply, as `(call site, callee, reason)`.
    kuna_rejected_callee: Vec<(Address, Address, String)>,
    /// (kuna `--assert`) The local-scope Symbols the `name`/`type` directives
    /// applied to THIS pass renamed, retyped or created, each keyed back to the
    /// identifier the pass printed for its variable.  A rebuilt `Funcdata` starts
    /// empty, so the entries are exactly one batch: the directives between two
    /// decompiles.
    kuna_directive_symbols: Vec<DirectiveSymbol>,
    /// (kuna `--assert`) The previous decompile's default numbering, seeded by
    /// the drive when a directive batch is replayed; see
    /// [`crate::kuna_stablenames`].
    kuna_prior_names: crate::kuna_stablenames::PriorNames,
    /// One past the last default index the naming pass handed out.
    kuna_default_name_end: int4,
    /// Whether the naming pass records [`Self::kuna_name_snapshot`].
    kuna_record_names: bool,
    /// (kuna `--assert`) The width each stack local is declared at; see
    /// [`crate::kuna_resizedlocal::declared_width`].
    pub(crate) kuna_declared_widths: std::cell::OnceCell<std::collections::BTreeMap<crate::database::SymbolId, int4>>,
    /// (kuna deobf) The recovered body the function is lifted from, when a
    /// deobfuscator recovered one; see [`Self::kuna_body`].
    kuna_body: Option<std::rc::Rc<crate::kuna_body::RecoveredBody>>,
    /// (kuna deobf) The blocks whose branch the last structuring of a
    /// recovered body negated.
    kuna_structure_flips: Vec<BlockId>,
    /// The numbering the naming pass handed out, by instance identity; see
    /// `kuna_stablenames::snapshot`.
    kuna_name_snapshot: Vec<(String, crate::kuna_stablenames::Keys)>,
    /// The local each replayed rename or retype reached, by the name the
    /// previous decompile printed it under; see
    /// `kuna_stablenames::directive_targets`.
    kuna_directive_targets: std::collections::BTreeMap<String, crate::context::HighVariableId>,
    /// (kuna `libcnames`) The library name each numbered local answers to; see
    /// [`crate::kuna_libcnames::LibraryAlias`].
    kuna_library_aliases: Vec<crate::kuna_libcnames::LibraryAlias>,
    /// (kuna, ghidra Phase 4) WIRE-ONLY symbols the encode-time link pass
    /// synthesized for named HighVariables the analysis deliberately left
    /// symbol-less — see [`crate::database::WireSymbol`].  They are encoded
    /// into `<localdb>` and referenced by `<high symref>` / `<vardecl symref>`
    /// but never enter the analysis scope, so the wire encode cannot perturb
    /// the emitted C.  Empty outside the ghidra-mode encode.
    pub(crate) kuna_wire_symbols: Vec<crate::database::WireSymbol>,
    pub(crate) kuna_wrapped_wire_storage: std::collections::BTreeMap<uint8, (Address, int4)>,
    /// Index into [`Self::kuna_wire_symbols`] per HighVariable.
    pub(crate) kuna_wire_symbol_for_high:
        std::collections::BTreeMap<crate::context::HighVariableId, usize>,
    /// (kuna `rustabi`) Per direct-call-target evidence about the registers the
    /// callee is *proven* not to write, keyed by `(space index, entry offset)`.
    /// Seeded by the driver after the flow build — the only place the disassembly
    /// engine is still reachable — and read at the call-output seam
    /// ([`crate::kuna_rustabi::classify_call_output_pair`]).  Empty unless
    /// `option rustabi` is live for this function.
    kuna_callee_ret_writes: std::collections::HashMap<
        (int4, kuna_base::types::uintb),
        std::rc::Rc<crate::kuna_rustabi::CalleeReturnWrites>,
    >,
    /// (kuna `callkeep`) Per direct-call-target union of the writes of the
    /// callee and every function it calls, for a callee whose own walk stopped at
    /// a returning call ([`crate::p4_calls::kuna_callkeep`]).
    kuna_callee_tree_writes: std::collections::HashMap<
        (int4, kuna_base::types::uintb),
        std::rc::Rc<crate::kuna_rustabi::CalleeReturnWrites>,
    >,
    /// (kuna `argkeep`) Per direct-call-target and argument register, the union
    /// of the writes of the callee's call tree, read only as far as the first
    /// write of that register ([`crate::p4_calls::kuna_argkeep`]).
    kuna_argkeep_trees: std::collections::HashMap<
        crate::p4_calls::kuna_argkeep::TreeKey,
        std::rc::Rc<crate::kuna_rustabi::CalleeReturnWrites>,
    >,
    /// (kuna `argkeep`) Per direct CALL op, the argument registers some path
    /// carries from it, unwritten, to a later call whose callee reads them.
    kuna_argkeep_carried: std::collections::HashMap<crate::context::OpId, Vec<((int4, u64, int4), crate::context::OpId)>>,
    /// (kuna `argkeep`) The CALL ops some carried register reaches.
    kuna_argkeep_readers: std::collections::HashSet<crate::context::OpId>,
    /// (kuna `argkeep`) The callee and register pairs whose call tree never
    /// takes the register.
    kuna_argkeep_untaken: std::collections::HashSet<crate::p4_calls::kuna_argkeep::TreeKey>,
    /// (kuna) The direct callees whose call tree takes no argument register
    /// ([`crate::p4_calls::kuna_preparedreturn::seed`]).
    kuna_callee_takes_none: std::collections::HashSet<(kuna_base::types::int4, u64)>,
    /// (kuna `bejoin evidence`) The model's output pair, the wide-return
    /// verdicts of this function and its callees, and the callees a call asked
    /// about without one. Seeded by the driver
    /// ([`crate::kuna_bejoin::seed_wide_returns`]).
    kuna_wide: Option<crate::kuna_bejoin::WideView>,
    kuna_callwide: Option<Rc<crate::p4_calls::kuna_callwide::Ledger>>,
    /// (kuna `calleedeadarg`) Per direct-call-target evidence about the registers
    /// the callee is *proven* never to read before writing, keyed by
    /// `(space index, entry offset)`.  Seeded by the driver after the flow build
    /// — the only place the disassembly engine is still reachable — and read at
    /// the input-trial scoring seam
    /// ([`crate::kuna_calleedeadarg::trial_is_dead_in_callee`]).
    kuna_callee_entry_dead: std::collections::HashMap<
        (int4, kuna_base::types::uintb),
        std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>,
    >,
    /// (kuna `swiftcall`) Direct callees whose bodies do not read `swiftself`
    /// before writing it, by `(space index, entry offset)`; seeded by
    /// [`crate::kuna_swiftcall::seed_self_readers`].
    kuna_swift_self_unread: std::collections::HashSet<(int4, kuna_base::types::uintb)>,
    /// (kuna `hiddenretarg`) The values a veto removed from a call's
    /// hidden-return register, as the leaves
    /// [`crate::kuna_hiddenretarg::value_leaves`] finds. Cleared with the
    /// Varnodes on a restart.
    kuna_hiddenret_vetoed: std::collections::HashSet<VarnodeId>,
    /// (kuna `armfloatargs`) The same probe of this function's own body, read by
    /// its own input recovery ([`crate::kuna_armfloatargs::mark_own_reads`]).
    kuna_own_entry_dead: Option<std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>>,
    /// (kuna `passthrough`) The same probes with what each direct call's target
    /// takes added ([`crate::kuna_calleedeadarg::reads_through_calls`]), for the
    /// callees `protoorder` stated a prototype for and the ones it stated
    /// nothing for.  Read only by `passthrough`.
    kuna_callee_entry_through: std::collections::HashMap<
        (int4, kuna_base::types::uintb),
        std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>,
    >,
    /// (kuna `argclobber`) What a value the caller leaves in a register can reach
    /// once each called callee has it, resolved on the `Architecture` after the
    /// flow build and read at the trial-scoring seam
    /// ([`crate::kuna_argclobber`]).  Empty unless `option argclobber` is live
    /// with a prototype parked.
    kuna_callee_forward: std::collections::HashMap<
        (int4, kuna_base::types::uintb),
        std::rc::Rc<crate::kuna_calleedeadarg::ForwardTransfer>,
    >,
    /// (kuna `protoorder types`) The recovered parameter types of each callee this
    /// function calls, copied off the `Architecture` after the flow build (the
    /// type-inference seam cannot reach it), keyed by `(space index, entry offset)`.
    kuna_protoorder_types: std::collections::HashMap<
        (int4, kuna_base::types::uintb),
        std::rc::Rc<crate::kuna_protoorder::RecoveredTypes>,
    >,
    /// (kuna `protoorder types`) The named parameters' storage of each variadic
    /// callee this function calls, copied off the `Architecture` with
    /// `kuna_protoorder_types`.
    kuna_protoorder_variadic:
        std::collections::HashMap<(int4, kuna_base::types::uintb), std::rc::Rc<crate::kuna_protoorder::NamedParams>>,
    /// (kuna `passthrough`) The return value of each returned callee a
    /// single-function drive stated, copied off the `Architecture`.
    kuna_returned_outputs: crate::p4_calls::kuna_passthrough::ReturnedOutputs,
    /// (kuna callee-contract) May this drive bootstrap direct callees from the P4
    /// active-input trial storage?  Armed only by a single-function drive on a
    /// compiler spec that states `<prefersplit>`; every other surface keeps its
    /// own schedule.
    kuna_callee_contract_armed: bool,
    /// (kuna callee-contract) Direct callees whose P4 active-input trials sit in a
    /// preferred-split register, queued by `ActionActiveParam` for the drive's
    /// bootstrap (its pause).
    kuna_callee_split_calls: Vec<Address>,
    /// (kuna `callrettype`) The recovered return value of each callee this
    /// function calls, copied off the `Architecture` like `kuna_protoorder_types`.
    kuna_callret_types: crate::kuna_callrettype::StatedReturns,
    /// (kuna `narrowret`) The narrow value each callee this function calls
    /// returns zero-extended, copied off the `Architecture`.
    kuna_narrowret: crate::kuna_narrowret::NarrowReturns,
    /// (kuna `narrowret`) What this function computed with, and read, of each
    /// call output `narrowret` narrowed, before it narrowed it.
    kuna_narrowret_reads: std::collections::HashMap<crate::context::OpId, crate::kuna_narrowret::ReadBefore>,
    /// (kuna `floatreg`) The statements this caller refused: what its callees
    /// still declare their results to be.
    kuna_callret_withdrawn: crate::kuna_callrettype::StatedReturns,
    /// (kuna `callrettype`) The loader's data ranges, for telling an address
    /// from a number ([`crate::kuna_callrettype::contradicted`]).
    kuna_callret_data: std::rc::Rc<Vec<(u64, u64)>>,
    /// (kuna `voidret`) The return storage this function's callers read.
    kuna_forced_return: Vec<(Address, int4)>,
    /// (kuna `voidret`) The pieces of that storage whose RETURN read was planted.
    kuna_forced_return_planted: Vec<(Address, int4)>,
    /// (kuna `voidret`) A reader keeps this function's float return as another
    /// type, so the float-register vote on the return is withdrawn.
    kuna_float_return_withdrawn: bool,
    /// (kuna `voidret`) Whether a caller computes with what this function returns.
    kuna_return_computed_with: bool,
    /// (kuna `signedness`) The returned values made the result signed
    /// ([`crate::kuna_resultsign`]); inference had left the sign open or unsigned.
    kuna_signed_result: bool,
    /// (kuna `floatbits`) An inference pass typed this function's return a
    /// float because its float-register input reaches it only through bit ops.
    kuna_float_bits_return: bool,
    /// (kuna `voidret`) The `void` callees' results this function's return would be.
    kuna_forced_claims: Vec<((int4, kuna_base::types::uintb), (Address, int4))>,
    /// (kuna `voidret`) The storage this function's callers read of the word it
    /// returns zero-extended, wider than the word.
    kuna_wide_return: Option<(Address, int4)>,
    /// (kuna `voidret`) The zero-extended word the RETURN pull trimmed the return
    /// to, and whether its sign bit may be set.
    kuna_zext_word: Option<(Address, int4, bool)>,
    /// (kuna `voidret`) What each callee's last decompile recovered it returns.
    kuna_callee_returns: std::collections::BTreeMap<(int4, kuna_base::types::uintb), crate::kuna_voidret::Returns>,
    /// (kuna) Nothing uses what this `void` function leaves in its result register
    /// ([`crate::kuna_liveresults::keep_void`]).
    pub(crate) kuna_kept_void: bool,
    /// (kuna) Live code behind a call uses what this function leaves in its result
    /// register ([`crate::kuna_liveresults`]): the functions it calls of which that is
    /// so as well.
    kuna_demanded_return: Option<std::collections::BTreeSet<(int4, kuna_base::types::uintb)>>,
    /// (kuna) The guard bytes set ahead of the calls of each Carmel function.
    pub(crate) kuna_call_guards:
        std::collections::BTreeMap<(int4, kuna_base::types::uintb), crate::p4_calls::kuna_callguards::Guards>,
    /// (kuna) And the bytes above the results of calls and returns.
    pub(crate) kuna_result_guards: crate::p4_calls::kuna_callguards::ResultGuards,
    /// (kuna `floatbits`) The callees whose float return the bits of a
    /// float-register input made one.
    kuna_callee_float_bits: std::collections::BTreeSet<(int4, kuna_base::types::uintb)>,
    /// (kuna `voidret`) Per callee, whether each parameter its last decompile
    /// recovered is a float (`Some(true)`), an integer or pointer (`Some(false)`).
    kuna_callee_params: std::collections::BTreeMap<(int4, kuna_base::types::uintb), Vec<Option<bool>>>,
    /// (kuna `voidret`) Per callee recovered returning a value, the storage its
    /// last decompile returned it in.
    kuna_callee_return_storage: std::collections::BTreeMap<(int4, kuna_base::types::uintb), (Address, int4)>,
    /// (kuna `voidret`) Per such callee, the fewest low bytes that its value only extends.
    kuna_callee_extended: std::collections::BTreeMap<(int4, kuna_base::types::uintb), int4>,
    /// (kuna `voidret`) The callees whose every result is cut, with the size to cut it from.
    kuna_callee_always_cut: std::collections::BTreeMap<(int4, kuna_base::types::uintb), int4>,
    /// (kuna `floatreg`) The narrow float registers (ARM `s0`) whose other half
    /// of the pair the function's own code touches.
    kuna_float_pair_halves: std::collections::BTreeSet<(int4, kuna_base::types::uintb)>,
    /// (kuna `armfloatargs`) Doubleword moves into core register pairs: the d
    /// register's space and offset, the low register's offset, and the
    /// instruction's offset.
    kuna_vfp_core_moves: std::collections::BTreeSet<(int4, kuna_base::types::uintb, kuna_base::types::uintb, kuna_base::types::uintb)>,
    /// (kuna `voidret`) Whether `ancestor_op_use` is scoring that storage, where a
    /// call's result used only on the way to the RETURN counts as the return value.
    kuna_forced_scoring: bool,
    /// (kuna `spillargtrial sibling`) Whether `ancestor_op_use` is asking what a
    /// trial scores with the caller's own frame stores of its value left out.
    kuna_spill_scoring: bool,
    /// (kuna) The return trial being scored may leave a value computed from it in
    /// a later result register ([`crate::p4_calls::kuna_returnscratch`]).
    pub(crate) kuna_return_scratch: bool,
    /// (kuna `varargsharedfloat`) The call whose other active argument slots a
    /// scored value may also reach.
    kuna_shared_float_call: Option<OpId>,
    /// (kuna `callrettype`) The extensions the return trimming narrowed the
    /// returned value back through ([`crate::kuna_callrettype::note_returned_extension`]).
    kuna_callret_returned: Vec<(bool, int4)>,
    /// (kuna `passthrough`) The register ranges `ActionFuncLink` made visible to
    /// heritage for a call whose callee states them, with the calls that own
    /// each ([`crate::p4_calls::kuna_passthrough`]).  Empty unless the option is
    /// live and a callee stated a register this function never touches.
    kuna_passthrough_claims: Vec<crate::p4_calls::kuna_passthrough::PassThroughClaim>,
    /// (kuna `passthrough`) The CALL ops set up as variadic calls -- the caller
    /// writes the return register, which carries no argument, just before them
    /// (`xor %eax,%eax` is SysV's vector-register count).
    kuna_passthrough_vararg_calls: Vec<crate::context::OpId>,
    /// (kuna `passthrough`) The CALL ops the caller hands a stack argument,
    /// past a full argument-register file.
    kuna_passthrough_stack_arg_calls: Vec<crate::context::OpId>,
    /// (kuna `passthrough`) The jump of a PLT stub to the export it is bound to,
    /// which hands on every argument register.
    kuna_passthrough_stub_jump: Option<crate::context::OpId>,
    /// (kuna `msvcbyval`) The calls whose by-value slot `ActionDefaultParams`
    /// sized, with the constructor call that builds each.
    kuna_msvc_byval_sites: Vec<crate::p4_calls::kuna_msvcbyval::ByvalSite>,
    /// (kuna `calleereadarg`) The CALL ops set up as variadic calls, recorded
    /// before heritage whatever `passthrough` decides.
    kuna_readarg_vararg_calls: Vec<crate::context::OpId>,
    /// (kuna `calleereadarg`) The stack-argument slots stored for each call,
    /// recorded before heritage.
    kuna_stack_arg_stores: crate::p4_calls::kuna_stackargstores::StackArgStores,
    /// (kuna `importtestedarg`) Each value a finalized call was offered in a
    /// trial slot, with that call, whether or not the call kept it.
    kuna_offered_args: crate::kuna_fasthash::FxHashMap<VarnodeId, Vec<OpId>>,
    /// (kuna `calloverlap`) The calls whose float result the output guard
    /// connected for a callee that already returns a value there: an ELF
    /// import whose stub does, or a callee stated or recovered to return it.
    kuna_known_float_reads: Vec<OpId>,
    /// (kuna `passthrough`) Is this function itself variadic -- does its entry
    /// block read the return register, which carries no argument, before it
    /// writes it (`test %al,%al` in a SysV register-save prologue)?
    kuna_passthrough_variadic: bool,
    /// (kuna `passthrough`) The incoming registers the first heritage saw the body read.
    kuna_entry_reads: Option<crate::kuna_entryreads::EntryReads>,
    /// (kuna `calltargettype`) What the argument registers of each indirect call may hold
    /// ([`crate::p4_calls::kuna_forwardedargs`]).
    kuna_forwardable: Option<Vec<(Address, Vec<(Address, int4, crate::p4_calls::kuna_forwardedargs::Held)>)>>,
    /// (kuna `retinputhalf`) The return registers whose value the function moved
    /// out of its own register and back at some RETURN, noted while return
    /// recovery can still see the moves
    /// ([`crate::kuna_retinputhalf::note_moved_back_returns`]).
    kuna_moved_back_returns: Vec<(Address, int4)>,
    /// (kuna) Return recovery joined this function's two-register return value
    /// first register low on an ABI that puts the high word first
    /// ([`crate::kuna_bejoin::join_order`]), so its calls' pairs are joined that
    /// way too.
    kuna_pairs_first_low: bool,
    /// (kuna) This function's flow goes on at an address it pushed
    /// ([`crate::kuna_pushedjump`]).
    kuna_goes_on_at_push: bool,
    /// (kuna `calleevote`) The types every caller of this function passes for its
    /// inputs, copied off the `Architecture` after the flow build.
    kuna_calleevote_inputs: Option<std::rc::Rc<crate::kuna_calleevote::CallerTypes>>,
    /// (kuna `structmerge flow`) The record unions this function's parameters
    /// take, copied off the `Architecture` after the flow build.
    kuna_structflow_unions: Option<std::rc::Rc<crate::kuna_structflow::Unions>>,
    /// (kuna `structmerge flow`) The records `structsynth` measured and did not type.
    kuna_structflow_measured: Vec<crate::kuna_structflow::Measured>,
    /// (kuna `narrowargs callers`) The parameters every caller passes narrow.
    kuna_callerargs: Option<std::rc::Rc<Vec<crate::kuna_callerargs::NarrowParam>>>,
    /// (kuna `elfmain`) The C runtime's `main` declaration this function's inputs
    /// take, when it is an executable's own `main`. See [`crate::kuna_elfmaindecl`].
    kuna_elfmain: Option<std::rc::Rc<crate::kuna_elfmaindecl::Runtime>>,
    /// (kuna `machomain`) What this `main`'s calls take of the arguments it was
    /// passed. See [`crate::kuna_mainargs`].
    kuna_main_handed: Option<std::rc::Rc<crate::kuna_mainargs::Handed>>,
    /// (kuna `entrymainproto`) This function's locked prototype states what the
    /// platform passes it, not what its body reads.
    pub(crate) kuna_stated_entry: bool,
    pub(crate) kuna_go_receiver: Option<crate::kuna_gopointermethod::Receiver>,
    go_string_input: Option<Box<crate::kuna_gostringinput::GoStringInput>>,
    /// (kuna `swiftcall`) Names and types for the inputs this function's
    /// analysis recovers. See [`crate::kuna_inputhints`].
    kuna_input_hints: Option<std::rc::Rc<Vec<crate::kuna_inputhints::InputHint>>>,
    /// (kuna `calleevote fields`) Every caller of this function is a known direct call.
    kuna_calleevote_closed: bool,
    /// (kuna `elemptr`) The globals this function must not type as element
    /// pointers: another function of the batch disagrees about them.
    kuna_elemptr_blocked: Option<std::rc::Rc<std::collections::BTreeSet<crate::kuna_elemptr::Obj>>>,
    /// (kuna `elemptr`) The sign this function reads an object's elements at,
    /// where its own choice was only the default and another function's rests
    /// on evidence.
    kuna_elemptr_adopt: Option<std::rc::Rc<crate::kuna_elemptr::Signs>>,
    /// (kuna `elemptr`) The element signs evidence has settled in the batch so
    /// far; this function reads them where its own sign is only the default.
    kuna_elemptr_settled: Option<std::rc::Rc<crate::kuna_elemptr::Signs>>,
    /// (kuna `elemptr`) What this function's last type pass said about each
    /// global and table.
    kuna_elemptr_verdicts:
        std::cell::RefCell<std::collections::BTreeMap<crate::kuna_elemptr::Obj, crate::kuna_elemptr::GlobalVerdict>>,
    /// (kuna `elemptr`) The constant addresses this function's walks typed as an
    /// element pointer.
    kuna_elemptr_constants: std::cell::RefCell<std::collections::BTreeSet<u64>>,
    /// (kuna `elemptr`) The parameters and call returns a type pass typed as
    /// element pointers (`false`), and those a later pass found indexing
    /// another base (`true`), never typed again.  Survives [`Funcdata::clear`],
    /// so the restart that follows a dispute starts without the candidate.
    kuna_elemptr_inputs: std::cell::RefCell<std::collections::BTreeMap<crate::kuna_elemptr::InputKey, bool>>,
    /// (kuna `elemptr`) A later type pass disputed an earlier one's candidate.
    kuna_elemptr_disputed: std::cell::Cell<bool>,
    /// (kuna `elemptr`) The Varnodes this type pass gave an element pointer.
    kuna_elemptr_typed: std::cell::RefCell<std::collections::HashSet<crate::context::VarnodeId>>,
    /// (kuna `elemptr`) This function is one of several decompiled with no
    /// batch to agree on globals and tables: it types neither.
    kuna_elemptr_no_objects: bool,
    /// (kuna `elemptr`) What each callee decompiled earlier stated about the
    /// parameters and return an element pointer typed.
    kuna_elemptr_stated: std::collections::HashMap<(int4, kuna_base::types::uintb), std::rc::Rc<crate::kuna_elemptr::Stated>>,
    /// (kuna `retpushedhalf`) Registers this function only ever pushed, gathered
    /// during the flow build while the store and the load still exist and read at
    /// the return-half placement test
    /// ([`crate::kuna_retpushedhalf::PushedRegisters`]).
    kuna_pushed_registers: crate::kuna_retpushedhalf::PushedRegisters,
    pub(crate) kuna_atomic_xadds: Vec<crate::p2_lift::kuna_atomicxadd::Instruction>,
}

/// Opaque handle for a jump-table (C++ `JumpTable *` slot in `jumpvec`).
///
/// STUB(W4): the `JumpTable` type and all recovery logic (`recoverJumpTable`,
/// `stageJumpTable`, …) are W4; `Funcdata` only needs to track table identity at
/// W3 so `structureReset`'s dead-table sweep and `installSwitchDefaults` can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JumpTableId(pub u32);

/// Releases the fspec-space entries the function's call specs registered: the
/// handles are process-unique, so nothing else names them once it is gone.
impl Drop for Funcdata {
    fn drop(&mut self) {
        for handle in self.kuna_fspec_handles.drain(..) {
            kuna_base::space::fspec_unregister(handle);
        }
    }
}

impl Funcdata {
    /// C++ `Funcdata::Funcdata` (`funcdata.cc:34`).
    ///
    /// The C++ pulls `vbank(scope->getArch())`, `minLanedSize` from
    /// `glb->getMinimumLanedRegisterSize()`, and attaches a `ScopeLocal` to the
    /// symbol table.  Here `glb` is the [`ArchHandle`] seam (it carries the
    /// `AddrSpaceManager`); the `VarnodeBank` analysis unique-start is supplied
    /// by the caller (`uniq_start`, the program's `Translate` —
    /// `getUniqueStart(ANALYSIS)`), exactly as `varnode.rs` documents.  The
    /// `ScopeLocal` attachment is `// STUB(W4)`; here `localmap` is created empty
    /// when a name is given (the C++ `nm.size()==0` "filled in by decode" branch
    /// leaves it `None`).
    pub fn new(
        nm: &str,
        disp: &str,
        glb: ArchHandle,
        addr: Address,
        uniq_start: uintm,
        sz: int4,
    ) -> KunaResult<Funcdata> {
        let vbank = VarnodeBank::new(glb.manage(), uniq_start)?;
        let min_laned_size = glb.get_minimum_laned_register_size();
        // bblocks / sblocks each get a root BlockGraph node (the C++ BlockGraph
        // *is* a FlowBlock; its `list` holds the components).
        let mut bblocks = BlockGraph::new();
        let broot = bblocks.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
        bblocks.root = Some(broot);
        let mut sblocks = BlockGraph::new();
        let sroot = sblocks.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
        sblocks.root = Some(sroot);

        // C++ funcdata.cc:54-71: stackid = glb->getStackSpace(); if nm is empty,
        // localmap = 0 (filled in by decode); else build a ScopeLocal on the
        // stack space and attach it.  The C++ then calls
        // `funcp.setScope(localmap,baseaddr-1)` (which sets the default proto
        // model) and `localmap->resetLocalWindow()`; here the proto model is set
        // by the proto-recovery wave (LOSS-136), so the local window is reset
        // lazily via [`Funcdata::reset_local_window`] once a model exists.  The
        // scope itself (the `addSymbol` target the console `map` commands reach)
        // is built eagerly, closing the `getScopeLocal()->addSymbol` seam.
        let localmap = if nm.is_empty() {
            None
        } else {
            // C++ id: sym ? sym->getId() : (0x57AB12CD << 32 | addr.offset&0xffffffff).
            // No FunctionSymbol is threaded here (the console builds the fd from
            // a name), so use the address-derived id, exactly as C++ does when
            // `sym == 0`.
            let id: uint8 = (0x57AB_12CDu64 << 32) | (addr.get_offset() & 0xffff_ffff);
            match glb.manage().get_stack_space() {
                Some(stackid) => {
                    let num_spaces = glb.manage().num_spaces();
                    Some(crate::varmap::ScopeLocal::new(id, stackid.clone(), nm, num_spaces)?)
                }
                // No stack space in the manager (some hand-built fixtures): the
                // C++ getStackSpace returns the spacebase space; if absent there
                // is no local frame to map (localmap stays absent).
                None => None,
            }
        };

        Ok(Funcdata {
            open_dispatch_returns: Vec::new(),
            kuna_fpu_trunc_views: Vec::new(),
            kuna_extent_tables: None,
            kuna_later_tables: None,
            kuna_later_wanted: std::rc::Rc::default(),
            kuna_thumb_links: Vec::new(),
            kuna_x87_empty_returns: Vec::new(),
            kuna_stack_scopes: Vec::new(),
            joined_frame_stores: Vec::new(),
            kuna_stack_scope_holds: Vec::new(),
            kuna_stack_call_sp: std::collections::BTreeMap::new(),
            kuna_stack_alloc_withdrawn: false,
            kuna_stack_alloc_spoiled: None,
            kuna_stack_alloc_touched: std::cell::Cell::new(false),
            kuna_stack_alloc_settled: false,
            kuna_stack_alloc_notes: Vec::new(),
            kuna_flag_tests: Box::default(),
            rule_cache: Default::default(),
            kuna_vararg_save: false,
            kuna_vararg_named: None,
            kuna_vararg_incomplete: false,
            kuna_vararg_named_stack: None,
            kuna_vararg_layout: None,
            kuna_refused_args: Vec::new(),
            kuna_unbound_calls: Vec::new(),
            kuna_bound_arguments: Vec::new(),
            kuna_returned_members: Vec::new(),
            kuna_result_entry: None,
            kuna_home_spills: Vec::new(),
            kuna_dropped_frame_args: Vec::new(),
            kuna_locked_call_writes: Vec::new(),
            kuna_frame_realigns: Vec::new(),
            kuna_frame_bases_subtracted: false,
            kuna_frame_rounding_assumed: std::cell::Cell::new(false),
            kuna_mba_rewrote: false,
            kuna_mba_rewrites: 0,
            kuna_mba_merged_copies: Default::default(),
            kuna_mba_work: std::cell::Cell::new(0),
            kuna_mba_effort: std::cell::Cell::new(0),
            kuna_mba_round: Default::default(),
            kuna_folded_reads: Default::default(),
            kuna_call_entered: std::cell::Cell::new(None),
            kuna_frame_inherited: false,
            kuna_flow_ranges: Vec::new(),
            kuna_skip_branches: std::collections::BTreeSet::new(),
            kuna_flow_graph: None,
            kuna_structure_failure: None,
            kuna_guard_reads: std::collections::BTreeSet::new(),
            kuna_unoptimized: None,
            kuna_latch_joins: 0,
            kuna_test_joins: 0,
            kuna_latch_join_withdrawn: false,
            kuna_latch_threads: 0,
            kuna_latch_thread_withdrawn: false,
            kuna_latch_blocks: Vec::new(),
            kuna_test_blocks: Vec::new(),
            kuna_frame_pointer: false,
            kuna_o0returns: None,
            kuna_o0select: None,
            kuna_o0switch: None,
            kuna_o0jumps: None,
            kuna_o0gotos: None,
            flags: 0,
            clean_up_index: 0,
            high_level_index: 0,
            cast_phase_index: 0,
            min_laned_size,
            kuna_global_array_anchor_passes: None,
            kuna_regnarrow_runs: 0,
            kuna_regnarrow_values: std::collections::BTreeSet::new(),
            kuna_regsigned_values: std::collections::BTreeSet::new(),
            kuna_regnarrow_failed: std::collections::BTreeSet::new(),
            laned_map: std::collections::BTreeMap::new(),
            size: sz,
            glb,
            name: nm.to_string(),
            display_name: disp.to_string(),
            baseaddr: addr,
            funcp: FuncProto::new(),
            activeoutput: None,
            localmap,
            frame_slots: std::cell::RefCell::new(std::collections::BTreeMap::new()),
            slot_evidence: std::cell::RefCell::new(Default::default()),
            cast_objects: std::cell::RefCell::new(Vec::new()),
            libc_released: std::cell::RefCell::new(Vec::new()),
            stack_records: std::cell::RefCell::new(Vec::new()),
            store_reach_committed: std::cell::Cell::new(false),
            store_reach_checks: std::cell::RefCell::new(Default::default()),
            indexed_guard_stores: std::cell::RefCell::new(Default::default()),
            indexed_guard_indirects: std::cell::RefCell::new(Default::default()),
            guard_only_seen: std::cell::RefCell::new(Vec::new()),
            touched_seen: std::cell::RefCell::new(Vec::new()),
            stack_store_guard: Default::default(),
            stack_store_guard_written: std::cell::Cell::new(false),
            named_slots: Default::default(),
            named_slots_spoiled: std::cell::Cell::new(false),
            stack_store_guard_spoiled: std::cell::Cell::new(false),
            stack_store_walks: Default::default(),
            unfollowed_store_seen: std::cell::Cell::new(false),
            zero_run_seen: std::cell::Cell::new(false),
            zero_runs_off: std::cell::Cell::new(false),
            stack_store_guard_narrow: std::cell::Cell::new(false),
            stack_store_guard_widened: std::cell::Cell::new(false),
            stack_byte_copy_ops: Default::default(),
            kuna_condstmts_seed: std::collections::BTreeSet::new(),
            kuna_condstmts_hits: std::collections::BTreeSet::new(),
            kuna_fatalchain_relaxed: std::collections::BTreeSet::new(),
            kuna_fatalchain_hold: false,
            kuna_chainfold_any: false,
            kuna_chainfold_withdrawn: false,
            kuna_chainfold_given_up: false,
            kuna_chainfold_granted: false,
            kuna_restart_now: false,
            dead_wave_log: None,
            kuna_new_masks: Default::default(),
            dead_cascade_now: false,
            render_budget: None,
            flow_spent: std::time::Duration::ZERO,
            jumpvec: Vec::new(),
            vbank,
            kuna_storage_sources: Default::default(),
            kuna_guarded_reads: Default::default(),
            kuna_call_transport: Default::default(),
            kuna_call_transport_projections: Default::default(),
            kuna_denied_storage_writes: Default::default(),
            kuna_meaningful_storage_writes: Default::default(),
            kuna_home_reads: Default::default(),
            obank: PcodeOpBank::new(),
            bblocks,
            store_paths: Default::default(),
            sblocks,
            high_bank: crate::variable::HighVariableBank::new(),
            heritage: crate::heritage::Heritage::new(),
            qlst: Vec::new(),
            ppc32_pic_calls: Default::default(),
            kuna_reclaimed_args: Default::default(),
            kuna_kept_registers: Default::default(),
            kuna_noreturn_notes: Vec::new(),
            covermerge: None,
            cover_blocks: None,
            affecting_ops_revision: 0,
            localoverride: crate::overrides::Override::new(),
            union_map: std::collections::BTreeMap::new(),
            stack_write_views: std::collections::BTreeMap::new(),
            local_stack_views: Default::default(),
            stack_parameter_store_extents: std::collections::BTreeMap::new(),
            stack_objects: Vec::new(),
            stack_object_assertions: Vec::new(),
            stack_object_bound_uses: std::collections::BTreeSet::new(),
            stack_alias_holds: None,
            stack_frame_published: None,
            spontaneous_indirects: false,
            atomic_reads: Default::default(),
            kuna_loopkeep: Default::default(),
            carmel_empty_vector: None,
            kuna_assumed_modes: Default::default(),
            kuna_loop_targets: Default::default(),
            kuna_late_marks: None,
            callee_memory: std::collections::HashMap::new(),
            pending_comments: Vec::new(),
            kuna_tailmerge_dropped: Vec::new(),
            kuna_tailmerge_calls: Vec::new(),
            kuna_infertypes_settled: false,
            kuna_headless: None,
            kuna_call_target_types: std::collections::HashMap::new(),
            kuna_field_calls: Vec::new(),
            kuna_pipeline_failure: None,
            kuna_call_mechanisms: Default::default(),
            kuna_entry_values: Vec::new(),
            kuna_fspec_handles: Vec::new(),
            kuna_rejected_flow: Vec::new(),
            kuna_rejected_callee: Vec::new(),
            kuna_directive_symbols: Vec::new(),
            kuna_prior_names: Default::default(),
            kuna_default_name_end: 1,
            kuna_record_names: false,
            kuna_declared_widths: Default::default(),
            kuna_body: None,
            kuna_structure_flips: Vec::new(),
            kuna_name_snapshot: Vec::new(),
            kuna_directive_targets: std::collections::BTreeMap::new(),
            kuna_library_aliases: Vec::new(),
            kuna_wire_symbols: Vec::new(),
            kuna_wrapped_wire_storage: std::collections::BTreeMap::new(),
            kuna_wire_symbol_for_high: std::collections::BTreeMap::new(),
            kuna_callee_ret_writes: std::collections::HashMap::new(),
            kuna_callee_tree_writes: std::collections::HashMap::new(),
            kuna_argkeep_trees: std::collections::HashMap::new(),
            kuna_argkeep_carried: std::collections::HashMap::new(),
            kuna_argkeep_untaken: std::collections::HashSet::new(),
            kuna_callee_takes_none: std::collections::HashSet::new(),
            kuna_argkeep_readers: std::collections::HashSet::new(),
            kuna_wide: None,
            kuna_callwide: None,
            kuna_callee_entry_dead: std::collections::HashMap::new(),
            kuna_swift_self_unread: std::collections::HashSet::new(),
            kuna_hiddenret_vetoed: std::collections::HashSet::new(),
            kuna_own_entry_dead: None,
            kuna_callee_entry_through: std::collections::HashMap::new(),
            kuna_callee_forward: std::collections::HashMap::new(),
            kuna_protoorder_types: std::collections::HashMap::new(),
            kuna_protoorder_variadic: std::collections::HashMap::new(),
            kuna_returned_outputs: std::collections::HashMap::new(),
            kuna_callee_contract_armed: false,
            kuna_callee_split_calls: Vec::new(),
            kuna_callret_types: std::collections::HashMap::new(),
            kuna_narrowret: std::collections::HashMap::new(),
            kuna_narrowret_reads: std::collections::HashMap::new(),
            kuna_callret_withdrawn: std::collections::HashMap::new(),
            kuna_callret_data: std::rc::Rc::new(Vec::new()),
            kuna_forced_return: Vec::new(),
            kuna_forced_return_planted: Vec::new(),
            kuna_float_return_withdrawn: false,
            kuna_return_computed_with: false,
            kuna_signed_result: false,
            kuna_float_bits_return: false,
            kuna_callee_returns: std::collections::BTreeMap::new(),
            kuna_kept_void: false,
            kuna_demanded_return: None,
            kuna_call_guards: std::collections::BTreeMap::new(),
            kuna_result_guards: Default::default(),
            kuna_callee_float_bits: std::collections::BTreeSet::new(),
            kuna_callee_params: std::collections::BTreeMap::new(),
            kuna_callee_return_storage: std::collections::BTreeMap::new(),
            kuna_callee_extended: std::collections::BTreeMap::new(),
            kuna_callee_always_cut: std::collections::BTreeMap::new(),
            kuna_forced_claims: Vec::new(),
            kuna_wide_return: None,
            kuna_zext_word: None,
            kuna_float_pair_halves: std::collections::BTreeSet::new(),
            kuna_vfp_core_moves: std::collections::BTreeSet::new(),
            kuna_forced_scoring: false,
            kuna_spill_scoring: false,
            kuna_return_scratch: false,
            kuna_shared_float_call: None,
            kuna_callret_returned: Vec::new(),
            kuna_passthrough_claims: Vec::new(),
            kuna_passthrough_vararg_calls: Vec::new(),
            kuna_passthrough_stack_arg_calls: Vec::new(),
            kuna_passthrough_stub_jump: None,
            kuna_msvc_byval_sites: Vec::new(),
            kuna_readarg_vararg_calls: Vec::new(),
            kuna_stack_arg_stores: Default::default(),
            kuna_offered_args: Default::default(),
            kuna_known_float_reads: Vec::new(),
            kuna_passthrough_variadic: false,
            kuna_entry_reads: None,
            kuna_forwardable: None,
            kuna_moved_back_returns: Vec::new(),
            kuna_pairs_first_low: false,
            kuna_goes_on_at_push: false,
            kuna_calleevote_inputs: None,
            kuna_structflow_unions: None,
            kuna_structflow_measured: Vec::new(),
            kuna_callerargs: None,
            kuna_elfmain: None,
            kuna_main_handed: None,
            kuna_stated_entry: false,
            kuna_go_receiver: None,
            go_string_input: None,
            kuna_input_hints: None,
            kuna_calleevote_closed: false,
            kuna_elemptr_blocked: None,
            kuna_elemptr_adopt: None,
            kuna_elemptr_settled: None,
            kuna_elemptr_verdicts: std::cell::RefCell::new(std::collections::BTreeMap::new()),
            kuna_elemptr_constants: std::cell::RefCell::new(std::collections::BTreeSet::new()),
            kuna_elemptr_inputs: std::cell::RefCell::new(std::collections::BTreeMap::new()),
            kuna_elemptr_disputed: std::cell::Cell::new(false),
            kuna_elemptr_typed: std::cell::RefCell::new(std::collections::HashSet::new()),
            kuna_elemptr_no_objects: false,
            kuna_elemptr_stated: std::collections::HashMap::new(),
            kuna_pushed_registers: crate::kuna_retpushedhalf::PushedRegisters::default(),
            kuna_atomic_xadds: Vec::new(),
        })
    }

    // -----------------------------------------------------------------------
    // Simple accessors (C++ inline getters)
    // -----------------------------------------------------------------------

    /// Get the function's local symbol name (C++ `getName`).
    pub fn get_name(&self) -> &str {
        &self.name
    }
    /// Get the name to display in output (C++ `getDisplayName`).
    pub fn get_display_name(&self) -> &str {
        &self.display_name
    }
    /// (kuna, Phase 3) Override the display name (the C++ `displayName` set by
    /// `Funcdata::decode` when the host sent a template-simplified label): the
    /// ghidra-mode decompileAt keeps the RAW `name` as the Java-side identity
    /// (the `HighFunction.decode` name echo) while the printed signature uses
    /// this display form.
    pub fn set_display_name(&mut self, disp: &str) {
        self.display_name = disp.to_string();
    }
    /// Get the [`Override`](crate::overrides::Override) object for \b this function
    /// (C++ `getOverride`, `funcdata.hh:214`).
    pub fn get_override(&self) -> &crate::overrides::Override {
        &self.localoverride
    }
    /// Mutably get the [`Override`](crate::overrides::Override) for \b this function
    /// (C++ `getOverride` non-const).  The console override commands write here.
    pub fn get_override_mut(&mut self) -> &mut crate::overrides::Override {
        &mut self.localoverride
    }

    /// Buffer an analysis warning comment indexed at a placement address (C++
    /// `Funcdata::warning`, `funcdata.cc:119`): the emitter places it before the
    /// source expression mapping most closely to `ad`.
    ///
    /// The C++ prefixes the text with "WARNING (jumptable): " when
    /// `jumptablerecovery_on` is set, else "WARNING: ", and pushes the
    /// `Comment::warning` into `glb->commentdb` via `addCommentNoDuplicate`.  The
    /// merged Rust tree owns the comment database on the console `Architecture`
    /// (not `glb`), so the comment is buffered on the `Funcdata`
    /// ([`Self::drain_pending_comments`]) and flushed by the decompile drive.
    pub fn warning(&mut self, txt: &str, ad: &Address) {
        let msg = self.warning_prefix() + txt;
        self.kuna_note_noreturn(crate::architecture::comment_type::warning, ad, &msg);
        self.pending_comments.push((
            crate::architecture::comment_type::warning,
            ad.clone(),
            msg,
        ));
    }

    /// Buffer an analysis warning comment for the function header (C++
    /// `Funcdata::warningHeader`, `funcdata.cc:135`): emitted in the block comment
    /// printed right before the prototype, indexed at the function entry address.
    pub fn warning_header(&mut self, txt: &str) {
        let msg = self.warning_prefix() + txt;
        let entry = self.baseaddr.clone();
        self.pending_comments.push((
            crate::architecture::comment_type::warningheader,
            entry,
            msg,
        ));
    }

    /// The "WARNING: " / "WARNING (jumptable): " prefix the C++ `warning`/
    /// `warningHeader` prepend depending on `jumptablerecovery_on`
    /// (`funcdata.cc:123-126`).
    fn warning_prefix(&self) -> String {
        if (self.flags & funcdata_flags::jumptablerecovery_on) != 0 {
            "WARNING (jumptable): ".to_string()
        } else {
            "WARNING: ".to_string()
        }
    }

    /// Drain the buffered analysis comments produced during flow follow (the
    /// `(comment_type, placement_address, text)` triples; the function address is
    /// [`Self::get_address`]).  Called by the decompile drive to flush them into
    /// the console `Architecture`'s `commentdb`.
    pub fn drain_pending_comments(
        &mut self,
    ) -> Vec<(kuna_base::types::uint4, Address, String)> {
        std::mem::take(&mut self.pending_comments)
    }

    /// Discard the buffered comments of any type in `types`.
    pub fn drop_pending_comments(&mut self, types: kuna_base::types::uint4) {
        self.pending_comments.retain(|(tp, _, _)| tp & types == 0);
    }

    /// How many analysis comments are buffered (a mark for
    /// [`Self::truncate_pending_comments`]).
    pub fn pending_comment_count(&self) -> usize {
        self.pending_comments.len()
    }

    /// Drop the comments buffered after `mark`: a discarded flow's statements.
    pub fn truncate_pending_comments(&mut self, mark: usize) {
        self.pending_comments.truncate(mark);
    }

    /// Read-only view of the buffered analysis comments (the
    /// `(comment_type, placement_address, text)` triples that
    /// [`Self::drain_pending_comments`] will hand to the console `Architecture`'s
    /// comment database).
    ///
    /// Used by [`crate::p8_structure::kuna_condfold`] to decline folding a basic
    /// block that carries an instruction comment into a condition operand: the
    /// printer suppresses `emitCommentGroup` under `comma_separate`, so such a
    /// fold would silently drop the comment.
    pub fn pending_comments_ref(
        &self,
    ) -> &[(kuna_base::types::uint4, Address, String)] {
        &self.pending_comments
    }

    /// Buffer an already-prefixed comment triple (the cross-function carry path:
    /// `FlowInfo::inlineFlow` drains a nested callee flow's buffered comments and
    /// re-buffers them on the top-level function, since both reach the same
    /// `glb->commentdb` in C++).  The text already carries its "WARNING: " prefix.
    pub fn push_raw_comment(
        &mut self,
        tp: kuna_base::types::uint4,
        ad: Address,
        txt: String,
    ) {
        self.kuna_note_noreturn(tp, &ad, &txt);
        self.pending_comments.push((tp, ad, txt));
    }

    /// (kuna tailform) Remember a warning the printer shows as `// no-return`.
    fn kuna_note_noreturn(&mut self, tp: kuna_base::types::uint4, ad: &Address, txt: &str) {
        if tp == crate::architecture::comment_type::warning && crate::printc::warning_slug(txt) == "no-return" {
            self.kuna_noreturn_notes.push(ad.clone());
        }
    }

    /// (kuna tailform) Whether flow warned that the call at `ad` does not return.
    pub fn kuna_noreturn_note(&self, ad: &Address) -> bool {
        self.kuna_noreturn_notes.contains(ad)
    }

    /// (kuna) Record why the decompile pipeline aborted for this function.
    ///
    /// Called by a front-end that catches the drive's recoverable per-function
    /// error and keeps the previous `Funcdata` around to render (the console
    /// `decompile` command).  Newlines are folded and any comment terminator
    /// neutralized so the text is safe to plant in the emitted C.
    pub fn set_kuna_pipeline_failure(&mut self, reason: &str) {
        let flat: String = reason
            .chars()
            .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
            .collect();
        self.kuna_pipeline_failure = Some(flat.replace("*/", "* /").trim().to_string());
    }

    /// (kuna) Why the decompile pipeline aborted for this function, if it did.
    pub fn kuna_pipeline_failure(&self) -> Option<&str> {
        self.kuna_pipeline_failure.as_deref()
    }

    /// (kuna) Record a flow override [`Self::override_flow`] refused at `addr`.
    /// Idempotent per `(addr, type_)`, so a restart re-flow that re-attempts the
    /// same override does not report it twice.
    pub fn note_rejected_flow_override(
        &mut self,
        addr: Address,
        type_: kuna_base::types::uint4,
        reason: &str,
    ) {
        if self.kuna_rejected_flow.iter().any(|(a, t, _)| a == &addr && *t == type_) {
            return;
        }
        self.kuna_rejected_flow.push((addr, type_, reason.to_string()));
    }

    /// (kuna) The flow overrides this function's flow follow refused.
    pub fn kuna_rejected_flow_overrides(&self) -> &[(Address, kuna_base::types::uint4, String)] {
        &self.kuna_rejected_flow
    }

    /// (kuna) The undeclared argument registers written for each locked call
    /// (`p4_calls/kuna_lockedcallargs.rs`).
    pub fn kuna_locked_call_writes(&self) -> &[crate::kuna_lockedcallargs::UndeclaredWrites] {
        &self.kuna_locked_call_writes
    }

    /// (kuna) Record a stated indirect-call destination the flow did not apply.
    /// Idempotent per call site.
    pub fn note_rejected_callee_override(&mut self, site: Address, callee: Address, reason: &str) {
        if self.kuna_rejected_callee.iter().any(|(s, _, _)| s == &site) {
            return;
        }
        self.kuna_rejected_callee.push((site, callee, reason.to_string()));
    }

    /// (kuna) The stated indirect-call destinations this function's flow did
    /// not apply.
    pub fn kuna_rejected_callee_overrides(&self) -> &[(Address, Address, String)] {
        &self.kuna_rejected_callee
    }

    /// (kuna `--assert`) The Symbols a `name`/`type` directive touched on this pass.
    pub fn kuna_directive_symbols(&self) -> &[DirectiveSymbol] {
        &self.kuna_directive_symbols
    }

    /// (kuna `--assert`) Record that a directive touched `entry.symbol`.  The
    /// first record wins, so the identifier kept is the one the pass printed.
    pub fn kuna_record_directive_symbol(&mut self, entry: DirectiveSymbol) {
        if self.kuna_directive_symbols.iter().any(|d| d.symbol == entry.symbol) {
            return;
        }
        self.kuna_directive_symbols.push(entry);
    }

    /// (kuna `--assert`) Record that a `type` directive retyped `symbol`, and
    /// the unit type it gave the printed variable, if any.
    pub fn kuna_set_directive_retype(
        &mut self,
        symbol: crate::database::SymbolId,
        unit_type: Option<crate::kuna_stablenames::UnitRetype>,
    ) {
        if let Some(entry) = self.kuna_directive_symbols.iter_mut().find(|d| d.symbol == symbol) {
            entry.retyped = true;
            entry.unit_type = unit_type;
        }
    }

    /// (kuna `--assert`) Record that a `type` directive changed the width of
    /// the stack local `symbol`, which was `width` before.
    pub fn kuna_set_directive_resized(&mut self, symbol: crate::database::SymbolId, width: int4) {
        if let Some(entry) = self.kuna_directive_symbols.iter_mut().find(|d| d.symbol == symbol) {
            entry.resized.get_or_insert(width);
        }
    }

    /// (kuna `--assert`) The previous decompile's default numbering to keep.
    pub fn kuna_prior_names(&self) -> &crate::kuna_stablenames::PriorNames {
        &self.kuna_prior_names
    }

    pub fn seed_prior_names(&mut self, prior: crate::kuna_stablenames::PriorNames) {
        self.kuna_prior_names = prior;
    }

    /// One past the last default index the naming pass handed out.
    pub fn kuna_default_name_end(&self) -> int4 {
        self.kuna_default_name_end
    }

    pub fn set_kuna_default_name_end(&mut self, end: int4) {
        self.kuna_default_name_end = end;
    }

    /// (kuna `--assert`) Should the naming pass record its numbering?
    pub fn kuna_record_names(&self) -> bool {
        self.kuna_record_names
    }

    pub fn set_kuna_record_names(&mut self, on: bool) {
        self.kuna_record_names = on;
    }
    /// (kuna deobf) What the stages after the flow may assume of the body
    /// and how they analyse it: a recovered body's, or [`NATIVE`]'s for a
    /// function lifted from its own bytes.
    ///
    /// [`NATIVE`]: crate::kuna_body::NATIVE
    pub fn kuna_body(&self) -> &crate::kuna_body::BodyFacts {
        self.kuna_body.as_ref().map_or(&crate::kuna_body::NATIVE, |b| &b.facts)
    }
    /// (kuna deobf) The recovered body the function is lifted from.
    pub fn kuna_recovered(&self) -> Option<&std::rc::Rc<crate::kuna_body::RecoveredBody>> {
        self.kuna_body.as_ref()
    }
    pub fn kuna_set_body(&mut self, body: Option<std::rc::Rc<crate::kuna_body::RecoveredBody>>) {
        self.kuna_body = body;
    }
    pub fn kuna_structure_flips_mut(&mut self) -> &mut Vec<BlockId> {
        &mut self.kuna_structure_flips
    }

    /// The numbering the naming pass recorded (empty unless asked to).
    pub fn kuna_name_snapshot(&self) -> &[(String, crate::kuna_stablenames::Keys)] {
        &self.kuna_name_snapshot
    }

    /// (kuna `--assert`) The local each replayed rename or retype reached, by
    /// the name the previous decompile printed it under.
    pub fn kuna_directive_targets(&self) -> &std::collections::BTreeMap<String, crate::context::HighVariableId> {
        &self.kuna_directive_targets
    }

    pub fn set_kuna_directive_targets(
        &mut self,
        targets: std::collections::BTreeMap<String, crate::context::HighVariableId>,
    ) {
        self.kuna_directive_targets = targets;
    }

    pub fn set_kuna_name_snapshot(&mut self, snapshot: Vec<(String, crate::kuna_stablenames::Keys)>) {
        self.kuna_name_snapshot = snapshot;
    }

    /// (kuna `bejoin evidence`) Hold the wide-return verdicts the driver took
    /// for this function and its callees.
    pub fn kuna_set_wide(&mut self, wide: crate::kuna_bejoin::WideView) {
        self.kuna_wide = Some(wide);
    }

    /// (kuna `bejoin evidence`) The wide-return verdicts and the model's pair,
    /// when the driver took them.
    pub fn kuna_wide(&self) -> Option<&crate::kuna_bejoin::WideView> {
        self.kuna_wide.as_ref()
    }

    pub(crate) fn kuna_set_callwide(&mut self, proof: Option<Rc<crate::p4_calls::kuna_callwide::Ledger>>) {
        self.kuna_callwide = proof;
    }

    pub(crate) fn kuna_callwide(&self) -> Option<&crate::p4_calls::kuna_callwide::Ledger> {
        self.kuna_callwide.as_deref()
    }

    /// (kuna `libcnames`) The library names the naming pass gave numbered locals.
    pub fn kuna_library_aliases(&self) -> &[crate::kuna_libcnames::LibraryAlias] {
        &self.kuna_library_aliases
    }

    pub fn set_kuna_library_aliases(&mut self, aliases: Vec<crate::kuna_libcnames::LibraryAlias>) {
        self.kuna_library_aliases = aliases;
    }

    /// (kuna `rustabi`) Record what a probe of `entry`'s body proved about the
    /// registers it writes.
    pub fn kuna_set_callee_ret_writes(
        &mut self,
        entry: &Address,
        writes: std::rc::Rc<crate::kuna_rustabi::CalleeReturnWrites>,
    ) {
        if let Some(sp) = entry.get_space() {
            self.kuna_callee_ret_writes.insert((sp.get_index(), entry.get_offset()), writes);
        }
    }

    /// (kuna `rustabi`) The recorded probe of `entry`'s body, if one was taken.
    pub fn kuna_callee_ret_writes(
        &self,
        entry: &Address,
    ) -> Option<&crate::kuna_rustabi::CalleeReturnWrites> {
        let sp = entry.get_space()?;
        self.kuna_callee_ret_writes.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna `callkeep`) Record the union of the writes of `entry`'s body and of
    /// every function it calls.
    pub fn kuna_set_callee_tree_writes(
        &mut self,
        entry: &Address,
        writes: std::rc::Rc<crate::kuna_rustabi::CalleeReturnWrites>,
    ) {
        if let Some(sp) = entry.get_space() {
            self.kuna_callee_tree_writes.insert((sp.get_index(), entry.get_offset()), writes);
        }
    }

    /// (kuna `callkeep`) The recorded call-tree union for `entry`, if one was taken.
    pub fn kuna_callee_tree_writes(
        &self,
        entry: &Address,
    ) -> Option<&crate::kuna_rustabi::CalleeReturnWrites> {
        let sp = entry.get_space()?;
        self.kuna_callee_tree_writes.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna `argkeep`) Record the call-tree union read for one callee and
    /// register.
    pub fn kuna_set_argkeep_tree(
        &mut self,
        key: crate::p4_calls::kuna_argkeep::TreeKey,
        writes: std::rc::Rc<crate::kuna_rustabi::CalleeReturnWrites>,
    ) {
        self.kuna_argkeep_trees.insert(key, writes);
    }

    /// (kuna `argkeep`) Record the argument registers carried from `call` to a
    /// later call that reads them, each with that call.
    pub fn kuna_set_argkeep_carried(&mut self, call: crate::context::OpId, regs: Vec<((int4, u64, int4), crate::context::OpId)>) {
        self.kuna_argkeep_carried.insert(call, regs);
    }

    /// (kuna `argkeep`) Record that the call tree of a callee never takes a
    /// register.
    pub fn kuna_set_argkeep_untaken(&mut self, key: crate::p4_calls::kuna_argkeep::TreeKey) {
        self.kuna_argkeep_untaken.insert(key);
    }

    /// (kuna `argkeep`) Does the call tree of a callee never take a register?
    pub fn kuna_argkeep_untaken(&self, key: &crate::p4_calls::kuna_argkeep::TreeKey) -> bool {
        self.kuna_argkeep_untaken.contains(key)
    }

    /// (kuna) Record that the call tree of the callee at `key` takes no
    /// argument register.
    pub fn kuna_set_callee_takes_none(&mut self, key: (kuna_base::types::int4, u64)) {
        self.kuna_callee_takes_none.insert(key);
    }

    /// (kuna) Does the call tree of the callee at `key` take no argument register?
    pub fn kuna_callee_takes_none(&self, key: &(kuna_base::types::int4, u64)) -> bool {
        self.kuna_callee_takes_none.contains(key)
    }

    /// (kuna `argkeep`) Record that a carried register reaches the CALL `op`.
    pub fn kuna_add_argkeep_reader(&mut self, op: crate::context::OpId) {
        self.kuna_argkeep_readers.insert(op);
    }

    /// (kuna `argkeep`) Does some carried register reach the CALL `op`?
    pub fn kuna_argkeep_is_reader(&self, op: crate::context::OpId) -> bool {
        self.kuna_argkeep_readers.contains(&op)
    }

    /// (kuna `argkeep`) The argument registers carried from `call`.
    pub fn kuna_argkeep_carried(&self, call: crate::context::OpId) -> &[((int4, u64, int4), crate::context::OpId)] {
        self.kuna_argkeep_carried.get(&call).map_or(&[], |v| v.as_slice())
    }

    /// (kuna `argkeep`) The call-tree union recorded for one callee and register.
    pub fn kuna_argkeep_tree(
        &self,
        key: &crate::p4_calls::kuna_argkeep::TreeKey,
    ) -> Option<&crate::kuna_rustabi::CalleeReturnWrites> {
        self.kuna_argkeep_trees.get(key).map(|r| r.as_ref())
    }

    /// (kuna `calleedeadarg`) Record what a probe of `entry`'s body proved about
    /// the registers it never reads before writing.
    pub fn kuna_set_callee_entry_dead(
        &mut self,
        entry: &Address,
        dead: std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>,
    ) {
        if let Some(sp) = entry.get_space() {
            self.kuna_callee_entry_dead.insert((sp.get_index(), entry.get_offset()), dead);
        }
    }

    /// (kuna `swiftcall`) Record that `entry`'s body does not read `swiftself`
    /// before writing it.
    pub fn kuna_set_swift_self_unread(&mut self, entry: &Address) {
        if let Some(sp) = entry.get_space() {
            self.kuna_swift_self_unread.insert((sp.get_index(), entry.get_offset()));
        }
    }

    /// (kuna `swiftcall`) Was `entry`'s body seen not to read `swiftself` first?
    pub fn kuna_swift_self_unread(&self, entry: &Address) -> bool {
        entry.get_space().is_some_and(|sp| self.kuna_swift_self_unread.contains(&(sp.get_index(), entry.get_offset())))
    }

    /// (kuna `calleedeadarg`) The recorded entry-liveness probe of `entry`'s
    /// body, if one was taken.
    pub fn kuna_callee_entry_dead(
        &self,
        entry: &Address,
    ) -> Option<&crate::kuna_calleedeadarg::CalleeEntryDead> {
        let sp = entry.get_space()?;
        self.kuna_callee_entry_dead.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna `calleefilledarg`) The same probe, shared, for a `ParamActive` to
    /// hold through `fillinMap`.
    pub fn kuna_callee_entry_dead_shared(
        &self,
        entry: &Address,
    ) -> Option<std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>> {
        let sp = entry.get_space()?;
        self.kuna_callee_entry_dead.get(&(sp.get_index(), entry.get_offset())).cloned()
    }

    /// (kuna `hiddenretarg`) Remember the leaves of a value vetoed from a call.
    pub fn kuna_note_hiddenret_vetoed(&mut self, leaves: &[VarnodeId]) {
        self.kuna_hiddenret_vetoed.extend(leaves.iter().copied());
    }

    /// (kuna `hiddenretarg`) Was `vn` part of a value vetoed from a call?
    pub fn kuna_hiddenret_vetoed(&self, vn: VarnodeId) -> bool {
        self.kuna_hiddenret_vetoed.contains(&vn)
    }

    /// (kuna `armfloatargs`) Record the entry-liveness probe of this function's
    /// own body.
    pub fn kuna_set_own_entry_dead(&mut self, dead: std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>) {
        self.kuna_own_entry_dead = Some(dead);
    }

    /// (kuna `armfloatargs`) The entry-liveness probe of this function's own
    /// body, if one was taken.
    pub fn kuna_own_entry_dead(&self) -> Option<&crate::kuna_calleedeadarg::CalleeEntryDead> {
        self.kuna_own_entry_dead.as_deref()
    }

    /// (kuna `passthrough`) Record the probe of `entry`'s body with what its
    /// direct calls' targets take added.
    pub fn kuna_set_callee_entry_through(
        &mut self,
        entry: &Address,
        facts: std::rc::Rc<crate::kuna_calleedeadarg::CalleeEntryDead>,
    ) {
        if let Some(sp) = entry.get_space() {
            self.kuna_callee_entry_through.insert((sp.get_index(), entry.get_offset()), facts);
        }
    }

    /// (kuna `passthrough`) The probe of `entry`'s body with what its direct
    /// calls' targets take added, if one was taken.
    pub fn kuna_callee_entry_through(
        &self,
        entry: &Address,
    ) -> Option<&crate::kuna_calleedeadarg::CalleeEntryDead> {
        let sp = entry.get_space()?;
        self.kuna_callee_entry_through.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna `argclobber`) Record what a caller's value in a register can reach
    /// once the callee entered at `entry` has it.
    pub fn kuna_set_callee_forward(
        &mut self,
        entry: &Address,
        fwd: std::rc::Rc<crate::kuna_calleedeadarg::ForwardTransfer>,
    ) {
        if let Some(sp) = entry.get_space() {
            self.kuna_callee_forward.insert((sp.get_index(), entry.get_offset()), fwd);
        }
    }

    /// (kuna `argclobber`) The forwarding resolution recorded for `entry`, if
    /// one was taken.
    pub fn kuna_callee_forward(
        &self,
        entry: &Address,
    ) -> Option<&crate::kuna_calleedeadarg::ForwardTransfer> {
        let sp = entry.get_space()?;
        self.kuna_callee_forward.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna callee-contract) Arm or disarm the P4 trial-storage bootstrap for
    /// this drive.
    pub fn kuna_set_callee_contract_armed(&mut self, armed: bool) {
        self.kuna_callee_contract_armed = armed;
    }

    /// (kuna callee-contract) Is the P4 trial-storage bootstrap armed?
    pub fn kuna_callee_contract_armed(&self) -> bool {
        self.kuna_callee_contract_armed
    }

    /// (kuna callee-contract) Queue a direct callee whose active input trial sits
    /// in a preferred-split register, and pause `ActionActiveParam` before it
    /// binds the argument list so the drive can state the callee's types.
    pub fn kuna_queue_callee_split_call(&mut self, entry: Address) {
        self.kuna_callee_split_calls.push(entry);
    }

    /// (kuna callee-contract) Take the queued direct callees (the drive's pause
    /// request).
    pub fn kuna_take_callee_split_calls(&mut self) -> Vec<Address> {
        std::mem::take(&mut self.kuna_callee_split_calls)
    }

    /// (kuna `passthrough`) Record that the call `op` refused its argument in
    /// `[addr, addr+size)`, which the processor spec names `name` when it is a
    /// register.
    pub fn kuna_note_refused_argument(&mut self, op: crate::context::OpId, addr: Address, size: int4, name: String) {
        if !self.kuna_refused_args.iter().any(|(o, a, s, _)| *o == op && *a == addr && *s == size) {
            self.kuna_refused_args.push((op, addr, size, name));
        }
    }

    /// (kuna `passthrough`) Record that the call `op` keeps inputs its binding
    /// could not rewrite; each one is noted as refused too
    /// ([`Self::kuna_note_refused_argument`]).
    pub fn kuna_note_unbound_call(&mut self, op: crate::context::OpId) {
        if !self.kuna_unbound_calls.contains(&op) {
            self.kuna_unbound_calls.push(op);
        }
    }

    /// (kuna `passthrough`) Record that `bound` of the inputs after the target
    /// of the call `op`, whose binding refused an argument, are at their true
    /// places, replacing an earlier count.
    pub fn kuna_note_bound_arguments(&mut self, op: crate::context::OpId, bound: u32) {
        match self.kuna_bound_arguments.iter_mut().find(|(o, _)| *o == op) {
            Some(entry) => entry.1 = bound,
            None => self.kuna_bound_arguments.push((op, bound)),
        }
    }

    /// (kuna `passthrough`) How many inputs after the target of the call `op`
    /// its binding left at their true places ([`Self::kuna_note_bound_arguments`]).
    pub fn kuna_bound_arguments(&self, op: crate::context::OpId) -> Option<u32> {
        self.kuna_bound_arguments.iter().find(|(o, _)| *o == op).map(|(_, n)| *n)
    }

    /// (kuna `passthrough`) Record that the call `op` returns a value in
    /// `[addr, addr+size)` beside its stated result.
    pub fn kuna_note_returned_member(&mut self, op: crate::context::OpId, addr: Address, size: int4) {
        self.kuna_returned_members.push((op, addr, size));
    }

    /// (kuna `passthrough`) Does the call `op` return a value in `[addr,
    /// addr+size)` beside its stated result ([`Self::kuna_note_returned_member`])?
    pub fn kuna_returns_member(&self, op: crate::context::OpId, addr: &Address, size: int4) -> bool {
        self.kuna_returned_members.iter().any(|(o, a, n)| *o == op && a == addr && *n == size)
    }

    /// (kuna `passthrough`) Every call that keeps inputs its binding could not
    /// rewrite ([`Self::kuna_note_unbound_call`]).
    pub fn kuna_unbound_calls(&self) -> &[crate::context::OpId] {
        &self.kuna_unbound_calls
    }

    /// (kuna `passthrough`) Every argument a call's binding refused, in the
    /// order refused ([`Self::kuna_note_refused_argument`]).
    pub fn kuna_refused_arguments(&self) -> &[(crate::context::OpId, Address, int4, String)] {
        &self.kuna_refused_args
    }

    /// (kuna `protoorder types`) Record the named parameters' storage of the
    /// variadic callee entered at `entry`.
    pub fn kuna_set_protoorder_variadic(
        &mut self,
        entry: &Address,
        named: std::rc::Rc<crate::kuna_protoorder::NamedParams>,
    ) {
        if let Some(sp) = entry.get_space() {
            self.kuna_protoorder_variadic.insert((sp.get_index(), entry.get_offset()), named);
        }
    }

    /// (kuna `protoorder types`) The named parameters' storage the variadic
    /// callee entered at `entry` recovered, when it was decompiled first.
    pub fn kuna_protoorder_variadic(&self, entry: &Address) -> Option<&crate::kuna_protoorder::NamedParams> {
        let sp = entry.get_space()?;
        self.kuna_protoorder_variadic.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna `protoorder types`) Record the types a callee's own recovery stated
    /// for the function entered at `entry`.
    pub fn kuna_set_protoorder_types(
        &mut self,
        entry: &Address,
        stated: std::rc::Rc<crate::kuna_protoorder::RecoveredTypes>,
    ) {
        if let Some(sp) = entry.get_space() {
            self.kuna_set_protoorder_types_by((sp.get_index(), entry.get_offset()), stated);
        }
    }

    /// (kuna `protoorder types`) The same by the key that `Architecture` files it under.
    pub fn kuna_set_protoorder_types_by(
        &mut self,
        key: (int4, kuna_base::types::uintb),
        stated: std::rc::Rc<crate::kuna_protoorder::RecoveredTypes>,
    ) {
        self.kuna_protoorder_types.insert(key, stated);
    }

    /// (kuna `callrettype`) Record what the callee filed under `key` returns.
    pub fn kuna_set_callret_type(
        &mut self,
        key: (int4, kuna_base::types::uintb),
        stated: std::rc::Rc<crate::kuna_callrettype::StatedReturn>,
    ) {
        self.kuna_callret_types.insert(key, stated);
    }

    /// (kuna `narrowret`) Record the narrow value the callee filed under `key` returns.
    pub fn kuna_set_narrowret(
        &mut self,
        key: (int4, kuna_base::types::uintb),
        stated: std::rc::Rc<crate::kuna_narrowret::NarrowReturn>,
    ) {
        self.kuna_narrowret.insert(key, stated);
    }

    /// (kuna `narrowret`) The narrow value the callee filed under `key` returns.
    pub fn kuna_narrowret(&self, key: (int4, kuna_base::types::uintb)) -> Option<&crate::kuna_narrowret::NarrowReturn> {
        self.kuna_narrowret.get(&key).map(|r| r.as_ref())
    }

    /// (kuna `narrowret`) Note what this function read of the output of the
    /// CALL `op` before `narrowret` narrowed it.
    pub fn kuna_note_narrowret_read(&mut self, op: crate::context::OpId, before: crate::kuna_narrowret::ReadBefore) {
        self.kuna_narrowret_reads.insert(op, before);
    }

    /// (kuna `narrowret`) What this function read of the output of the CALL
    /// `op` before `narrowret` narrowed it, if it did.
    pub fn kuna_narrowret_read(&self, op: crate::context::OpId) -> Option<&crate::kuna_narrowret::ReadBefore> {
        self.kuna_narrowret_reads.get(&op)
    }

    /// (kuna `floatreg`) Record a statement this caller refused.
    pub fn kuna_set_callret_withdrawn(
        &mut self,
        key: (int4, kuna_base::types::uintb),
        stated: std::rc::Rc<crate::kuna_callrettype::StatedReturn>,
    ) {
        self.kuna_callret_withdrawn.insert(key, stated);
    }

    /// (kuna `floatreg`) What the callee at `key` stated it returns, whether
    /// or not this caller took the statement.
    pub fn kuna_callret_stated(
        &self,
        key: (int4, kuna_base::types::uintb),
    ) -> Option<&crate::kuna_callrettype::StatedReturn> {
        self.kuna_callret_types.get(&key).or_else(|| self.kuna_callret_withdrawn.get(&key)).map(|r| r.as_ref())
    }

    /// (kuna `callrettype`) Record the loader's data ranges.
    pub fn kuna_set_callret_data(&mut self, ranges: std::rc::Rc<Vec<(u64, u64)>>) {
        self.kuna_callret_data = ranges;
    }

    /// (kuna `voidret`) Record the return storage this function's callers read.
    pub fn kuna_set_forced_return(&mut self, forced: Vec<(Address, int4)>) {
        self.kuna_forced_return = forced;
    }

    /// (kuna `voidret`) The return storage this function's callers read, by register.
    pub fn kuna_forced_return(&self) -> &[(Address, int4)] {
        &self.kuna_forced_return
    }

    /// (kuna `voidret`) Record what each callee's last decompile recovered it returns.
    pub fn kuna_set_callee_returns(
        &mut self,
        returns: std::collections::BTreeMap<(int4, kuna_base::types::uintb), crate::kuna_voidret::Returns>,
    ) {
        self.kuna_callee_returns = returns;
    }

    /// (kuna) Seed that live code uses what this function leaves in its result register,
    /// with the functions it calls of which that is so as well.
    pub(crate) fn kuna_set_demanded_return(
        &mut self,
        callees: std::collections::BTreeSet<(int4, kuna_base::types::uintb)>,
    ) {
        self.kuna_demanded_return = Some(callees);
    }

    /// (kuna) Does live code use what the function keyed `callee` leaves there, too?
    pub(crate) fn kuna_demanded_callee(&self, callee: (int4, kuna_base::types::uintb)) -> bool {
        self.kuna_demanded_return.as_ref().is_some_and(|callees| callees.contains(&callee))
    }

    /// (kuna) Does live code use what this function leaves in its result register?
    pub(crate) fn kuna_demanded_return(&self) -> bool {
        self.kuna_demanded_return.is_some()
    }

    /// (kuna `voidret`) Note a `void` callee's result this function's return would be.
    pub fn kuna_note_forced_claim(&mut self, claim: ((int4, kuna_base::types::uintb), (Address, int4))) {
        if !self.kuna_forced_claims.contains(&claim) {
            self.kuna_forced_claims.push(claim);
        }
    }

    /// (kuna `voidret`) The `void` callees' results this function's return would be.
    pub fn kuna_forced_claims(&self) -> &[((int4, kuna_base::types::uintb), (Address, int4))] {
        &self.kuna_forced_claims
    }

    /// (kuna `voidret`) Record the storage this function's callers read of the
    /// word it returns zero-extended.
    pub fn kuna_set_wide_return(&mut self, wide: Option<(Address, int4)>) {
        self.kuna_wide_return = wide;
    }

    /// (kuna `voidret`) The storage this function's callers read of the word it
    /// returns zero-extended, wider than the word.
    pub fn kuna_wide_return(&self) -> Option<&(Address, int4)> {
        self.kuna_wide_return.as_ref()
    }

    /// (kuna `voidret`) Note the zero-extended word the RETURN pull trims the
    /// return to, and whether its sign bit may be set at any RETURN.
    pub fn kuna_note_zext_word(&mut self, addr: Address, size: int4, sign: bool) {
        let before = self.kuna_zext_word.as_ref().is_some_and(|(a, s, b)| *a == addr && *s == size && *b);
        self.kuna_zext_word = Some((addr, size, sign || before));
    }

    /// (kuna `voidret`) The zero-extended word the RETURN pull trimmed the return
    /// to, and whether its sign bit may be set.
    pub fn kuna_zext_word(&self) -> Option<&(Address, int4, bool)> {
        self.kuna_zext_word.as_ref()
    }

    /// (kuna `floatbits`) Seed the callees whose float return the bits of a
    /// float-register input made one.
    pub fn kuna_set_callee_float_bits(&mut self, callees: std::collections::BTreeSet<(int4, kuna_base::types::uintb)>) {
        self.kuna_callee_float_bits = callees;
    }

    /// (kuna `floatbits`) Did the callee keyed `key` return a float for the
    /// bits of its float-register input?
    pub fn kuna_callee_float_bits(&self, key: (int4, kuna_base::types::uintb)) -> bool {
        self.kuna_callee_float_bits.contains(&key)
    }

    /// (kuna `voidret`) What the callee at `key` was last recovered to return.
    pub fn kuna_callee_returns(&self, key: (int4, kuna_base::types::uintb)) -> Option<crate::kuna_voidret::Returns> {
        self.kuna_callee_returns.get(&key).copied()
    }

    /// (kuna `voidret`) Record the storage each callee's last decompile returned a value in.
    pub fn kuna_set_callee_return_storage(
        &mut self,
        storage: std::collections::BTreeMap<(int4, kuna_base::types::uintb), (Address, int4)>,
    ) {
        self.kuna_callee_return_storage = storage;
    }

    /// (kuna `voidret`) The storage the callee at `key` last returned a value in.
    pub fn kuna_callee_return_storage(&self, key: (int4, kuna_base::types::uintb)) -> Option<&(Address, int4)> {
        self.kuna_callee_return_storage.get(&key)
    }

    /// (kuna `voidret`) Record the callees whose every result is cut, and the size to cut it from.
    pub fn kuna_set_callee_always_cut(&mut self, always_cut: std::collections::BTreeMap<(int4, kuna_base::types::uintb), int4>) {
        self.kuna_callee_always_cut = always_cut;
    }

    /// (kuna `voidret`) The size to cut every result of the callee at `key` from, if it is always cut.
    pub fn kuna_callee_always_cut(&self, key: (int4, kuna_base::types::uintb)) -> Option<int4> {
        self.kuna_callee_always_cut.get(&key).copied()
    }

    /// (kuna `voidret`) Record the fewest low bytes that the value each callee returns only extends.
    pub fn kuna_set_callee_extended(
        &mut self,
        extended: std::collections::BTreeMap<(int4, kuna_base::types::uintb), int4>,
    ) {
        self.kuna_callee_extended = extended;
    }

    /// (kuna `voidret`) The fewest low bytes that the value the callee at `key` returns only extends.
    pub fn kuna_callee_extended(&self, key: (int4, kuna_base::types::uintb)) -> Option<int4> {
        self.kuna_callee_extended.get(&key).copied()
    }

    /// (kuna `voidret`) Record the parameter classes each callee's last decompile recovered.
    pub fn kuna_set_callee_params(
        &mut self,
        params: std::collections::BTreeMap<(int4, kuna_base::types::uintb), Vec<Option<bool>>>,
    ) {
        self.kuna_callee_params = params;
    }

    /// (kuna `voidret`) Is the callee at `key`'s parameter `index`, as its last
    /// decompile recovered it, a float (`Some(true)`) or an integer or pointer?
    pub fn kuna_callee_param_float(&self, key: (int4, kuna_base::types::uintb), index: usize) -> Option<bool> {
        self.kuna_callee_params.get(&key).and_then(|p| p.get(index).copied().flatten())
    }

    /// (kuna `floatreg`) Note a narrow float register whose pair the code touches.
    pub fn kuna_note_float_pair_half(&mut self, key: (int4, kuna_base::types::uintb)) {
        self.kuna_float_pair_halves.insert(key);
    }

    /// (kuna `floatreg`) Does the code touch the other half of this register's pair?
    pub fn kuna_float_pair_half(&self, key: (int4, kuna_base::types::uintb)) -> bool {
        self.kuna_float_pair_halves.contains(&key)
    }

    /// (kuna `armfloatargs`) Note the instruction at `at` that moves the d
    /// register at `(space, offset)` whole into the core register pair starting
    /// at `low`.
    pub fn kuna_note_vfp_core_move(&mut self, key: (int4, kuna_base::types::uintb, kuna_base::types::uintb), at: kuna_base::types::uintb) {
        self.kuna_vfp_core_moves.insert((key.0, key.1, key.2, at));
    }

    /// (kuna `armfloatargs`) The offsets of the instructions that move that d
    /// register whole into the core register pair starting at `low`.
    pub fn kuna_vfp_core_moves(
        &self,
        key: (int4, kuna_base::types::uintb, kuna_base::types::uintb),
    ) -> impl Iterator<Item = kuna_base::types::uintb> + '_ {
        self.kuna_vfp_core_moves
            .range((key.0, key.1, key.2, 0)..=(key.0, key.1, key.2, kuna_base::types::uintb::MAX))
            .map(|k| k.3)
    }

    #[cfg(test)]
    pub(crate) fn kuna_vfp_core_moves_len(&self) -> usize {
        self.kuna_vfp_core_moves.len()
    }


    /// (kuna `voidret`) Withdraw, or restore, the float-register vote on the return.
    pub fn kuna_set_float_return_withdrawn(&mut self, withdrawn: bool) {
        self.kuna_float_return_withdrawn = withdrawn;
    }

    /// (kuna `voidret`) Is the float-register vote on the return withdrawn?
    pub fn kuna_float_return_withdrawn(&self) -> bool {
        self.kuna_float_return_withdrawn
    }

    /// (kuna `voidret`) Record whether a caller computes with what this function returns.
    pub fn kuna_set_return_computed_with(&mut self, computed: bool) {
        self.kuna_return_computed_with = computed;
    }

    /// (kuna `voidret`) Does a caller compute with what this function returns?
    pub fn kuna_return_computed_with(&self) -> bool {
        self.kuna_return_computed_with
    }

    /// (kuna `floatbits`) Note that an inference pass typed the return a float
    /// for the bits of a float-register input.
    pub fn kuna_note_float_bits_return(&mut self) {
        self.kuna_float_bits_return = true;
    }

    /// (kuna `floatbits`) Did an inference pass of this decompile type the
    /// return a float for the bits of a float-register input?
    pub fn kuna_float_bits_return(&self) -> bool {
        self.kuna_float_bits_return
    }

    /// (kuna `voidret`) Record that the RETURN read of one piece of that storage
    /// was planted.
    pub fn kuna_note_forced_return_planted(&mut self, addr: Address, size: int4) {
        self.kuna_forced_return_planted.push((addr, size));
    }

    /// (kuna `voidret`) The pieces of that storage whose RETURN read was planted.
    pub fn kuna_forced_return_planted(&self) -> &[(Address, int4)] {
        &self.kuna_forced_return_planted
    }

    /// (kuna `voidret`) Score the forced return storage (see the field).
    pub fn kuna_set_forced_scoring(&mut self, on: bool) {
        self.kuna_forced_scoring = on;
    }

    /// (kuna `spillargtrial sibling`) Leave the caller's frame stores of the
    /// scored value out (see the field).
    pub(crate) fn kuna_set_spill_scoring(&mut self, on: bool) {
        self.kuna_spill_scoring = on;
    }

    /// (kuna `spillargtrial sibling`) Whether those stores are left out.
    pub(crate) fn kuna_spill_scoring(&self) -> bool {
        self.kuna_spill_scoring
    }

    /// (kuna `voidret`) Whether the forced return storage is being scored.
    pub fn kuna_forced_scoring(&self) -> bool {
        self.kuna_forced_scoring
    }

    /// (kuna `varargsharedfloat`) Let the scored value reach `call`'s other
    /// active argument slots (see the field).
    pub fn kuna_set_shared_float_call(&mut self, call: Option<OpId>) {
        self.kuna_shared_float_call = call;
    }

    /// (kuna `varargsharedfloat`) The call set by
    /// [`Self::kuna_set_shared_float_call`].
    pub fn kuna_shared_float_call(&self) -> Option<OpId> {
        self.kuna_shared_float_call
    }

    /// (kuna `callrettype`) The loader's data ranges recorded by the seed.
    pub fn kuna_callret_data(&self) -> &[(u64, u64)] {
        &self.kuna_callret_data
    }

    /// (kuna `callrettype`) Whether any callee stated what it returns.
    pub fn kuna_has_callret_types(&self) -> bool {
        !self.kuna_callret_types.is_empty()
    }

    /// (kuna `callrettype`) Whether any callee stated an integer return.
    pub fn kuna_has_integer_callret_types(&self) -> bool {
        self.kuna_callret_types.values().any(|s| {
            matches!(
                s.ct.get_metatype(),
                crate::dtype::type_metatype::TYPE_INT | crate::dtype::type_metatype::TYPE_UINT
            )
        })
    }

    /// (kuna `callrettype`) Record an extension the returned value was narrowed
    /// back through.
    pub fn kuna_note_callret_returned(&mut self, ext: (bool, int4)) {
        if !self.kuna_callret_returned.contains(&ext) {
            self.kuna_callret_returned.push(ext);
        }
    }

    /// (kuna `callrettype`) The extensions the returned value was narrowed back
    /// through: whether each extends at the sign, and from what width.
    pub fn kuna_callret_returned(&self) -> &[(bool, int4)] {
        &self.kuna_callret_returned
    }

    /// (kuna `callrettype`) What the callee filed under `key` stated it returns.
    pub fn kuna_callret_type(
        &self,
        key: (int4, kuna_base::types::uintb),
    ) -> Option<&crate::kuna_callrettype::StatedReturn> {
        self.kuna_callret_types.get(&key).map(|r| r.as_ref())
    }

    /// (kuna `calleevote`) Record what this function's callers pass for its inputs.
    pub fn kuna_set_calleevote_inputs(
        &mut self,
        stated: Option<std::rc::Rc<crate::kuna_calleevote::CallerTypes>>,
    ) {
        self.kuna_calleevote_inputs = stated;
    }

    /// (kuna `calleevote`) What this function's callers pass for its inputs.
    pub fn kuna_calleevote_inputs(&self) -> Option<&crate::kuna_calleevote::CallerTypes> {
        self.kuna_calleevote_inputs.as_deref()
    }

    /// (kuna `structmerge flow`) Record the unions this function's parameters take.
    pub fn kuna_set_structflow_unions(&mut self, unions: Option<std::rc::Rc<crate::kuna_structflow::Unions>>) {
        self.kuna_structflow_unions = unions;
    }

    /// (kuna `structmerge flow`) The unions this function's parameters take.
    pub fn kuna_structflow_unions(&self) -> Option<&crate::kuna_structflow::Unions> {
        self.kuna_structflow_unions.as_deref()
    }

    /// (kuna `structmerge flow`) Record a layout measured and not typed.
    pub fn kuna_note_structflow_measured(&mut self, m: crate::kuna_structflow::Measured) {
        self.kuna_structflow_measured.push(m);
    }

    /// (kuna `structmerge flow`) The layouts measured and not typed.
    pub fn kuna_structflow_measured(&self) -> &[crate::kuna_structflow::Measured] {
        &self.kuna_structflow_measured
    }

    /// (kuna `narrowargs callers`) Record the parameters every caller passes narrow.
    pub fn kuna_set_callerargs(&mut self, stated: Option<std::rc::Rc<Vec<crate::kuna_callerargs::NarrowParam>>>) {
        self.kuna_callerargs = stated;
    }

    /// (kuna `narrowargs callers`) The parameters every caller passes narrow.
    pub fn kuna_callerargs(&self) -> Option<&std::rc::Rc<Vec<crate::kuna_callerargs::NarrowParam>>> {
        self.kuna_callerargs.as_ref()
    }

    /// (kuna `elfmain`) Give this function's inputs the C runtime's `main`
    /// declaration, as far as its own analysis recovers them.
    pub fn kuna_set_elfmain(&mut self, runtime: Option<std::rc::Rc<crate::kuna_elfmaindecl::Runtime>>) {
        self.kuna_elfmain = runtime;
    }

    /// (kuna `elfmain`) The C runtime's `main` declaration for this function.
    pub fn kuna_elfmain(&self) -> Option<&crate::kuna_elfmaindecl::Runtime> {
        self.kuna_elfmain.as_deref()
    }

    /// (kuna `machomain`) Record what this `main`'s calls take of its arguments.
    pub fn kuna_set_main_handed(&mut self, handed: Option<std::rc::Rc<crate::kuna_mainargs::Handed>>) {
        self.kuna_main_handed = handed;
    }

    /// (kuna `machomain`) What this `main`'s calls take of its arguments.
    pub fn kuna_main_handed(&self) -> Option<&crate::kuna_mainargs::Handed> {
        self.kuna_main_handed.as_deref()
    }

    pub(crate) fn set_go_string_input(&mut self, formal: Option<crate::kuna_gostringinput::GoStringInput>) {
        self.go_string_input = formal.map(Box::new);
    }

    pub(crate) fn go_string_input(&self) -> Option<&crate::kuna_gostringinput::GoStringInput> {
        self.go_string_input.as_deref()
    }

    /// (kuna `swiftcall`) Seed the input hints. See [`crate::kuna_inputhints`].
    pub fn kuna_set_input_hints(&mut self, hints: Option<std::rc::Rc<Vec<crate::kuna_inputhints::InputHint>>>) {
        self.kuna_input_hints = hints;
    }

    /// (kuna `swiftcall`) The input hints of this function.
    pub fn kuna_input_hints(&self) -> Option<&[crate::kuna_inputhints::InputHint]> {
        self.kuna_input_hints.as_deref().map(Vec::as_slice)
    }

    /// (kuna `calleevote fields`) Mark every caller of this function as known.
    pub fn kuna_set_calleevote_closed(&mut self, closed: bool) {
        self.kuna_calleevote_closed = closed;
    }

    /// (kuna `calleevote fields`) Are all of this function's callers known direct calls?
    pub fn kuna_calleevote_closed(&self) -> bool {
        self.kuna_calleevote_closed
    }

    /// (kuna `elemptr`) Set the globals and tables this function must not type.
    pub fn kuna_set_elemptr_blocked(
        &mut self,
        blocked: Option<std::rc::Rc<std::collections::BTreeSet<crate::kuna_elemptr::Obj>>>,
    ) {
        self.kuna_elemptr_blocked = blocked;
    }

    /// (kuna `elemptr`) Set the element signs this function adopts: the ones
    /// the batch decided for it, and the ones evidence has settled so far.
    pub fn kuna_set_elemptr_adopt(
        &mut self,
        adopt: Option<std::rc::Rc<crate::kuna_elemptr::Signs>>,
        settled: Option<std::rc::Rc<crate::kuna_elemptr::Signs>>,
    ) {
        self.kuna_elemptr_adopt = adopt;
        self.kuna_elemptr_settled = settled;
    }

    /// (kuna `elemptr`) The element shape and sign (`true` signed) this
    /// function reads `obj`'s elements at, when the batch decided it.
    pub fn kuna_elemptr_adopted(&self, obj: crate::kuna_elemptr::Obj) -> Option<(String, bool)> {
        [&self.kuna_elemptr_adopt, &self.kuna_elemptr_settled]
            .into_iter()
            .find_map(|m| m.as_ref().and_then(|a| a.get(&obj).cloned()))
    }

    /// (kuna `elemptr`) Is `obj` one this function must not type?
    pub fn kuna_elemptr_blocked(&self, obj: crate::kuna_elemptr::Obj) -> bool {
        self.kuna_elemptr_blocked.as_ref().is_some_and(|b| b.contains(&obj))
    }

    /// (kuna `elemptr`) Set whether this function may type globals and tables.
    pub fn kuna_set_elemptr_objects(&mut self, on: bool) {
        self.kuna_elemptr_no_objects = !on;
    }

    /// (kuna `elemptr`) May this function type globals and tables?
    pub fn kuna_elemptr_objects(&self) -> bool {
        !self.kuna_elemptr_no_objects
    }

    /// (kuna `elemptr`) Record what the callee entered at `entry` stated.
    pub fn kuna_set_elemptr_stated(&mut self, entry: &Address, stated: std::rc::Rc<crate::kuna_elemptr::Stated>) {
        if let Some(sp) = entry.get_space() {
            self.kuna_elemptr_stated.insert((sp.get_index(), entry.get_offset()), stated);
        }
    }

    /// (kuna `elemptr`) What the callee entered at `entry` stated, if anything.
    pub fn kuna_elemptr_stated(&self, entry: &Address) -> Option<&crate::kuna_elemptr::Stated> {
        if self.kuna_elemptr_stated.is_empty() {
            return None;
        }
        let sp = entry.get_space()?;
        self.kuna_elemptr_stated.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna `elemptr`) What this function's last type pass said about `obj`.
    pub fn kuna_elemptr_verdict(&self, obj: crate::kuna_elemptr::Obj) -> Option<crate::kuna_elemptr::GlobalVerdict> {
        self.kuna_elemptr_verdicts.borrow().get(&obj).cloned()
    }

    /// (kuna `elemptr`) Forget what the previous type pass said: the verdicts
    /// and typed tables describe the pass whose types the function keeps.
    pub fn kuna_elemptr_begin_pass(&self) {
        self.kuna_elemptr_verdicts.borrow_mut().clear();
        self.kuna_elemptr_constants.borrow_mut().clear();
        self.kuna_elemptr_typed.borrow_mut().clear();
    }

    /// (kuna `elemptr`) This pass gave `vn` an element pointer.
    pub fn kuna_elemptr_note_typed(&self, vn: crate::context::VarnodeId) {
        self.kuna_elemptr_typed.borrow_mut().insert(vn);
    }

    /// (kuna `elemptr`) Did this pass give `vn` an element pointer?
    pub fn kuna_elemptr_typed(&self, vn: crate::context::VarnodeId) -> bool {
        self.kuna_elemptr_typed.borrow().contains(&vn)
    }

    /// (kuna `elemptr`) Fold one walk's verdict about `obj` in.
    pub fn kuna_elemptr_note(&self, obj: crate::kuna_elemptr::Obj, verdict: crate::kuna_elemptr::GlobalVerdict) {
        let mut m = self.kuna_elemptr_verdicts.borrow_mut();
        let merged = match m.remove(&obj) {
            Some(prev) => prev.merge(verdict),
            None => verdict,
        };
        m.insert(obj, merged);
    }

    /// (kuna `elemptr`) Note a constant address a walk typed as an element pointer.
    pub fn kuna_elemptr_note_constant(&self, addr: u64) {
        self.kuna_elemptr_constants.borrow_mut().insert(addr);
    }

    /// (kuna `elemptr`) Did a walk type the constant address `addr`?
    pub fn kuna_elemptr_typed_constant(&self, addr: u64) -> bool {
        self.kuna_elemptr_constants.borrow().contains(&addr)
    }

    /// (kuna `elemptr`) What an earlier pass of this decompile did with the
    /// parameter or call return `key`: `Some(false)` typed it, `Some(true)` it
    /// is blocked.
    pub fn kuna_elemptr_input(&self, key: crate::kuna_elemptr::InputKey) -> Option<bool> {
        self.kuna_elemptr_inputs.borrow().get(&key).copied()
    }

    /// (kuna `elemptr`) A pass typed the parameter or call return `key`.
    pub fn kuna_elemptr_note_input(&self, key: crate::kuna_elemptr::InputKey) {
        self.kuna_elemptr_inputs.borrow_mut().entry(key).or_insert(false);
    }

    /// (kuna `elemptr`) A later pass found `key`, typed by an earlier one, to be
    /// the index of another base: block it and ask for a restart.
    pub fn kuna_elemptr_dispute_input(&self, key: crate::kuna_elemptr::InputKey) {
        self.kuna_elemptr_inputs.borrow_mut().insert(key, true);
        self.kuna_elemptr_disputed.set(true);
    }

    /// (kuna `elemptr`) Was a candidate disputed since the last call?
    pub fn kuna_elemptr_take_disputed(&self) -> bool {
        self.kuna_elemptr_disputed.replace(false)
    }

    /// (kuna `elemptr`) What this function's walks said about each global.
    pub fn kuna_elemptr_verdicts(
        &self,
    ) -> std::collections::BTreeMap<crate::kuna_elemptr::Obj, crate::kuna_elemptr::GlobalVerdict> {
        self.kuna_elemptr_verdicts.borrow().clone()
    }

    /// (kuna `protoorder types`) The types a callee's own recovery stated for
    /// the function entered at `entry`, if any were stated.
    pub fn kuna_protoorder_types(
        &self,
        entry: &Address,
    ) -> Option<&crate::kuna_protoorder::RecoveredTypes> {
        if self.kuna_protoorder_types.is_empty() {
            return None;
        }
        let sp = entry.get_space()?;
        self.kuna_protoorder_types.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna `passthrough`) [`Self::kuna_protoorder_types`] for the rules that
    /// bind a call's arguments by the callee's list: `None` where the callee's
    /// body was cut short, which proves nothing about them.
    pub fn kuna_binding_statement(&self, entry: &Address) -> Option<&crate::kuna_protoorder::RecoveredTypes> {
        self.kuna_protoorder_types(entry).filter(|s| !s.cut_short)
    }

    /// (kuna `passthrough`) Record the return value the returned callee `key`
    /// states.
    pub fn kuna_set_returned_output(
        &mut self,
        key: (int4, kuna_base::types::uintb),
        output: std::rc::Rc<crate::p4_calls::kuna_passthrough::ReturnedOutput>,
    ) {
        self.kuna_returned_outputs.insert(key, output);
    }

    /// (kuna `passthrough`) The return value the callee entered at `entry`
    /// states: its `protoorder` statement's, or else a returned callee's.
    pub fn kuna_stated_output(&self, entry: &Address) -> Option<&crate::p4_calls::kuna_passthrough::ReturnedOutput> {
        if let Some(stated) = self.kuna_protoorder_types(entry) {
            return stated.output.as_ref();
        }
        if let Some(named) = self.kuna_protoorder_variadic(entry) {
            return named.output.as_ref();
        }
        if self.kuna_returned_outputs.is_empty() {
            return None;
        }
        let sp = entry.get_space()?;
        self.kuna_returned_outputs.get(&(sp.get_index(), entry.get_offset())).map(|r| r.as_ref())
    }

    /// (kuna `passthrough`) Record the register ranges claimed at `ActionFuncLink`.
    pub fn kuna_set_passthrough_claims(
        &mut self,
        claims: Vec<crate::p4_calls::kuna_passthrough::PassThroughClaim>,
    ) {
        self.kuna_passthrough_claims = claims;
    }

    /// (kuna `passthrough`) The register ranges claimed at `ActionFuncLink`.
    pub fn kuna_passthrough_claims(&self) -> &[crate::p4_calls::kuna_passthrough::PassThroughClaim] {
        &self.kuna_passthrough_claims
    }

    /// (kuna `passthrough`) Record the CALL ops set up as variadic calls.
    pub fn kuna_set_passthrough_vararg_calls(&mut self, ops: Vec<crate::context::OpId>) {
        self.kuna_passthrough_vararg_calls = ops;
    }

    /// (kuna `passthrough`) The CALL ops set up as variadic calls.
    pub fn kuna_passthrough_vararg_calls(&self) -> &[crate::context::OpId] {
        &self.kuna_passthrough_vararg_calls
    }

    /// (kuna `passthrough`) Record the CALL ops handed a stack argument.
    pub fn kuna_set_passthrough_stack_arg_calls(&mut self, ops: Vec<crate::context::OpId>) {
        self.kuna_passthrough_stack_arg_calls = ops;
    }

    /// (kuna `passthrough`) The CALL ops handed a stack argument.
    pub fn kuna_passthrough_stack_arg_calls(&self) -> &[crate::context::OpId] {
        &self.kuna_passthrough_stack_arg_calls
    }

    /// (kuna `passthrough`) Record the jump of a PLT stub to its export.
    pub fn kuna_set_passthrough_stub_jump(&mut self, op: Option<crate::context::OpId>) {
        self.kuna_passthrough_stub_jump = op;
    }

    /// (kuna `passthrough`) The jump of a PLT stub to its export.
    pub fn kuna_passthrough_stub_jump(&self) -> Option<crate::context::OpId> {
        self.kuna_passthrough_stub_jump
    }

    /// (kuna `msvcbyval`) Record the calls whose by-value slot was sized.
    pub fn kuna_set_msvc_byval_sites(&mut self, sites: Vec<crate::p4_calls::kuna_msvcbyval::ByvalSite>) {
        self.kuna_msvc_byval_sites = sites;
    }

    /// (kuna `msvcbyval`) The calls whose by-value slot was sized.
    pub fn kuna_msvc_byval_sites(&self) -> &[crate::p4_calls::kuna_msvcbyval::ByvalSite] {
        &self.kuna_msvc_byval_sites
    }

    /// (kuna `calleereadarg`) Record the CALL ops set up as variadic calls.
    pub fn kuna_set_readarg_vararg_calls(&mut self, ops: Vec<crate::context::OpId>) {
        self.kuna_readarg_vararg_calls = ops;
    }

    /// (kuna `calleereadarg`) The CALL ops set up as variadic calls.
    pub fn kuna_readarg_vararg_calls(&self) -> &[crate::context::OpId] {
        &self.kuna_readarg_vararg_calls
    }

    /// (kuna `calleereadarg`) Record the stack-argument slots stored for each call.
    pub(crate) fn kuna_set_stack_arg_stores(&mut self, stores: crate::p4_calls::kuna_stackargstores::StackArgStores) {
        self.kuna_stack_arg_stores = stores;
    }

    /// (kuna `calleereadarg`) The stack-argument slots stored for each call.
    pub(crate) fn kuna_stack_arg_stores(&self) -> &crate::p4_calls::kuna_stackargstores::StackArgStores {
        &self.kuna_stack_arg_stores
    }

    /// (kuna `importtestedarg`) Record that call `op` was offered `vns` in its
    /// trial slots.
    pub fn kuna_note_offered_args(&mut self, op: OpId, vns: impl IntoIterator<Item = VarnodeId>) {
        for v in vns {
            self.kuna_offered_args.entry(v).or_default().push(op);
        }
    }

    /// (kuna `importtestedarg`) Was `vn` offered to a finalized call other than `op`?
    pub fn kuna_offered_elsewhere(&self, vn: VarnodeId, op: OpId) -> bool {
        self.kuna_offered_args.get(&vn).is_some_and(|ops| ops.iter().any(|&o| o != op))
    }

    /// (kuna `calloverlap`) Record that the output guard connected the float
    /// result of call `op` to a callee that already returns a value there.
    pub fn kuna_note_known_float_read(&mut self, op: OpId) {
        if !self.kuna_known_float_reads.contains(&op) {
            self.kuna_known_float_reads.push(op);
        }
    }

    /// (kuna `calloverlap`) Did the output guard connect the float result of
    /// call `op` to a callee that already returns a value there?
    pub fn kuna_known_float_read(&self, op: OpId) -> bool {
        self.kuna_known_float_reads.contains(&op)
    }

    /// (kuna `passthrough`) Record whether this function is itself variadic.
    pub fn kuna_set_passthrough_variadic(&mut self, v: bool) {
        self.kuna_passthrough_variadic = v;
    }

    /// (kuna `calltargettype`) Record what the argument registers of each indirect call may hold.
    pub fn kuna_set_forwardable(&mut self, held: Vec<(Address, Vec<(Address, int4, crate::p4_calls::kuna_forwardedargs::Held)>)>) {
        self.kuna_forwardable.get_or_insert(held);
    }

    /// (kuna `calltargettype`) What the argument registers of the indirect call at `at` may hold.
    pub fn kuna_forwardable(&self, at: &Address) -> Option<&[(Address, int4, crate::p4_calls::kuna_forwardedargs::Held)]> {
        self.kuna_forwardable.iter().flatten().find(|(a, _)| a == at).map(|(_, held)| held.as_slice())
    }

    /// (kuna `calltargettype`) Have the argument registers been recorded?
    pub fn kuna_has_forwardable(&self) -> bool {
        self.kuna_forwardable.is_some()
    }

    /// (kuna `passthrough`) Record what the first heritage saw the body read.
    pub fn kuna_set_entry_reads(&mut self, reads: crate::kuna_entryreads::EntryReads) {
        self.kuna_entry_reads = Some(reads);
    }

    /// (kuna `passthrough`) The incoming registers the body reads, once heritage ran.
    pub fn kuna_entry_reads(&self) -> Option<&crate::kuna_entryreads::EntryReads> {
        self.kuna_entry_reads.as_ref()
    }

    /// (kuna `passthrough`) Is this function itself variadic?
    pub fn kuna_passthrough_variadic(&self) -> bool {
        self.kuna_passthrough_variadic
    }

    /// (kuna `retinputhalf`) Replace the record of return registers moved back
    /// into themselves.
    pub fn kuna_set_moved_back_returns(&mut self, found: Vec<(Address, int4)>) {
        self.kuna_moved_back_returns = found;
    }

    /// (kuna `retinputhalf`) The return registers moved back into themselves.
    pub fn kuna_moved_back_returns(&self) -> &[(Address, int4)] {
        &self.kuna_moved_back_returns
    }

    /// (kuna) Record that this function's return pair was joined first
    /// register low on an ABI that puts the high word first.
    pub fn kuna_set_pairs_first_low(&mut self, v: bool) {
        self.kuna_pairs_first_low = v;
    }

    /// (kuna) Record that this function's flow goes on at an address it pushed.
    pub fn kuna_set_goes_on_at_push(&mut self) {
        self.kuna_goes_on_at_push = true;
    }

    /// (kuna) Does this function's flow go on at an address it pushed?
    pub fn kuna_goes_on_at_push(&self) -> bool {
        self.kuna_goes_on_at_push
    }

    /// (kuna) Was this function's return pair joined first register low on an
    /// ABI that puts the high word first ([`crate::kuna_bejoin::join_order`])?
    pub fn kuna_pairs_first_low(&self) -> bool {
        self.kuna_pairs_first_low
    }

    /// (kuna `retpushedhalf`) The flow build's record of registers this function
    /// only ever pushed, for appending to.
    pub fn kuna_pushed_registers_mut(&mut self) -> &mut crate::kuna_retpushedhalf::PushedRegisters {
        &mut self.kuna_pushed_registers
    }

    /// (kuna `retpushedhalf`) The flow build's record of registers this function
    /// only ever pushed.
    pub fn kuna_pushed_registers(&self) -> &crate::kuna_retpushedhalf::PushedRegisters {
        &self.kuna_pushed_registers
    }

    /// Get the entry point address (C++ `getAddress`).
    pub fn get_address(&self) -> &Address {
        &self.baseaddr
    }
    /// Get the function body size in bytes (C++ `getSize`).
    pub fn get_size(&self) -> int4 {
        self.size
    }
    /// (kuna deobf) Override the declared body size; 0 lifts the flow range.
    pub fn kuna_set_size(&mut self, size: int4) {
        self.size = size;
    }
    /// (kuna deobf) Replace the architecture view of a function whose flow
    /// has not been generated, after the symbol table it snapshots moved.
    pub fn kuna_set_arch(&mut self, glb: ArchHandle) {
        self.glb = glb;
    }
    /// Get the program/architecture owning \b this function (C++ `getArch`).
    pub fn get_arch(&self) -> &ArchHandle {
        &self.glb
    }

    /// Build a fresh empty Funcdata sharing this function's arch / entry /
    /// unique-base (a placeholder for the move-out-build-blocks-move-in dance in
    /// `build_partial_blocks`).
    pub fn new_placeholder_like(src: &Funcdata) -> KunaResult<Funcdata> {
        Funcdata::new(
            "@@placeholder",
            "@@placeholder",
            src.glb.clone(),
            src.baseaddr.clone(),
            src.vbank.get_uniqbase(),
            0,
        )
    }
    /// Get the function's prototype object (C++ `getFuncProto`).
    pub fn get_func_proto(&self) -> &FuncProto {
        &self.funcp
    }
    /// Mutably borrow the function's prototype object (C++ non-const
    /// `getFuncProto`).  Proto-recovery actions (`ActionPrototypeTypes`,
    /// `ActionReturnRecovery`, ...) set the model and derive the output map.
    pub fn get_func_proto_mut(&mut self) -> &mut FuncProto {
        &mut self.funcp
    }

    /// Apply a parsed-and-locked input/output prototype (from the console
    /// `parse line extern <decl>`) to this function's `funcp` (C++
    /// `Architecture::setPrototype` on a queried `Funcdata`).
    ///
    /// Reaches the type factory / address manager / default model through the
    /// `glb` [`ArchHandle`] and runs [`FuncProto::seed_locked_from_pieces`].  A
    /// no-op (returns `Ok`) if the architecture has no default model (no model
    /// to lock to); the function then falls back to the unlocked recovery path.
    ///
    /// If storage assignment for the declared parameters reaches an un-ported
    /// seam (e.g. `assignParameterStorage`'s hidden-return-pointer path for a
    /// struct-returning function — a W4 surface), the partially-mutated `funcp`
    /// is reset to the clean empty prototype and the prototype is left
    /// **unapplied** (returning `Ok`).  The function then decompiles exactly as
    /// it did before this seed wired in (the prior unrecovered behavior), so a
    /// not-yet-supported declaration degrades gracefully rather than aborting the
    /// whole decompile.
    ///
    /// (kuna `cppsig`) A `pieces` with no `outtype` locks the INPUT half only —
    /// see [`FuncProto::seed_locked_from_pieces`], which owns that contract so the
    /// caller-side rebuild honors it identically.
    pub fn apply_locked_prototype(
        &mut self,
        pieces: &crate::fspec::PrototypePieces,
    ) -> KunaResult<()> {
        self.apply_locked_prototype_with_model(pieces, None)
    }

    /// [`Self::apply_locked_prototype`] with an explicit prototype MODEL (the
    /// ghidra-mode path: the host's `<prototype model=…>` names the convention
    /// its committed parameter storage was assigned under, so re-deriving
    /// storage from kuna's default model would disagree with the database and
    /// force Java's `checkFullCommit` to rewrite the user's signature).
    /// `None` keeps the architecture default.
    pub fn apply_locked_prototype_with_model(
        &mut self,
        pieces: &crate::fspec::PrototypePieces,
        model: Option<Rc<crate::fspec::ProtoModel>>,
    ) -> KunaResult<()> {
        let defaultfp = match model.or_else(|| self.glb.default_fp().cloned()) {
            Some(m) => m,
            None => return Ok(()),
        };
        let void_type =
            Rc::new(crate::dtype::Datatype::new(0, crate::dtype::type_metatype::TYPE_VOID));
        // The type factory + manager live on the architecture, shared into `glb`.
        // Clone the `Rc<ArchContext>` (cheap refcount bump) so the factory/manager
        // borrows come from the clone, leaving `self.funcp` freely mutable.
        let glb = self.glb.clone();
        let types = glb.types().ok_or_else(|| {
            kuna_base::error::KunaError::lowlevel("apply_locked_prototype: no type factory on glb")
        })?;
        let manager = glb.manage();
        if let Err(e) =
            self.funcp.seed_locked_from_pieces(pieces, defaultfp, void_type, types, manager)
        {
            // Storage assignment reached an un-ported seam (W4); discard the
            // half-applied prototype and decompile as the unrecovered function.
            self.funcp = FuncProto::new();
            let _ = e;
        }
        Ok(())
    }

    /// Re-apply a console `map param <i> <addr> <typedecl>` storage lock to the
    /// (rebuilt) prototype.
    ///
    /// The C++ console (`IfcMapParam::execute`, ifacedecomp.cc:613) writes the
    /// locked input straight onto the queried Funcdata's live `FuncProto` via
    /// `setParam` (`store->setInput`).  In kuna the `decompile` command rebuilds
    /// the Funcdata from scratch, discarding that console-set store, so the lock
    /// must be re-seeded here on the fresh prototype — the same re-seed model as
    /// [`Self::apply_locked_prototype`] / [`Self::seed_mapped_symbols`].  Each
    /// `(i, name, piece)` carries the parsed `ParameterPieces` (typelock|namelock
    /// already set by the directive), so the rebuilt proto becomes input-locked
    /// and `ActionPrototypeTypes` forces the typed input Varnode.
    pub fn apply_mapped_params(
        &mut self,
        params: &[(int4, String, crate::fspec::ParameterPieces)],
    ) {
        if params.is_empty() {
            return;
        }
        let void_type =
            Rc::new(crate::dtype::Datatype::new(0, crate::dtype::type_metatype::TYPE_VOID));
        // C++ `getFuncProto().setParam` relies on the store the Funcdata's
        // `setScope` attached at construction; the rebuilt proto may have no store
        // yet, so attach the internal store first (as `IfcMapParam` does).
        self.funcp.attach_internal_store(void_type);
        for (i, name, piece) in params {
            self.funcp.set_param(*i, name, piece);
        }
    }

    /// The active return-value recovery state, or `None` if output recovery is
    /// not in progress (C++ `Funcdata::getActiveOutput`).
    ///
    /// `ActionPrototypeTypes::apply` calls [`Self::init_active_output`] (the C++
    /// `initActiveOutput`) before heritage when the output is not locked, so
    /// `Heritage::guardReturns` and `ActionReturnRecovery` see a live
    /// [`ParamActive`].  `ActionDeadCode::gatherConsumedReturn` also reads it to
    /// decide whether the return is fully consumed.
    pub fn get_active_output(&self) -> Option<&ParamActive> {
        self.activeoutput.as_ref()
    }

    /// Mutably borrow the active return-value recovery state (C++ non-const
    /// `getActiveOutput`).
    pub fn get_active_output_mut(&mut self) -> Option<&mut ParamActive> {
        self.activeoutput.as_mut()
    }

    /// Initialize \e return prototype recovery analysis (C++
    /// `Funcdata::initActiveOutput`, `funcdata_varnode.cc:603`).
    ///
    /// Allocates a fresh [`ParamActive`] for the output trials and sets its
    /// max-pass from the prototype model's maximum output heritage delay
    /// (capped at 3, the C++ `if (maxdelay>0) maxdelay = 3`).
    pub fn init_active_output(&mut self) {
        let mut active = ParamActive::new(false);
        // C++ `funcp.getMaxOutputDelay()` reads the model; the C++ FuncProto
        // always has a model by this point (the ctor's setScope/setInternal).
        // Guard the unrecovered (model-less) case so this never panics.
        let mut maxdelay =
            if self.funcp.has_model() { self.funcp.get_max_output_delay() } else { 0 };
        if maxdelay > 0 {
            maxdelay = 3;
        }
        active.set_max_pass(maxdelay);
        self.activeoutput = Some(active);
    }

    /// Stop tracking \e return prototype recovery (C++
    /// `Funcdata::clearActiveOutput`, `funcdata.hh:429`).
    pub fn clear_active_output(&mut self) {
        self.activeoutput = None;
    }

    /// Move the active-output [`ParamActive`] out of `self` (leaving `None`), so
    /// `ActionReturnRecovery` can drive `ancestor_op_use` (which needs `&mut
    /// self`) while owning the trial container.  Pair with
    /// [`Self::restore_active_output`].  The C++ holds `activeoutput` as a member
    /// pointer and mutates it and the IR concurrently; the Rust borrow checker
    /// requires the temporary move-out.
    pub fn take_active_output(&mut self) -> Option<ParamActive> {
        self.activeoutput.take()
    }

    /// Restore an active-output container previously taken with
    /// [`Self::take_active_output`].
    pub fn restore_active_output(&mut self, active: ParamActive) {
        self.activeoutput = Some(active);
    }

    /// (kuna `signedness`) Did the returned values make the result signed?
    pub fn kuna_signed_result(&self) -> bool {
        self.kuna_signed_result
    }

    /// (kuna `signedness`) Record what [`Self::kuna_signed_result`] answers.
    pub fn kuna_set_signed_result(&mut self, signed: bool) {
        self.kuna_signed_result = signed;
    }

    /// Number of sub-function call specifications (C++ `Funcdata::numCalls`,
    /// `funcdata.hh:281`).  The `qlst` is populated by `FlowInfo::setupCallSpecs`
    /// during flow analysis.
    pub fn num_calls(&self) -> int4 {
        self.qlst.len() as int4
    }

    /// Get the i-th call specification (C++ `Funcdata::getCallSpecs(int4)`,
    /// `funcdata.hh:282`).
    pub fn get_call_specs(&self, i: int4) -> &FuncCallSpecs {
        &self.qlst[i as usize]
    }

    /// Every call specification, in `qlst` order.
    pub(crate) fn call_specs(&self) -> &[FuncCallSpecs] {
        &self.qlst
    }

    /// Get the i-th call specification mutably (the recovery actions need to
    /// mutate the `ParamActive` trials in place).
    pub fn get_call_specs_mut(&mut self, i: int4) -> &mut FuncCallSpecs {
        &mut self.qlst[i as usize]
    }

    /// Get the call specification associated with a CALL op (C++
    /// `Funcdata::getCallSpecs(const PcodeOp *)`, `funcdata.cc:481`).
    ///
    /// In C++ this first checks whether `op->getIn(0)` is an \e fspec annotation
    /// (recovering the `FuncCallSpecs *` from the offset directly); since the
    /// offset is the `qlst` index here, both arms reduce to the same vector entry,
    /// so the index lookup is the faithful equivalent.  Returns the matching
    /// `qlst` index, or `None`.
    pub fn get_call_specs_index(&self, op: OpId) -> Option<int4> {
        self.qlst.iter().position(|fc| fc.get_op() == op).map(|i| i as int4)
    }

    /// Append a newly-built call specification to the `qlst` (C++
    /// `qlst.push_back(res)` in `FlowInfo::setupCallSpecs`).  Returns its index
    /// (the \e fspec handle).
    pub fn push_call_specs(&mut self, fc: FuncCallSpecs) -> int4 {
        self.affecting_ops_changed();
        self.qlst.push(fc);
        (self.qlst.len() - 1) as int4
    }

    /// Remove all call specifications (C++ `Funcdata::clearCallSpecs`,
    /// `funcdata.cc:462`).
    pub fn clear_call_specs(&mut self) {
        self.affecting_ops_changed();
        self.qlst.clear();
    }

    /// Move the `qlst` out of `self` (leaving it empty), so the recovery actions
    /// can iterate the call specs while still borrowing `&mut Funcdata` for the
    /// per-call IR rewrites.  Mirror of [`Self::take_active_output`] — the C++
    /// holds a `FuncCallSpecs *` and mutates `data` through it; the borrow checker
    /// forces the take/restore dance here.
    pub fn take_call_specs(&mut self) -> Vec<FuncCallSpecs> {
        self.affecting_ops_changed();
        std::mem::take(&mut self.qlst)
    }

    /// Restore the `qlst` taken by [`Self::take_call_specs`].
    pub fn restore_call_specs(&mut self, qlst: Vec<FuncCallSpecs>) {
        self.affecting_ops_changed();
        self.qlst = qlst;
    }

    /// Splice a single call spec out of `qlst` (CORRECTION-7 finalize tail).
    ///
    /// The input-trial *check* path keeps every spec on `qlst` so the cross-call
    /// `getCallSpecs` lookup resolves; the *finalize* tail
    /// (`final_input_check`/`build_input_from_trials`) instead needs a single
    /// `&mut FuncCallSpecs` held alongside `&mut Funcdata`.  Removing the entry
    /// shifts the higher indices down by one — paired with
    /// [`Self::restore_call_specs_at`] (`insert(idx, ..)`) the index ordering is
    /// re-established before the next outer-loop iteration, and the spec just
    /// finalized is never looked up cross-call (its trials are resolved).
    pub fn replace_call_specs(&mut self, index: int4) -> FuncCallSpecs {
        self.affecting_ops_changed();
        self.qlst.remove(index as usize)
    }

    /// Re-insert a call spec spliced out by [`Self::replace_call_specs`] at the
    /// same position, restoring index stability for the remaining iterations.
    pub fn restore_call_specs_at(&mut self, index: int4, fc: FuncCallSpecs) {
        self.affecting_ops_changed();
        self.qlst.insert(index as usize, fc);
    }

    /// Remove the `qlst` entry at `index` (C++ `FlowInfo::deleteCallSpec`,
    /// `flow.cc:1308`): the call spec whose CALL op has just been in-lined /
    /// injected away is dropped.  Because the \e fspec handle is the call op's own
    /// identity (not the vector position; see [`Self::get_call_specs_index`]),
    /// erasing the entry does not invalidate the remaining annotation Varnodes.
    pub fn delete_call_spec(&mut self, index: int4) {
        self.affecting_ops_changed();
        self.qlst.remove(index as usize);
    }

    /// (kuna `tailmerge`) Remove `op`'s call spec without recording a dropped
    /// call: the merged call still runs, through another site.
    pub(crate) fn kuna_forget_call_specs(&mut self, op: OpId) {
        if let Some(idx) = self.qlst.iter().position(|fc| fc.get_op() == op) {
            self.affecting_ops_changed();
            self.qlst.remove(idx);
        }
    }

    /// (kuna `tailmerge`) Drop the recovered-tail-call warning planted at `ad`,
    /// whether still buffered or already published by the drive.
    pub(crate) fn kuna_drop_tail_call_warning(&mut self, ad: &Address) {
        self.pending_comments.retain(|(tp, a, txt)| !is_tail_call_warning(*tp, a, txt, ad));
        self.kuna_tailmerge_dropped.push(ad.clone());
    }

    /// Remove the call spec associated with the given CALL op (C++
    /// `Funcdata::deleteCallSpecs`, `funcdata.cc:521`): scan `qlst` for the entry
    /// whose op matches and erase it.  Used by `blockRemoveInternal` when an
    /// unreachable block containing a CALL is deleted.  Because the \e fspec handle
    /// is the call op's own identity (not the vector position; see
    /// [`Self::get_call_specs_index`]), erasing the entry does not invalidate the
    /// remaining annotation Varnodes.  A no-op if the op has no registered spec.
    pub fn delete_call_specs(&mut self, op: OpId) {
        if let Some(idx) = self.qlst.iter().position(|fc| fc.get_op() == op) {
            self.flags |= funcdata_flags::kuna_dropped_call;
            self.affecting_ops_changed();
            self.qlst.remove(idx);
        }
    }

    /// Put the calls in dominance order so earlier calls get evaluated first
    /// (C++ `Funcdata::sortCallSpecs`, `funcdata.cc:514`; comparator
    /// `compareCallspecs`, `funcdata.cc:501`: by parent-block index, then by the
    /// call op's `SeqNum` order).  Order affects parameter analysis.
    ///
    /// Because the \e fspec handle is the call op's own identity (not the vector
    /// position), reordering `qlst` does not invalidate the annotation Varnodes
    /// (see [`Self::get_call_specs_index`]).
    pub fn sort_call_specs(&mut self) {
        // Pre-compute (block index, seqnum order) for each call op so the sort key
        // does not re-borrow the op bank inside the comparator.
        let mut keyed: Vec<(int4, u32, FuncCallSpecs)> = self
            .qlst
            .drain(..)
            .map(|fc| {
                let op = fc.get_op();
                let o = self.obank.get(op);
                let ind = o
                    .and_then(|o| o.get_parent())
                    .map(|b| self.bblocks.block(b).get_index())
                    .unwrap_or(0);
                let order = self
                    .obank
                    .get(op)
                    .map(|o| o.get_seq_num().get_order())
                    .unwrap_or(0);
                (ind, order, fc)
            })
            .collect();
        keyed.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        self.qlst = keyed.into_iter().map(|(_, _, fc)| fc).collect();
    }

    /// Find the jump table associated with a BRANCHIND op, or `None` (C++
    /// `Funcdata::findJumpTable`, `funcdata_block.cc:462`).
    pub fn find_jump_table(&self, op: OpId) -> Option<&crate::jumptable::JumpTable> {
        self.find_jump_table_index(op).map(|idx| &self.jumpvec[idx])
    }

    /// Does the instruction of `op` hold another BRANCHIND or CALLIND? What is
    /// kept under its address alone then names no single transfer. An unresolved
    /// BRANCHIND becomes a CALLIND. A destroyed operation stays in the bank as a
    /// dead one, but every operation is dead while flow is followed, so only
    /// those in the state of `op` count.
    pub fn shares_transfer_address(&self, op: OpId) -> bool {
        self.obank().get(op).is_some_and(|o| {
            self.obank().iter_at(o.get_addr()).any(|(_, other)| {
                other != op
                    && self.obank().get(other).is_some_and(|other| {
                        matches!(other.code(), OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALLIND)
                            && other.is_dead() == o.is_dead()
                    })
            })
        })
    }

    /// Index of the jump table associated with a BRANCHIND op (companion to
    /// [`find_jump_table`](Self::find_jump_table) for the `collectEdges` consult,
    /// which needs the index to read the out-edge address table).
    ///
    /// (kuna) The table linked to `op` itself comes first. Upstream takes the
    /// first one at its address, which is only right for the single BRANCHIND
    /// of an instruction.
    pub fn find_jump_table_index(&self, op: OpId) -> Option<usize> {
        let addr = self.obank().get(op)?.get_addr();
        let mut at_address = None;
        for (idx, jt) in self.jumpvec.iter().enumerate() {
            if jt.get_op_address() == addr {
                if jt.get_indirect_op() == Some(op) {
                    return Some(idx);
                }
                at_address.get_or_insert(idx);
            }
        }
        at_address.filter(|_| !self.shares_transfer_address(op))
    }

    /// Perform an entire heritage pass linking Varnode reads to writes (C++
    /// `Funcdata::opHeritage`, `funcdata.hh:471` — `heritage.heritage()`).
    ///
    /// Drives the owned [`Heritage`](crate::heritage::Heritage) engine against
    /// the live IR, mutating it into SSA form (free reads linked to their
    /// reaching writes/inputs, MULTIEQUAL phi-nodes placed at the dominance
    /// frontier of each write).  The engine is temporarily moved out of `self`
    /// so it can take `&mut self` (the C++ `heritage` member holds a `fd`
    /// back-pointer; Rust expresses the same self-mutation with a move-out /
    /// move-back).  `build_info_list` is idempotent and ensures the per-space
    /// info list exists — the merged-tree substitute for the
    /// `startProcessing` → `heritage.buildInfoList()` call (a W4 seam there).
    pub fn op_heritage(&mut self) -> KunaResult<()> {
        self.op_heritage_with_deadline(None)
    }

    /// [`op_heritage`](Self::op_heritage) with the (kuna) `decompile-all`
    /// per-function watchdog deadline threaded through to
    /// [`Heritage::heritage`](crate::heritage::Heritage::heritage)'s
    /// per-address-space loop (`ActionHeritage` passes its
    /// [`ActionContext::deadline`](crate::action::ActionContext); every other
    /// caller passes `None` and is byte-identical to before).
    pub fn op_heritage_with_deadline(&mut self, deadline: Option<std::time::Instant>) -> KunaResult<()> {
        let mut heritage = std::mem::take(&mut self.heritage);
        heritage.build_info_list(self);
        // C++ `Funcdata::startProcessing` runs `localoverride.applyDeadCodeDelay`
        // right after `buildInfoList` (funcdata.cc:167): re-apply any persisted
        // per-space deadcode delays (installed by `Heritage::bumpDeadcodeDelay`
        // on the restart) to the freshly-built per-space `HeritageInfo`.  Without
        // this, a deadcode-delay bump installed on the Override before a restart
        // re-flow would be lost when `build_info_list` re-seeds the info to the
        // space defaults, so the stack-alias store would still be dead-eliminated
        // one pass before the aliasing LOAD resolves.  The C++ does this in
        // `startProcessing` (which re-runs each restart); the merged tree drives
        // heritage lazily here, so the apply lands at the same point in the order.
        for (space_index, delay) in self.localoverride.deadcode_delays() {
            if let Some(spc) = self.glb.manage().get_space(space_index) {
                let spc = std::rc::Rc::clone(spc);
                // C++ `setDeadCodeDelay` throws if `delay < info.delay`; the
                // bump only ever installs `deadcodeDelay+1 >= delay`, so this is
                // well-formed.  Swallow the error defensively (a malformed
                // console-supplied `override deadcodedelay` degrades to no-op).
                let _ = heritage.set_dead_code_delay(&spc, delay);
            }
        }
        let result = heritage.heritage(self, deadline);
        self.heritage = heritage;
        result
    }

    /// (kuna `indexaliasguard global`) Is the global storage of `vn` covered by
    /// heritage's global STORE guard?  See
    /// [`Heritage::global_store_guarded`](crate::heritage::Heritage::global_store_guarded).
    pub fn global_store_guarded(&self, vn: &crate::varnode::Varnode) -> bool {
        let lo = vn.get_offset();
        self.heritage.global_store_guarded(vn.get_space().get_index(), lo, lo.wrapping_add(vn.get_size() as u64))
    }

    /// Get the heritage pass when the given address was last heritaged, or -1
    /// (C++ `Funcdata::isHeritaged` reads `heritage.heritagePass`).
    pub fn heritage_pass(&self, addr: &Address) -> int4 {
        self.heritage.heritage_pass(addr)
    }

    /// Number of heritage passes that have been performed for the given space
    /// (C++ `Funcdata::numHeritagePasses`, `funcdata.hh:245` —
    /// `heritage.numHeritagePasses(spc)`).
    ///
    /// The C++ throws `LowlevelError` if the space has never been heritaged; the
    /// owned [`Heritage`](crate::heritage::Heritage) engine surfaces the same as
    /// an `Err`, which the caller forwards as the C++ would.
    pub fn num_heritage_passes(
        &self,
        spc: &std::rc::Rc<kuna_base::space::AddrSpace>,
    ) -> kuna_base::error::KunaResult<int4> {
        self.heritage.num_heritage_passes(spc)
    }

    /// Overall count of heritage passes (C++ `Funcdata::getHeritagePass`,
    /// `funcdata.hh:239` — `heritage.getPass()`).
    pub fn get_heritage_pass(&self) -> int4 {
        self.heritage.get_pass()
    }

    /// (kuna `calleeprotostack`) Whether heritage saw the stack base captured
    /// a second time by the same register.
    pub(crate) fn rebound_frame_base_seen(&self) -> bool {
        self.heritage.rebound_frame_base_seen()
    }

    /// Get the list of guarded LOADs (C++ `Funcdata::getLoadGuards`,
    /// `funcdata.hh:276` — `heritage.getLoadGuards()`).
    pub fn get_load_guards(&self) -> &[crate::heritage::LoadGuard] {
        self.heritage.get_load_guards()
    }

    /// Get the list of guarded STOREs (C++ `Funcdata::getStoreGuards`,
    /// `funcdata.hh:277` — `heritage.getStoreGuards()`).
    pub fn get_store_guards(&self) -> &[crate::heritage::LoadGuard] {
        self.heritage.get_store_guards()
    }

    /// Get the LoadGuard associated with a STORE op, if any (C++
    /// `Funcdata::getStoreGuard`, `funcdata.hh:278` — `heritage.getStoreGuard(op)`).
    pub fn get_store_guard(&self, op: crate::context::OpId) -> Option<&crate::heritage::LoadGuard> {
        self.heritage.get_store_guard(op)
    }

    /// Force the heritage engine to regenerate its block structures on the next
    /// pass (C++ `Funcdata::structureReset` -> `heritage.forceRestructure()`).
    ///
    /// Called from `structure_reset` after the CFG changed, so the cached
    /// augmented dominator tree (holding stale block handles) is not reused — see
    /// [`Heritage::force_restructure`](crate::heritage::Heritage::force_restructure).
    pub fn heritage_force_restructure(&mut self) {
        self.heritage.force_restructure();
    }

    /// Is it safe to remove dead code in a space? (C++
    /// `Funcdata::deadRemovalAllowed`, `funcdata.hh:262` —
    /// `heritage.deadRemovalAllowed(spc)`).
    pub fn dead_removal_allowed(&self, spc: &std::rc::Rc<kuna_base::space::AddrSpace>) -> bool {
        self.heritage.dead_removal_allowed(spc)
    }

    /// (kuna) The first heritage pass at which dead code may be removed in
    /// every heritaged space.
    pub fn deadcode_settled_pass(&self) -> int4 {
        self.heritage.deadcode_settled_pass()
    }

    /// Record that dead code has been seen in a space (C++
    /// `Funcdata::seenDeadcode`, `funcdata.hh:250` — `heritage.seenDeadCode(spc)`).
    pub fn seen_deadcode(&mut self, spc: &std::rc::Rc<kuna_base::space::AddrSpace>) {
        self.heritage.seen_dead_code(spc);
    }

    /// Is dead-code removal safe for a space, and if so mark that it happened
    /// (C++ `Funcdata::deadRemovalAllowedSeen`, `funcdata.hh:268` —
    /// `heritage.deadRemovalAllowedSeen(spc)`).
    pub fn dead_removal_allowed_seen(
        &mut self,
        spc: &std::rc::Rc<kuna_base::space::AddrSpace>,
    ) -> bool {
        self.heritage.dead_removal_allowed_seen(spc)
    }

    /// Delete any dead PcodeOps (C++ `Funcdata::clearDeadOps`, `funcdata.hh:437`
    /// — `obank.destroyDead()`).
    pub fn clear_dead_ops(&mut self) {
        self.obank_mut().destroy_dead();
    }

    /// Ensure the per-space heritage info list exists (C++
    /// `Heritage::buildInfoList`, called by `startProcessing` before the action
    /// pipeline runs).  Idempotent.
    ///
    /// `deadRemovalAllowed`/`seenDeadcode` index this list by space, so any
    /// action that reads them (e.g. `ActionDeadCode`) needs it populated; the
    /// C++ invariant is `startProcessing` builds it before any action runs, but
    /// the merged tree's `ActionStart` is a seam, so the actions ensure it.
    pub fn ensure_heritage_info_list(&mut self) {
        let mut heritage = std::mem::take(&mut self.heritage);
        heritage.build_info_list(self);
        self.heritage = heritage;
    }

    /// Get the local function scope (C++ `getScopeLocal`).
    pub fn get_scope_local(&self) -> Option<&crate::varmap::ScopeLocal> {
        self.localmap.as_ref()
    }

    /// (kuna `framelayout`) Fold this pass's recovered stack-frame layout into the
    /// running union.  Called at the tail of every `restructure_varnode`.
    ///
    /// A slot already recorded is kept: the FIRST pass to see it had the most
    /// dataflow still standing, so its type hint is the better-informed one.
    pub fn record_frame_slots(&self, slots: impl IntoIterator<Item = (i64, FrameSlot)>) {
        let mut map = self.frame_slots.borrow_mut();
        for (off, slot) in slots {
            map.entry(off).or_insert(slot);
        }
    }

    /// Split disjoint, uncommitted frame fillers at observed write bounds.
    /// Preserve their full extent and never feed metadata types back into the IR.
    pub(crate) fn record_frame_writes(&self, writes: impl IntoIterator<Item = (i64, int4)>) {
        let mut writes = writes.into_iter().filter(|(_, size)| *size > 0).peekable();
        if writes.peek().is_none() {
            return;
        }
        let mut map = self.frame_slots.borrow_mut();
        let mut entries = map.iter().peekable();
        let mut prior_end = i64::MIN;
        let mut disjoint = Vec::new();
        while let Some((&off, slot)) = entries.next() {
            let Some(end) = off.checked_add(i64::from(slot.size)) else { return };
            let overlap = off < prior_end || entries.peek().is_some_and(|(next, _)| **next < end);
            prior_end = prior_end.max(end);
            if !overlap && crate::kuna_slotreport::uncommitted(&slot.dtype) {
                disjoint.push(off);
            }
        }
        for (off, size) in writes {
            if disjoint.binary_search(&off).is_err() {
                continue;
            }
            let previous = map.get(&off).unwrap();
            if previous.size <= size {
                continue;
            }
            let Some(end) = off.checked_add(i64::from(previous.size)) else { continue };
            let Some(split) = off.checked_add(i64::from(size)) else { continue };
            let name = std::mem::take(&mut map.get_mut(&off).unwrap().name);
            map.insert(off, FrameSlot {
                name,
                dtype: std::rc::Rc::new(crate::dtype::Datatype::new(
                    size, crate::dtype::type_metatype::TYPE_UNKNOWN)),
                size,
            });
            let gap = (end - split) as int4;
            map.insert(split, FrameSlot {
                name: if split < 0 {
                    format!("local_{:x}", split.unsigned_abs())
                } else {
                    format!("stack_{split:x}")
                },
                dtype: std::rc::Rc::new(crate::dtype::Datatype::new(
                    gap, crate::dtype::type_metatype::TYPE_UNKNOWN)),
                size: gap,
            });
        }
    }


    /// (kuna `framelayout`) The union of every stack-frame slot any pass recovered.
    pub fn frame_slots(&self) -> Vec<(i64, FrameSlot)> {
        self.frame_slots.borrow().iter().map(|(k, v)| (*k, v.clone())).collect()
    }

    /// (kuna `stackstruct`) The frame records earlier passes laid out.
    pub fn stack_records(&self) -> Vec<crate::p6_variables::kuna_stackstruct::StackRecord> {
        self.stack_records.borrow().clone()
    }

    /// (kuna `stackstruct`) Remember a frame record, replacing one at the same start.
    pub fn record_stack_record(&self, r: crate::p6_variables::kuna_stackstruct::StackRecord) {
        let mut all = self.stack_records.borrow_mut();
        all.retain(|o| o.start != r.start);
        all.push(r);
    }

    /// (kuna `libctypes`) The frame slots earlier passes gave back a libc record.
    pub(crate) fn libc_released(&self) -> Vec<(i64, String)> {
        self.libc_released.borrow().clone()
    }

    /// (kuna `libctypes`) Remember the frame slots this pass gave back a record.
    pub(crate) fn note_libc_released(&self, released: Vec<(i64, String)>) {
        *self.libc_released.borrow_mut() = released;
    }

    /// (kuna `castobject`) Remember the stack objects one pass re-declared.
    pub fn record_cast_objects(&self, objects: Vec<(kuna_base::types::uintb, int4, std::rc::Rc<crate::dtype::Datatype>)>) {
        let mut all = self.cast_objects.borrow_mut();
        for o in objects {
            if !all.iter().any(|(off, size, _)| (*off, *size) == (o.0, o.1)) {
                all.push(o);
            }
        }
    }

    /// (kuna `stackstoreguard`) Has a pass laid out a guarded store's reach?
    pub fn store_reach_committed(&self) -> bool {
        self.store_reach_committed.get()
    }

    /// (kuna `stackstoreguard`) Record that this pass lays out a guarded store's reach.
    pub fn commit_store_reach(&self) {
        self.store_reach_committed.set(true);
    }

    /// (kuna `stackstoreguard`) Is the guard on for this function?
    pub fn stack_store_guard(&self) -> bool {
        self.stack_store_guard.get() != crate::p6_variables::kuna_storereach::StoreGuard::Off
    }

    /// (kuna `stackstoreguard`) Is the guard on for every slot of the frame, also for
    /// one that only a callee or a guarded store writes?
    pub(crate) fn guards_every_slot(&self) -> bool {
        self.stack_store_guard() && !self.stack_store_guard_written.get()
    }

    /// (kuna `stackstoreguard`) Record a guarded slot that the function also writes by name.
    pub(crate) fn note_named_slot(&self, offset: u64) {
        self.named_slots.borrow_mut().insert(offset);
    }

    /// (kuna `stackstoreguard`) Does the function write the guarded slot at `offset` by name?
    pub(crate) fn is_named_slot(&self, offset: u64) -> bool {
        self.named_slots.borrow().contains(&offset)
    }

    /// (kuna `stackstoreguard`) Record that a guard on the slots written by name is spoiled too.
    pub(crate) fn spoil_named_slots(&self) {
        self.named_slots_spoiled.set(true);
    }

    /// (kuna `stackstoreguard`) Would a guard on the slots written by name alone be spoiled?
    pub(crate) fn named_slots_spoiled(&self) -> bool {
        self.named_slots_spoiled.get()
    }

    /// (kuna `stackstoreguard`) Guard only the slots that the function also writes by name.
    pub(crate) fn guard_written_slots(&self) {
        self.stack_store_guard_written.set(true);
    }

    /// (kuna `stackstoreguard`) Does the layout make a guarded store's reach bytes
    /// even where a float lies in it?
    pub(crate) fn floats_in_reaches_are_bytes(&self) -> bool {
        self.stack_store_guard.get() == crate::p6_variables::kuna_storereach::StoreGuard::Bytes
    }

    /// (kuna `stackstoreguard`) Choose how the guard treats this function before
    /// its analysis starts.
    pub(crate) fn set_stack_store_guard(&self, guard: crate::p6_variables::kuna_storereach::StoreGuard) {
        self.stack_store_guard.set(guard);
    }

    pub(crate) fn note_stack_byte_copy_op(&mut self, op: OpId) {
        self.stack_byte_copy_ops.insert(op);
    }

    pub(crate) fn is_stack_byte_copy_op(&self, op: OpId) -> bool {
        self.stack_byte_copy_ops.contains(&op)
    }

    /// (kuna `stackstoreguard`) Record what this pass says the final layout
    /// must satisfy.
    pub(crate) fn note_store_reach_checks(
        &self,
        checks: crate::p6_variables::kuna_storereach::ReachChecks,
    ) {
        *self.store_reach_checks.borrow_mut() = checks;
    }

    /// (kuna `stackstoreguard`) What the latest pass recorded.
    pub(crate) fn store_reach_checks(&self) -> crate::p6_variables::kuna_storereach::ReachChecks {
        self.store_reach_checks.borrow().clone()
    }

    /// (kuna `stackstoreguard`) Record a STORE heritage guarded a written
    /// stack range against, and the INDIRECT it placed.
    pub(crate) fn note_indexed_guard_store(&self, store: OpId, indirect: OpId) {
        self.indexed_guard_stores.borrow_mut().insert(store);
        self.indexed_guard_indirects.borrow_mut().insert(indirect);
    }

    /// (kuna `stackstoreguard`) The INDIRECTs heritage placed for those STOREs.
    pub(crate) fn indexed_guard_indirects(&self) -> std::collections::BTreeSet<OpId> {
        self.indexed_guard_indirects.borrow().clone()
    }

    /// (kuna `stackstoreguard`) Add the stack ranges a layout pass found only
    /// the guard keeps, and return every one found since the analysis began.
    pub(crate) fn note_guard_only(
        &self,
        ranges: Vec<(kuna_base::types::intb, kuna_base::types::intb)>,
    ) -> Vec<(kuna_base::types::intb, kuna_base::types::intb)> {
        let mut seen = self.guard_only_seen.borrow_mut();
        seen.extend(ranges);
        seen.sort_unstable();
        seen.dedup();
        seen.clone()
    }

    /// (kuna `stackstoreguard`) Add the stack ranges a layout pass saw the code
    /// use by name; returns every one noted since the analysis began.
    pub(crate) fn note_touched(
        &self,
        ranges: Vec<(kuna_base::types::intb, kuna_base::types::intb)>,
    ) -> Vec<(kuna_base::types::intb, kuna_base::types::intb)> {
        let mut seen = self.touched_seen.borrow_mut();
        seen.extend(ranges);
        seen.sort_unstable();
        seen.dedup();
        seen.clone()
    }

    /// (kuna `stackstoreguard`) The STOREs heritage guarded written stack
    /// ranges against.
    pub(crate) fn indexed_guard_stores(&self) -> std::collections::BTreeSet<OpId> {
        self.indexed_guard_stores.borrow().clone()
    }

    /// (kuna `condstmts`) Block starts to structure as complex.
    pub fn condstmts_seed(&self) -> &std::collections::BTreeSet<Address> {
        &self.kuna_condstmts_seed
    }

    /// (kuna `condstmts`) Install the block starts to structure as complex.
    pub fn set_condstmts_seed(&mut self, seed: std::collections::BTreeSet<Address>) {
        self.kuna_condstmts_seed = seed;
    }

    /// (kuna `condstmts`) Block starts the final structure folded over the cap.
    pub fn condstmts_hits(&self) -> &std::collections::BTreeSet<Address> {
        &self.kuna_condstmts_hits
    }

    /// (kuna `earlyrestart`) Did heritage bump a dead-code delay this pass?
    pub fn kuna_restart_now(&self) -> bool {
        self.kuna_restart_now
    }

    /// (kuna `earlyrestart`) Record that heritage bumped a dead-code delay.
    pub fn kuna_set_restart_now(&mut self) {
        self.kuna_restart_now = true;
    }

    /// (kuna `loweredswitch auto`) Did this pass drop a call it lifted?
    pub(crate) fn kuna_dropped_call(&self) -> bool {
        (self.flags & funcdata_flags::kuna_dropped_call) != 0
    }

    /// (kuna `loweredswitch auto`) Arm the install probe for the restart just
    /// requested; any later request disarms it.
    pub(crate) fn kuna_arm_install_probe(&mut self) {
        self.flags |= funcdata_flags::kuna_install_probe;
    }

    /// (kuna `loweredswitch auto`) Was the install probe armed and not
    /// disarmed since? Disarms it.
    pub(crate) fn kuna_take_install_probe(&mut self) -> bool {
        let armed = (self.flags & funcdata_flags::kuna_install_probe) != 0;
        self.flags &= !funcdata_flags::kuna_install_probe;
        armed
    }

    /// (kuna `deadcascade`) Set whether dead-op removal in the running pool
    /// pass cascades.
    pub(crate) fn set_dead_cascade_now(&mut self, on: bool) {
        self.dead_cascade_now = on;
    }

    /// (kuna `deadcascade`) Does dead-op removal in the running pool pass
    /// cascade?
    pub(crate) fn dead_cascade_now(&self) -> bool {
        self.dead_cascade_now
    }

    /// (kuna `deadwaves`) Start recording dead-op removals for a pool pass.
    pub(crate) fn start_dead_wave_log(&mut self) {
        self.dead_wave_log = Some((Vec::new(), Vec::new()));
    }

    /// (kuna `deadwaves`) Stop recording and hand back what was recorded.
    pub(crate) fn take_dead_wave_log(&mut self) -> (Vec<OpId>, Vec<VarnodeId>) {
        self.dead_wave_log.take().unwrap_or_default()
    }

    /// (kuna `deadwaves`) Where the running log ends, for
    /// [`dead_wave_log_since`](Funcdata::dead_wave_log_since).
    pub(crate) fn dead_wave_log_mark(&self) -> (usize, usize) {
        self.dead_wave_log.as_ref().map_or((0, 0), |log| (log.0.len(), log.1.len()))
    }

    /// (kuna `deadwaves`) The removals logged after `mark`, and the Varnodes
    /// they read.
    pub(crate) fn dead_wave_log_since(&self, mark: (usize, usize)) -> (&[OpId], &[VarnodeId]) {
        match self.dead_wave_log.as_ref() {
            Some(log) => (log.0.get(mark.0..).unwrap_or(&[]), log.1.get(mark.1..).unwrap_or(&[])),
            None => (&[], &[]),
        }
    }

    /// (kuna `latereaddelay`) Record the write of the frame that removing `op` loses.
    pub(crate) fn note_frame_write_removal(&mut self, op: OpId) {
        let written = crate::p3_dataflow::kuna_latereaddelay::written_frame_bytes(self, op);
        self.heritage.note_removed_frame_write(written);
    }

    /// (kuna `deadwaves`) Record that dead-op removal is taking out `op`, and
    /// the Varnodes it reads, before it is destroyed.
    pub(crate) fn note_dead_removal(&mut self, op: OpId) {
        self.note_frame_write_removal(op);
        let Some(log) = self.dead_wave_log.as_mut() else {
            return;
        };
        let Some(o) = self.obank.get(op) else {
            return;
        };
        log.0.push(op);
        log.1.extend((0..o.num_input()).filter_map(|k| o.get_in(k)));
    }

    /// (kuna `copywaves`) Record that `op`'s input `old` is being replaced by
    /// `new`: the op and each Varnode it touches, its inputs, the one replaced,
    /// the one replacing it and its output.
    pub(crate) fn note_wave_input_change(&mut self, op: OpId, old: VarnodeId, new: VarnodeId) {
        let Some(log) = self.dead_wave_log.as_mut() else {
            return;
        };
        let Some(o) = self.obank.get(op) else {
            return;
        };
        log.0.push(op);
        let mut vns: Vec<VarnodeId> = (0..o.num_input()).filter_map(|k| o.get_in(k)).collect();
        vns.push(old);
        vns.push(new);
        vns.extend(o.get_out());
        vns.sort_unstable();
        vns.dedup();
        log.1.extend(vns);
    }

    /// (kuna decompile-all watchdog) What the drive left of the budget for rendering.
    pub fn render_budget(&self) -> Option<std::time::Duration> {
        self.render_budget
    }

    /// (kuna decompile-all watchdog) How long this function's flow follow took
    /// before a drive adopted it.
    pub fn flow_spent(&self) -> std::time::Duration {
        self.flow_spent
    }

    /// (kuna decompile-all watchdog) Record how long the flow follow took.
    pub fn set_flow_spent(&mut self, spent: std::time::Duration) {
        self.flow_spent = spent;
    }

    /// (kuna decompile-all watchdog) Record what the drive left of the budget.
    pub fn set_render_budget(&mut self, left: Option<std::time::Duration>) {
        self.render_budget = left;
    }

    /// (kuna `condstmts`) Record a block start folded over the cap.
    pub fn add_condstmts_hit(&mut self, addr: Address) {
        self.kuna_condstmts_hits.insert(addr);
    }

    /// (kuna `condfold noreturn`) Block starts structured as not complex.
    pub fn fatalchain_relaxed(&self) -> &std::collections::BTreeSet<Address> {
        &self.kuna_fatalchain_relaxed
    }

    /// (kuna `condfold noreturn`) Record a block start structured as not complex.
    pub fn add_fatalchain_relaxed(&mut self, addr: Address) {
        self.kuna_fatalchain_relaxed.insert(addr);
    }

    /// (kuna `condfold noreturn`) Replace the relaxed block starts.
    pub fn set_fatalchain_relaxed(&mut self, set: std::collections::BTreeSet<Address>) {
        self.kuna_fatalchain_relaxed = set;
    }

    /// (kuna `condfold auto`) Whether a kept structuring folded a chain into an
    /// ordinary block.
    pub fn chainfold_any(&self) -> bool {
        self.kuna_chainfold_any
    }

    /// (kuna `condfold auto`) Record whether a kept structuring folded a chain
    /// into an ordinary block.
    pub fn set_chainfold_any(&mut self, any: bool) {
        self.kuna_chainfold_any = any;
    }

    /// (kuna `condfold auto`) Whether the drive withdrew folds into ordinary blocks.
    pub fn chainfold_withdrawn(&self) -> bool {
        self.kuna_chainfold_withdrawn
    }

    /// (kuna `condfold auto`) Withdraw or allow folds into ordinary blocks.
    pub fn set_chainfold_withdrawn(&mut self, withdrawn: bool) {
        self.kuna_chainfold_withdrawn = withdrawn;
    }

    /// (kuna `condfold auto`) Stop relaxing for the rest of this analysis.
    pub fn set_chainfold_given_up(&mut self) {
        self.kuna_chainfold_given_up = true;
    }

    /// (kuna `condfold auto`) Whether relaxing stopped for this analysis.
    pub fn chainfold_given_up(&self) -> bool {
        self.kuna_chainfold_given_up
    }

    /// (kuna `condfold auto`) Put back what [`Self::chainfold_given_up`] read.
    pub fn restore_chainfold_given_up(&mut self, given_up: bool) {
        self.kuna_chainfold_given_up = given_up;
    }

    /// (kuna `condfold auto`) Whether the structuring of an unoptimized
    /// function may fold a chain into an ordinary block.
    pub fn chainfold_granted(&self) -> bool {
        self.kuna_chainfold_granted
    }

    /// (kuna `condfold auto`) Grant or refuse that fold.
    pub fn set_chainfold_granted(&mut self, granted: bool) {
        self.kuna_chainfold_granted = granted;
    }

    /// (kuna `condfold noreturn`) Whether structuring must not relax.
    pub fn fatalchain_held(&self) -> bool {
        self.kuna_fatalchain_hold || self.kuna_chainfold_given_up
    }

    /// (kuna `condfold noreturn`) Hold or release the relaxation.
    pub fn set_fatalchain_hold(&mut self, hold: bool) {
        self.kuna_fatalchain_hold = hold;
    }

    /// (kuna `stackstoreguard`) Turn the guard off for the rest of this
    /// function's analysis.
    pub fn withdraw_stack_store_guard(&self) {
        self.set_stack_store_guard(crate::p6_variables::kuna_storereach::StoreGuard::Off);
    }

    /// (kuna `stackstoreguard`) Record that the final layout spoiled what the
    /// guard needs, so the function must be analyzed again
    /// (`p6_variables/kuna_storereach.rs (next_guard)`).
    pub fn spoil_stack_store_guard(&self) {
        self.stack_store_guard_spoiled.set(true);
        self.withdraw_stack_store_guard();
    }

    /// (kuna `stackstoreguard`) Did the final layout spoil what the guard needs?
    pub fn stack_store_guard_spoiled(&self) -> bool {
        self.stack_store_guard_spoiled.get()
    }

    /// (kuna `stackstoreguard`) Follow the walks of guarded stores, in this and every later
    /// pass of the function.
    pub fn follow_stack_store_walks(&self, walks: crate::p6_variables::kuna_storereach::StoreWalks) {
        self.stack_store_walks.set(walks);
    }

    pub fn note_unfollowed_store(&self) {
        self.unfollowed_store_seen.set(true);
    }

    pub fn unfollowed_store_seen(&self) -> bool {
        self.unfollowed_store_seen.get()
    }

    pub fn stack_store_walks(&self) -> crate::p6_variables::kuna_storereach::StoreWalks {
        self.stack_store_walks.get()
    }

    /// (kuna `stackstoreguard`) Record that a layout pass ran an array on over
    /// the zero stores after it.
    pub(crate) fn note_zero_run(&self) {
        self.zero_run_seen.set(true);
    }

    /// (kuna `stackstoreguard`) Did a layout pass run an array on over the zero
    /// stores after it?
    pub(crate) fn zero_run_seen(&self) -> bool {
        self.zero_run_seen.get()
    }

    /// (kuna `stackstoreguard`) Run no array on over the zero stores after it
    /// for the rest of this function's analysis.
    pub(crate) fn withdraw_zero_runs(&self) {
        self.zero_runs_off.set(true);
    }

    /// (kuna `stackstoreguard`) Are those runs off for this function?
    pub(crate) fn zero_runs_off(&self) -> bool {
        self.zero_runs_off.get()
    }

    /// (kuna `stackstoreguard`) Guard only four elements from an unbounded
    /// indexed STORE's base for the rest of this function's analysis.
    pub fn narrow_stack_store_guard(&self) {
        self.stack_store_guard_narrow.set(true);
    }

    /// (kuna `stackstoreguard`) Does an unbounded indexed STORE guard only
    /// four elements from its base?
    pub fn stack_store_guard_narrow(&self) -> bool {
        self.stack_store_guard_narrow.get()
    }

    /// (kuna `stackstoreguard`) Record that an unbounded window guarded a slot
    /// past four elements.
    pub fn note_stack_store_guard_widened(&self) {
        self.stack_store_guard_widened.set(true);
    }

    /// (kuna `stackstoreguard`) Did an unbounded window guard a slot past four
    /// elements? Only then can the narrow window spoil less.
    pub fn stack_store_guard_widened(&self) -> bool {
        self.stack_store_guard_widened.get()
    }

    /// (kuna `stackalloc`) Is runtime stack allocation recovery on for this
    /// function? Off once the drive withdrew it after a decline.
    pub fn stack_alloc_on(&self) -> bool {
        self.get_arch().stack_alloc && !self.kuna_stack_alloc_withdrawn
    }

    /// (kuna `stackalloc`) Analyze this function without allocation recovery.
    pub fn withdraw_stack_alloc(&mut self) {
        self.kuna_stack_alloc_withdrawn = true;
    }

    /// (kuna `stackalloc`) Recovery changed the IR but materializes nothing:
    /// the drive analyzes the function again without it, so a decline leaves
    /// the output recovery-off would give. `note` is the decline reason.
    pub(crate) fn spoil_stack_alloc(&mut self, note: Option<&str>) {
        self.kuna_stack_alloc_spoiled = Some(note.map(str::to_owned));
    }

    /// (kuna `stackalloc`) Record a note of this pass's recovery.
    pub(crate) fn note_stack_alloc(&mut self, note: String) {
        self.kuna_stack_alloc_notes.push(note);
    }

    /// (kuna `stackalloc`) State the final pass's notes as header warnings.
    pub fn publish_stack_alloc_notes(&mut self) {
        for note in std::mem::take(&mut self.kuna_stack_alloc_notes) {
            self.warning_header(&note);
        }
    }

    pub(crate) fn settle_stack_alloc(&mut self) {
        self.kuna_stack_alloc_spoiled = None;
        self.kuna_stack_alloc_settled = true;
    }

    pub(crate) fn stack_alloc_settled(&self) -> bool {
        self.kuna_stack_alloc_settled
    }

    /// (kuna `stackalloc`) Recovery, or the stack alias gather on its behalf,
    /// changed this analysis; without a materialized allocation that spoils it.
    pub(crate) fn touch_stack_alloc(&self) {
        self.kuna_stack_alloc_touched.set(true);
    }

    /// (kuna `stackalloc`) Did a decline spoil this analysis? `Some(note)`.
    pub fn stack_alloc_spoiled(&self) -> Option<Option<&str>> {
        match &self.kuna_stack_alloc_spoiled {
            Some(note) => Some(note.as_deref()),
            None if self.kuna_stack_alloc_touched.get() && !self.kuna_stack_alloc_settled => Some(None),
            None => None,
        }
    }

    /// (kuna `castobject`) Every stack object any pass re-declared.
    pub fn cast_objects(&self) -> Vec<(kuna_base::types::uintb, int4, std::rc::Rc<crate::dtype::Datatype>)> {
        self.cast_objects.borrow().clone()
    }

    /// (kuna `slotptr`) Fold one pass's stack-store evidence into the running record.
    pub fn with_slot_evidence(&self, f: impl FnOnce(&mut crate::kuna_slotptr::SlotEvidence)) {
        f(&mut self.slot_evidence.borrow_mut());
    }

    /// (kuna `slotptr`) The stack-store evidence every pass recorded.
    pub fn slot_evidence(&self) -> std::cell::Ref<'_, crate::kuna_slotptr::SlotEvidence> {
        self.slot_evidence.borrow()
    }
    /// Mutably borrow the local function scope (C++ non-const `getScopeLocal`).
    /// The console `map` commands and `ActionRestructureVarnode` reach the
    /// `ScopeLocal` through this to add/restructure symbols.
    pub fn get_scope_local_mut(&mut self) -> Option<&mut crate::varmap::ScopeLocal> {
        self.localmap.as_mut()
    }
    /// The console-mapped Symbol specs in this function's local scope (the
    /// `map addr` symbols).  Empty when there is no local scope.  Used to carry
    /// the symbols across the kuna console's IR rebuild on `decompile`.
    pub fn mapped_symbol_specs(
        &self,
    ) -> Vec<(String, std::rc::Rc<crate::dtype::Datatype>, Address, uint4)> {
        self.localmap.as_ref().map(|lm| lm.mapped_symbol_specs()).unwrap_or_default()
    }

    /// The usepoint-scoped console Symbol specs in this function's local scope (the
    /// register-storage `type varnode %REG(pc) <type> <name>` symbols), each paired
    /// with its use address.  Empty when there is no local scope.  Carried across
    /// the kuna console's IR rebuild on `decompile` (the register `tmp` retstruct
    /// return Symbol) — the usepoint-aware counterpart of
    /// [`mapped_symbol_specs`](Self::mapped_symbol_specs).
    #[allow(clippy::type_complexity)]
    pub fn usepoint_symbol_specs(
        &self,
    ) -> Vec<(String, std::rc::Rc<crate::dtype::Datatype>, Address, uint4, Address, bool)> {
        self.localmap.as_ref().map(|lm| lm.usepoint_symbol_specs()).unwrap_or_default()
    }

    /// Snapshot the console-added dynamic (`map hash` / `map convert`) symbols of
    /// this function's local scope as re-seed specs — the dynamic counterpart of
    /// [`mapped_symbol_specs`](Self::mapped_symbol_specs).  Each
    /// [`DynamicSymbolSpec`](crate::database::DynamicSymbolSpec) carries the
    /// symbol's category + display format so an `EquateSymbol` survives the
    /// rebuild intact (see `seed_dynamic_symbols`).
    pub fn dynamic_symbol_specs(&self) -> Vec<crate::database::DynamicSymbolSpec> {
        self.localmap
            .as_ref()
            .map(|lm| lm.database().scope_dynamic_symbol_specs(lm.scope_id()))
            .unwrap_or_default()
    }

    /// Re-create the given console-added dynamic (`map hash`) Symbols in this
    /// function's local scope (the dynamic counterpart of
    /// [`seed_mapped_symbols`](Self::seed_mapped_symbols)), preserving which
    /// names and types were locked before rebuilding the IR.
    pub fn seed_dynamic_symbols(&mut self, specs: &[crate::database::DynamicSymbolSpec]) {
        use crate::database::symbol_category;
        use crate::varnode::varnode_flags;
        if let Some(lm) = self.localmap.as_mut() {
            for spec in specs {
                // An EquateSymbol (`map convert`) must be re-created via
                // addEquateSymbol so its category stays `equate` and its forced
                // display format (`dispflags`) + value are preserved — otherwise
                // ActionDynamicMapping's equate arm never fires and the constant
                // renders in the default format instead of the forced one.  The
                // C++ console never rebuilds the IR, so this re-seed is the kuna
                // stand-in for that persistence (the equate's type IS the
                // `getBase(1,TYPE_UNKNOWN)` base1 the ctor uses).
                if spec.category == symbol_category::EQUATE {
                    if let Some(value) = spec.equate_value {
                        let _ = lm.add_equate_symbol(
                            &spec.name,
                            spec.dispflags,
                            value,
                            &spec.addr,
                            spec.hash,
                            std::rc::Rc::clone(&spec.dtype),
                        );
                    }
                    continue;
                }
                // A UnionFacetSymbol (`map unionfacet`) must be re-created via
                // addUnionFacetSymbol so its category stays `union_facet` AND its
                // forced field number survives the rebuild — otherwise
                // ActionDynamicSymbols' `applyUnionFacet` arm (which reads
                // `getFieldNumber()`) never fires and the union store/load renders
                // through the default `resolveInFlow` field instead of the user's.
                // The console form is always non-addr-based (`addr_based == false`).
                if spec.category == symbol_category::UNION_FACET {
                    if let Some((field_num, _addr_based)) = spec.union_facet {
                        if let Ok(sym) = lm.add_union_facet_symbol(
                            &spec.name,
                            std::rc::Rc::clone(&spec.dtype),
                            field_num,
                            &spec.addr,
                            spec.hash,
                        ) {
                            lm.set_attribute(sym, varnode_flags::namelock | varnode_flags::typelock);
                        }
                    }
                    continue;
                }
                // Preserve which properties were asserted, including name-only locals.
                if let Ok(sym) =
                    lm.add_dynamic_symbol(&spec.name, std::rc::Rc::clone(&spec.dtype), &spec.addr, spec.hash)
                {
                    let locks = spec.flags & (varnode_flags::namelock | varnode_flags::typelock);
                    lm.set_attribute(sym, locks);
                    if spec.dispflags & crate::database::symbol_dispflags::ISOLATE != 0 {
                        if locks & varnode_flags::typelock != 0 {
                            lm.set_symbol_isolated(sym, true);
                        } else {
                            lm.set_symbol_identity_isolated(sym);
                        }
                    }
                }
            }
        }
    }

    /// Re-create the given console-mapped Symbols in this function's local scope
    /// and re-apply the `namelock|typelock` attributes (`IfcMapaddress`'s fd-local
    /// form).  The kuna console rebuilds the `Funcdata` on `decompile` (C++ reuses
    /// the same `fd`), so the `map addr` symbols are carried across here.
    pub fn seed_mapped_symbols(
        &mut self,
        specs: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, uint4)],
    ) {
        use crate::varnode::varnode_flags;
        let invalid = Address::new_invalid();
        if let Some(lm) = self.localmap.as_mut() {
            for (name, ct, addr, flags) in specs {
                if let Ok(sym) = lm.add_symbol(name, std::rc::Rc::clone(ct), addr, &invalid) {
                    // Re-apply the locks the console set (namelock|typelock and any
                    // inherited global property bits carried in `flags`).
                    let lock = flags & (varnode_flags::namelock | varnode_flags::typelock);
                    lm.set_attribute(sym, lock);
                }
            }
        }
    }

    /// Re-create the given usepoint-scoped console Symbols (the register-storage
    /// `type varnode %REG(pc)` symbols) in this function's local scope, mapping each
    /// at its recorded **use address** so its `SymbolEntry::uselimit` is restored.
    /// The usepoint-aware counterpart of
    /// [`seed_mapped_symbols`](Self::seed_mapped_symbols): the kuna console rebuilds
    /// the `Funcdata` on `decompile` (C++ reuses the same `fd`), and unlike the
    /// addr-tied `map addr` symbols these would be lost unless re-mapped with their
    /// usepoint (an invalid usepoint would make `inUse` false at every read).
    pub fn seed_usepoint_symbols(
        &mut self,
        specs: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, uint4, Address, bool)],
    ) {
        use crate::varnode::varnode_flags;
        if let Some(lm) = self.localmap.as_mut() {
            for (name, ct, addr, flags, usepoint, isolated) in specs {
                if let Ok(sym) = lm.add_symbol(name, std::rc::Rc::clone(ct), addr, usepoint) {
                    let lock = flags & (varnode_flags::namelock | varnode_flags::typelock);
                    lm.set_attribute(sym, lock);
                    // (kuna L4) Restore `Symbol::setIsolated(true)` for the
                    // `type varnode` register temp so `mergeAdjacent`'s isolated
                    // arm refuses to over-merge it into the param it shares storage
                    // with (Return Structure #1/#2/#4).
                    if *isolated {
                        lm.set_symbol_isolated(sym, true);
                    }
                }
            }
        }
        // Flow has already created register outputs before these declarations
        // are seeded. Refresh matching values before simplification can erase
        // a declared type along with a constant expression.
        if specs.iter().any(|spec| spec.5) {
            let values: Vec<_> = self.vbank().iter_loc().collect();
            for vn in values {
                let value = self.vbank().get(vn).expect("seeded varnode");
                let usepoint = self.vn_use_point(vn);
                if specs.iter().any(|(_, ty, addr, _, pc, isolated)| {
                    *isolated && value.get_addr() == addr
                        && value.get_size() == ty.get_size() && &usepoint == pc
                }) {
                    self.set_varnode_properties(vn);
                }
            }
        }
    }

    /// (kuna, ghidra Phase 4) The local-scope Symbol **id** a HighVariable's
    /// name resolves to — the naming pass's recorded bind, an analysis-time
    /// dynamic/equate symbol, or a symbol the encode-time link pass
    /// materialized.  `None` when the high is deliberately symbol-less.
    ///
    /// This is what the markup's `<vardecl symref>` must carry: Java resolves
    /// it through `LocalSymbolMap`, whose ids are exactly the ones
    /// `<localdb>` encodes.  (Before Phase 4 the markup wrote a varnode
    /// create index here — a placeholder that can never resolve, which left
    /// rename/retype dead on declaration-line tokens.)
    pub fn kuna_high_symbol_wire_id(
        &self,
        high: crate::context::HighVariableId,
    ) -> Option<uint8> {
        // Every branch below returns only an id the `<localdb>` encode ACTUALLY
        // WRITES: `encode_scope`'s defensive per-symbol skips (and the wire
        // symbols' `is_encodable`) would otherwise leave the declaration
        // pointing at a symbol that is not in the document — "Invalid symbol
        // reference" in Java's log and a dead rename on that line, exactly what
        // this attribute exists to prevent.  The caller falls back to the
        // varnode create index, which is no worse.
        //
        // A wire-only symbol first (the encode-time link pass synthesized it
        // for a high the analysis left symbol-less), then the real scope
        // symbol the naming pass / analysis bound.
        if let Some(idx) = self.kuna_wire_symbol_for_high.get(&high) {
            if let Some(w) = self.kuna_wire_symbols.get(*idx) {
                if w.is_encodable() {
                    return Some(w.id);
                }
            }
        }
        let h = self.high_bank.get(high)?;
        // `kuna_ref_symbol` last of the recorded binds: it is the Symbol a
        // `&symbol` REFERENCE high points at (C++ `setSymbolReference`), which a
        // high that also owns storage would already have answered above.  It is
        // the only bind a stack aggregate reached solely through `&sym` has —
        // its entire high is the constant PTRSUB operand, so the addr-tied
        // re-derivation below cannot see it.
        if let Some(sid) = h
            .kuna_link_symbol()
            .or_else(|| h.kuna_dynamic_symbol())
            .or_else(|| h.kuna_equate_symbol())
            .or_else(|| h.kuna_ref_symbol())
        {
            let lm = self.localmap.as_ref()?;
            if lm.symbol_is_encodable(sid) {
                return Some(lm.symbol_id_and_category(sid).0);
            }
            return None;
        }
        // A declaration can be keyed on a GROUP MEMBER high (the printer
        // collapses the several highs of one mapped Symbol into a single
        // declaration) whose own symbol link lives on the sibling that carried
        // the name.  Resolve the covering local Symbol through the high's
        // addr-tied instances — the very query the declaration's name and type
        // came from (`kuna_mapped_symbol_entry`).  A conflict-separated high
        // never reaches here: the link pass already gave it a wire symbol of
        // its own, which the branch above returns.
        let lm = self.localmap.as_ref()?;
        let invalid = Address::new_invalid();
        let n = h.num_instances();
        for i in 0..n {
            let vn = h.get_instance(i);
            let Some(v) = self.vbank.get(vn) else { continue };
            if v.is_free() || !v.is_addr_tied() {
                continue;
            }
            if let Some((sid, _, _, _)) =
                lm.container_symbol_link(v.get_addr(), &invalid)
            {
                if !lm.symbol_is_encodable(sid) {
                    continue;
                }
                return Some(lm.symbol_id_and_category(sid).0);
            }
        }
        None
    }

    /// Seed name recommendations into the local scope (the ghidra-mode
    /// carrier for C++ `ScopeLocal::collectNameRecs` results: the host
    /// `<localdb>`'s namelocked-but-not-typelocked locals, i.e. GUI renames of
    /// untyped variables).  `(name, storage addr, usepoint, size)`; an invalid
    /// usepoint = address-tied.  Applied by the `ActionNameVars` port
    /// (`recoverNameRecommendationsForSymbols`).
    pub fn seed_name_recommendations(&mut self, specs: &[(String, Address, Address, int4)]) {
        if let Some(lm) = self.localmap.as_mut() {
            for (name, addr, usepoint, size) in specs {
                lm.add_recommend_name(addr.clone(), usepoint.clone(), *size, name);
            }
        }
    }

    /// Seed DYNAMIC name recommendations (the hash-storage half of the
    /// ghidra-mode carrier — C++ `ScopeLocal::dynRecommend`).  `(name,
    /// first-use address, hash)`: the Ghidra GUI writes hash storage for any
    /// variable that `requiresDynamicStorage` (unique-space representatives,
    /// `splitOutMergeGroup` products), so this is the channel a rename of such
    /// a variable comes back through.  Applied by
    /// [`Funcdata::kuna_apply_dynamic_recommendations`].
    pub fn seed_dynamic_recommendations(&mut self, specs: &[(String, Address, u64)]) {
        if let Some(lm) = self.localmap.as_mut() {
            for (name, addr, hash) in specs {
                lm.add_recommend_dynamic(addr.clone(), *hash, name);
            }
        }
    }

    /// Apply the dynamic name recommendations (C++
    /// `ScopeLocal::recoverNameRecommendationsForSymbols`'s `dynRecommend`
    /// loop, varmap.cc:1557-1573): resolve each recorded hash back to its
    /// Varnode with `DynamicHash::findVarnode`, and — when that Varnode's
    /// HighVariable is still unnamed — bind the recommended name AND a real
    /// dynamic Symbol carrying the SAME hash, so the wire `<localdb>` echoes
    /// a `<mapsym type="dynamic"><hash>` Java resolves to the very variable
    /// the user renamed.
    ///
    /// Runs at the top of the naming pass (upstream runs it at the top of
    /// `ActionNameVars::apply`); a no-op with no recommendations, so the
    /// standalone pipeline is structurally unaffected.
    ///
    /// PLACEMENT (a real divergence, guarded rather than reordered): upstream
    /// runs this loop AFTER `linkSymbols`, so `vn->getHigh()->getSymbol()` is
    /// already populated and its guards — `sym == 0`, `sym->getScope() != this`,
    /// `!sym->isNameUndefined()` — are live, and it only ever RENAMES an
    /// existing Symbol.  kuna's naming pass fuses linkSymbols with the `vN`
    /// default assignment into one location-ordered walk, so there is no point
    /// "after linking, before defaults" to run at; the loop therefore runs
    /// first and CREATES a dynamic Symbol.  The per-high guard below is then
    /// vacuous (no high is named yet), so the equivalent guard is applied
    /// against the SCOPE instead: a hash that lands on storage the naming walk
    /// would bind to a real Symbol — a cat-0 parameter, or any Symbol that
    /// already has a defined name — is skipped, which is what upstream's
    /// `sym != 0 && !isNameUndefined` pair achieves.  Without it a stale or
    /// shape-shifted host hash could take a parameter's variable, and that
    /// high's `<high symref>` would stop pointing at the parameter.
    pub fn kuna_apply_dynamic_recommendations(&mut self) {
        let recs: Vec<(String, Address, u64)> = match self.localmap.as_ref() {
            Some(lm) => lm
                .dynamic_recommendations()
                .iter()
                .map(|r| (r.name.clone(), r.use_point.clone(), r.hash))
                .collect(),
            None => return,
        };
        if recs.is_empty() {
            return;
        }
        for (name, addr, hash) in recs {
            // Java computes the same hash with a hardcoded budget of 8
            // (`DynamicHash.java:440`); use it so both sides agree.
            let mut dh = crate::dynamic::DynamicHash::new();
            let Some(vn) = dh.find_varnode(self, &addr, hash) else {
                continue;
            };

            let Some(high) = self.vbank().get(vn).and_then(|v| v.get_high()) else {
                continue;
            };
            if self.vbank().get(vn).map(|v| v.is_annotation()).unwrap_or(true) {
                continue;
            }
            // C++ `!sym->isNameUndefined()` — never paint over a resolved name.
            let already = self
                .high_bank()
                .get(high)
                .map(|h| {
                    h.kuna_name().is_some()
                        || h.kuna_dynamic_symbol().is_some()
                        || h.kuna_equate_symbol().is_some()
                        || h.kuna_link_symbol().is_some()
                })
                .unwrap_or(true);
            if already {
                continue;
            }
            // The scope-side stand-in for upstream's `sym == 0` /
            // `!sym->isNameUndefined()` pair (see the placement note above):
            // never take a Varnode whose storage the naming walk is going to
            // bind to a real Symbol.
            {
                let usepoint = self.vn_use_point(vn);
                let Some(v_addr) = self.vbank().get(vn).map(|v| v.get_addr().clone()) else {
                    continue;
                };
                let blocked = self
                    .localmap
                    .as_ref()
                    .and_then(|lm| lm.query_container_for_link(&v_addr, &usepoint))
                    .map(|info| {
                        info.category == crate::database::symbol_category::FUNCTION_PARAMETER
                            || !info.is_name_undefined
                    })
                    .unwrap_or(false);
                if blocked {
                    continue;
                }
            }
            let dtype = self.with_high_split(|hb, ctx| {
                hb.get_mut(high).expect("dyn rec: stale high").get_type(ctx, None)
            });
            let unique = self
                .localmap
                .as_ref()
                .map(|lm| lm.make_local_name_unique(&name))
                .unwrap_or_else(|| name.clone());
            let sid = self
                .localmap
                .as_mut()
                .and_then(|lm| lm.add_dynamic_symbol(&unique, dtype, &addr, hash).ok());
            if let Some(h) = self.high_bank_mut().get_mut(high) {
                h.set_kuna_name(unique);
                if let Some(sid) = sid {
                    h.set_kuna_link_symbol(sid);
                }
            }
        }
    }

    /// C++ `localmap->resetLocalWindow()` — reset the local-variable discovery
    /// window from the function prototype's stack ranges.  Faithful to the C++
    /// `Funcdata` constructor / `clear()` call cadence, but deferred until a
    /// proto model exists (the merged tree sets the model in the proto-recovery
    /// wave); a no-op when there is no local scope or no proto model yet.
    pub fn reset_local_window(&mut self) {
        if self.localmap.is_none() || !self.funcp.has_model() {
            return;
        }
        let local = self.funcp.get_local_range().clone();
        let param = self.funcp.get_param_range().clone();
        let grows_neg = self.funcp.is_stack_grows_negative();
        if let Some(sl) = self.localmap.as_mut() {
            sl.reset_local_window(&local, &param, grows_neg);
        }
    }
    /// Get the minimum laned-register size threshold (C++ `minLanedSize`).
    pub fn get_min_laned_size(&self) -> int4 {
        self.min_laned_size
    }
    /// Mark that laned registers have been collected (C++ `setLanedRegGenerated`).
    pub fn set_laned_reg_generated(&mut self) {
        self.min_laned_size = 1000000;
    }

    /// (kuna) Did [`Self::set_laned_reg_generated`] run, so that no register is divided any more?
    pub fn lanes_divided(&self) -> bool {
        self.min_laned_size == 1000000
    }

    /// Record a laned-register storage location (C++
    /// `Funcdata::checkForLanedRegister`'s `lanedMap[storage] = lanedRegister`).
    /// The key carries the C++ `VarnodeData` ordering; the value keeps the
    /// `(addr, size)` so the access map can be replayed.
    pub(crate) fn laned_map_insert(
        &mut self,
        key: LanedKey,
        addr: Address,
        sz: int4,
        lr: crate::transform::LanedRegister,
    ) {
        self.laned_map.insert(key, (addr, sz, lr));
    }

    /// Snapshot the laned-register access map in C++ `lanedMap` iteration order
    /// (`beginLaneAccess()..endLaneAccess()`), as `(addr, size, record)` tuples.
    ///
    /// `ActionLaneDivide::apply` iterates this; the map itself is not mutated
    /// during the apply (only the Varnode bank is), so a snapshot reproduces the
    /// C++ `std::map` iteration exactly while sidestepping the borrow conflict
    /// with the mutable `processVarnode` calls inside the loop.
    pub fn lane_access_snapshot(&self) -> Vec<(Address, int4, crate::transform::LanedRegister)> {
        self.laned_map.values().cloned().collect()
    }

    /// Clear records from the laned-access list (C++
    /// `Funcdata::clearLanedAccessMap`, `funcdata.hh:408`).
    pub fn clear_laned_access_map(&mut self) {
        self.laned_map.clear();
    }

    // -----------------------------------------------------------------------
    // Flag query / toggle methods (C++ inline `is*`/`has*`/`set*`)
    // -----------------------------------------------------------------------

    /// Are high-level variables assigned to Varnodes (C++ `isHighOn`).
    pub fn is_high_on(&self) -> bool {
        (self.flags & funcdata_flags::highlevel_on) != 0
    }
    /// The raw function-state flag word (C++ `flags`).  Read by the jump-table
    /// recovery chain for the `jumptablerecovery_dont` short-circuit.
    pub fn flags(&self) -> uint4 {
        self.flags
    }
    /// Has processing of the function started (C++ `isProcStarted`).
    pub fn is_proc_started(&self) -> bool {
        (self.flags & funcdata_flags::processing_started) != 0
    }
    /// Is processing of the function complete (C++ `isProcComplete`).
    pub fn is_proc_complete(&self) -> bool {
        (self.flags & funcdata_flags::processing_complete) != 0
    }
    /// Did this function exhibit unreachable code (C++ `hasUnreachableBlocks`).
    pub fn has_unreachable_blocks(&self) -> bool {
        (self.flags & funcdata_flags::blocks_unreachable) != 0
    }
    /// Will data-type analysis be performed (C++ `isTypeRecoveryOn`).
    pub fn is_type_recovery_on(&self) -> bool {
        (self.flags & funcdata_flags::typerecovery_on) != 0
    }
    /// Has data-type recovery processes started (C++ `hasTypeRecoveryStarted`).
    pub fn has_type_recovery_started(&self) -> bool {
        (self.flags & funcdata_flags::typerecovery_start) != 0
    }
    /// Has maximum propagation passes been reached (C++ `isTypeRecoveryExceeded`).
    pub fn is_type_recovery_exceeded(&self) -> bool {
        (self.flags & funcdata_flags::typerecovery_exceeded) != 0
    }
    /// Will normalization be performed (C++ `isNormalizationOn`).
    pub fn is_normalization_on(&self) -> bool {
        (self.flags & funcdata_flags::normalization_on) != 0
    }
    /// Return \b true if \b this function has no code body (C++ `hasNoCode`).
    pub fn has_no_code(&self) -> bool {
        (self.flags & funcdata_flags::no_code) != 0
    }
    /// Toggle whether \b this has a body (C++ `setNoCode`).
    pub fn set_no_code(&mut self, val: bool) {
        if val {
            self.flags |= funcdata_flags::no_code;
        } else {
            self.flags &= !funcdata_flags::no_code;
        }
    }
    /// Toggle whether \b this is being used for jump-table recovery
    /// (C++ `setJumptableRecovery`).
    pub fn set_jumptable_recovery(&mut self, val: bool) {
        if val {
            self.flags &= !funcdata_flags::jumptablerecovery_dont;
        } else {
            self.flags |= funcdata_flags::jumptablerecovery_dont;
        }
    }
    /// Is \b this used for jump-table recovery (C++ `isJumptableRecoveryOn`).
    pub fn is_jumptable_recovery_on(&self) -> bool {
        (self.flags & funcdata_flags::jumptablerecovery_on) != 0
    }
    /// Toggle whether double precision analysis is used
    /// (C++ `setDoublePrecisRecovery`).
    pub fn set_double_precis_recovery(&mut self, val: bool) {
        if val {
            self.flags |= funcdata_flags::double_precis_on;
        } else {
            self.flags &= !funcdata_flags::double_precis_on;
        }
    }
    /// Is double precision analysis enabled (C++ `isDoublePrecisOn`).
    pub fn is_double_precis_on(&self) -> bool {
        (self.flags & funcdata_flags::double_precis_on) != 0
    }
    /// Return \b true if no block structuring was performed
    /// (C++ `hasNoStructBlocks`).
    pub fn has_no_struct_blocks(&self) -> bool {
        self.sblocks_get_size() == 0
    }
    /// Mark that data-type analysis has started (C++ `startTypeRecovery`).
    pub fn start_type_recovery(&mut self) -> bool {
        if (self.flags & funcdata_flags::typerecovery_start) != 0 {
            return false; // Already started
        }
        self.flags |= funcdata_flags::typerecovery_start;
        true
    }
    /// Toggle whether data-type recovery will be performed (C++ `setTypeRecovery`).
    pub fn set_type_recovery(&mut self, val: bool) {
        self.flags = if val {
            self.flags | funcdata_flags::typerecovery_on
        } else {
            self.flags & !funcdata_flags::typerecovery_on
        };
    }
    /// Mark propagation passes have reached maximum (C++ `setTypeRecoveryExceeded`).
    pub fn set_type_recovery_exceeded(&mut self) {
        self.flags |= funcdata_flags::typerecovery_exceeded;
    }
    /// (kuna `structsynth`) Record whether the propagation pass just run left the
    /// type lattice unchanged.
    pub fn set_kuna_infertypes_settled(&mut self, val: bool) {
        self.kuna_infertypes_settled = val;
    }
    /// (kuna `structsynth`) Has type propagation reached its fixpoint?
    pub fn kuna_infertypes_settled(&self) -> bool {
        self.kuna_infertypes_settled
    }
    /// (kuna `structheadless`) Remember the pointer type `prior` a headless record
    /// replaced on the parameter in `addr`/`size`.
    pub fn kuna_note_headless_prior(&mut self, addr: Address, size: int4, prior: Rc<crate::dtype::Datatype>) {
        let priors = &mut self.kuna_headless.get_or_insert_with(Default::default).priors;
        priors.retain(|(a, s, _)| !(a == &addr && *s == size));
        priors.push((addr, size, prior));
    }
    /// (kuna `structheadless`) See [`Funcdata::kuna_note_headless_prior`].
    pub fn kuna_headless_priors(&self) -> &[(Address, int4, Rc<crate::dtype::Datatype>)] {
        self.kuna_headless.as_ref().map_or(&[], |h| &h.priors)
    }
    /// (kuna `structheadless`) Remember that input `slot` of the call `op` got a
    /// record view cast to `to`, and the type `before` the value had without it.
    pub fn kuna_note_view_cast(&mut self, op: OpId, slot: int4, before: Rc<crate::dtype::Datatype>, to: Rc<crate::dtype::Datatype>) {
        let casts = &mut self.kuna_headless.get_or_insert_with(Default::default).view_casts;
        casts.retain(|(o, s, _)| !(*o == op && *s == slot));
        casts.push((op, slot, [before, to]));
    }
    /// (kuna `structheadless`) See [`Funcdata::kuna_note_view_cast`].
    pub fn kuna_view_cast_before(&self, op: OpId, slot: int4) -> Option<&Rc<crate::dtype::Datatype>> {
        self.kuna_headless.as_ref()?.view_casts.iter().find(|(o, s, _)| *o == op && *s == slot).map(|(_, _, [t, _])| t)
    }
    /// (kuna `structheadless`) The two types of every [`Funcdata::kuna_note_view_cast`].
    pub fn kuna_view_casts(&self) -> impl Iterator<Item = &[Rc<crate::dtype::Datatype>; 2]> {
        self.kuna_headless.iter().flat_map(|h| h.view_casts.iter().map(|(_, _, types)| types))
    }
    /// (kuna `calltargettype`) Forget every recorded call target type and field call.
    pub fn kuna_clear_call_target_types(&mut self) {
        self.kuna_call_target_types.clear();
        self.kuna_field_calls.clear();
    }
    /// (kuna `calltargettype`) Record a call through a field of a synthesized record.
    pub fn kuna_add_field_call(&mut self, call: crate::kuna_calltargettype::FieldCall) {
        self.kuna_field_calls.push(call);
    }
    /// (kuna `calltargettype`) The calls through fields of synthesized records.
    pub fn kuna_field_calls(&self) -> &[crate::kuna_calltargettype::FieldCall] {
        &self.kuna_field_calls
    }
    /// (kuna `calltargettype`) Record the type the indirect call `op` states.
    pub fn kuna_set_call_target_type(&mut self, op: OpId, ty: std::rc::Rc<crate::dtype::Datatype>) {
        self.kuna_call_target_types.insert(op, ty);
    }
    /// (kuna `calltargettype`) The type the indirect call `op` states, if recorded.
    pub fn kuna_call_target_type(&self, op: OpId) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
        self.kuna_call_target_types.get(&op).cloned()
    }
    /// Toggle whether normalization transforms will be performed
    /// (C++ `setNormalization`).
    pub fn set_normalization(&mut self, val: bool) {
        self.flags = if val {
            self.flags | funcdata_flags::normalization_on
        } else {
            self.flags & !funcdata_flags::normalization_on
        };
    }
    /// Toggle whether analysis needs to be restarted (C++ `setRestartPending`).
    pub fn set_restart_pending(&mut self, val: bool) {
        self.flags = if val {
            (self.flags | funcdata_flags::restart_pending) & !funcdata_flags::kuna_install_probe
        } else {
            self.flags & !funcdata_flags::restart_pending
        };
    }
    /// Does \b this function need to restart its analysis (C++ `hasRestartPending`).
    pub fn has_restart_pending(&self) -> bool {
        (self.flags & funcdata_flags::restart_pending) != 0
    }
    /// Does \b this function have unimplemented instructions (C++ `hasUnimplemented`).
    pub fn has_unimplemented(&self) -> bool {
        (self.flags & funcdata_flags::unimplemented_present) != 0
    }
    /// Does \b this function flow into bad data (C++ `hasBadData`).
    pub fn has_bad_data(&self) -> bool {
        (self.flags & funcdata_flags::baddata_present) != 0
    }

    // -----------------------------------------------------------------------
    // Creation-index phase machinery (C++ inline, driven by vbank create index)
    // -----------------------------------------------------------------------

    /// Start the \b cast insertion phase (C++ `startCastPhase`).
    pub fn start_cast_phase(&mut self) {
        self.cast_phase_index = self.vbank.get_create_index();
    }
    /// Get creation index at the start of \b cast insertion (C++ `getCastPhaseIndex`).
    pub fn get_cast_phase_index(&self) -> uint4 {
        self.cast_phase_index
    }
    /// Get creation index at the start of HighVariable creation
    /// (C++ `getHighLevelIndex`).
    pub fn get_high_level_index(&self) -> uint4 {
        self.high_level_index
    }
    /// Start \e clean-up phase (C++ `startCleanUp`).
    pub fn start_clean_up(&mut self) {
        self.clean_up_index = self.vbank.get_create_index();
    }
    /// Get creation index at the start of \b clean-up phase (C++ `getCleanUpIndex`).
    pub fn get_clean_up_index(&self) -> uint4 {
        self.clean_up_index
    }

    // -----------------------------------------------------------------------
    // IR container access (the seam funcdata_op/funcdata_varnode build on)
    // -----------------------------------------------------------------------

    /// Borrow the Varnode container (C++ `vbank`).
    pub fn vbank(&self) -> &VarnodeBank {
        &self.vbank
    }
    /// Mutably borrow the Varnode container.
    pub fn vbank_mut(&mut self) -> &mut VarnodeBank {
        &mut self.vbank
    }

    pub fn kuna_storage_sources(&self, vn: VarnodeId) -> &[crate::kuna_varsources::StorageSource] {
        self.kuna_storage_sources
            .get(&vn)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Retain homes of an equivalent value without following computational inputs.
    pub fn kuna_inherit_storage(&mut self, destination: VarnodeId, original: VarnodeId) {
        let Some(size) = self.vbank.get(original).map(|v| v.get_size()) else {
            return;
        };
        if self
            .vbank
            .get(destination)
            .is_some_and(|v| v.get_size() == size)
        {
            self.kuna_inherit_storage_slice(destination, original, 0, size);
        }
    }

    /// Retain a byte slice, with its offset measured from the least-significant end.
    pub fn kuna_inherit_storage_slice(
        &mut self,
        destination: VarnodeId,
        original: VarnodeId,
        byte_offset: int4,
        byte_size: int4,
    ) {
        use crate::kuna_varsources::StorageSource;
        use kuna_base::space::spacetype;

        if !self.glb.name_style_angr || destination == original || byte_offset < 0 || byte_size <= 0
        {
            return;
        }
        let Some(from) = self.vbank.get(original) else {
            return;
        };
        let Some(to) = self.vbank.get(destination) else {
            return;
        };
        if from.is_constant()
            || to.is_constant()
            || from.is_annotation()
            || to.is_annotation()
            || to.get_size() != byte_size
            || byte_offset > from.get_size() - byte_size
        {
            return;
        }
        let original_size = from.get_size();
        let original_address = from.get_addr().clone();
        let original_space_type = from.get_space().get_type();
        let write_address = from
            .get_def()
            .and_then(|id| self.obank.get(id))
            .map(|op| op.get_addr().clone());
        let mut sources = self.kuna_storage_sources(original).to_vec();
        if self.kuna_has_local_storage_use(original) {
            self.kuna_mark_meaningful_storage_write(original);
        }
        let transport = self.kuna_is_call_transport(original);
        if transport {
            self.kuna_record_call_transport(original);
        }
        let projection = self.kuna_is_call_transport_projection(original, byte_offset, byte_size);
        if projection {
            self.kuna_mark_call_transport_projection(original, byte_size);
            if let Some(input) = self
                .vbank
                .get(original)
                .and_then(|v| v.get_def())
                .and_then(|op| self.obank.get(op))
                .and_then(|op| op.get_in(0))
            {
                if self.kuna_is_call_transport(input) {
                    self.kuna_record_call_transport(input);
                }
            }
        }
        if !transport
            && !projection
            && matches!(
                original_space_type,
                spacetype::IPTR_PROCESSOR | spacetype::IPTR_SPACEBASE | spacetype::IPTR_JOIN
            )
        {
            sources.push(StorageSource {
                address: original_address,
                size: original_size,
                write_address,
            });
        }
        let mut sliced = Vec::with_capacity(sources.len());
        for source in sources {
            if source.size != original_size {
                continue;
            }
            let offset = if source.address.is_big_endian() {
                source.size - byte_size - byte_offset
            } else {
                byte_offset
            };
            let mut address = &source.address + offset as i64;
            if address.renormalize(byte_size, self.glb.manage()).is_err() {
                continue;
            }
            sliced.push(StorageSource {
                address,
                size: byte_size,
                write_address: source.write_address,
            });
        }
        self.kuna_extend_storage_sources(destination, sliced);
    }

    pub(crate) fn kuna_extend_storage_sources(
        &mut self,
        destination: VarnodeId,
        sources: impl IntoIterator<Item = crate::kuna_varsources::StorageSource>,
    ) {
        let mut sources = sources.into_iter().peekable();
        if !self.glb.name_style_angr
            || sources.peek().is_none()
            || self
                .vbank
                .get(destination)
                .is_none_or(|v| v.is_constant() || v.is_annotation())
        {
            return;
        }
        let homes = self.kuna_storage_sources.entry(destination).or_default();
        // Preserve first-seen order. Index only large merges so small vectors
        // and single-source updates do not allocate a temporary hash table.
        let address_key = |address: &Address| {
            use kuna_base::address::AddrSpacePtr;
            let space = match address.base_ptr() {
                AddrSpacePtr::Null => 0,
                AddrSpacePtr::Max => usize::MAX,
                AddrSpacePtr::Spc(space) => std::rc::Rc::as_ptr(space) as usize,
            };
            (space, address.get_offset())
        };
        let key = |source: &crate::kuna_varsources::StorageSource| {
            (address_key(&source.address), source.size, source.write_address.as_ref().map(address_key))
        };
        let mut seen = (homes.len() >= 64 && sources.size_hint().0 >= 16).then(|| {
            let mut seen = crate::kuna_fasthash::FxHashSet::default();
            seen.reserve(homes.len());
            seen.extend(homes.iter().map(key));
            seen
        });
        for source in sources {
            if Self::kuna_storage_write_matches(&self.kuna_denied_storage_writes, &source)
                && !Self::kuna_storage_write_matches(&self.kuna_meaningful_storage_writes, &source)
            {
                continue;
            }
            let new = if let Some(seen) = &mut seen {
                seen.insert(key(&source))
            } else {
                !homes.iter().any(|home| {
                home.address == source.address
                    && home.size == source.size
                    && home.write_address == source.write_address
                })
            };
            if new {
                homes.push(source);
            }
        }
    }

    pub(crate) fn kuna_forget_storage_sources(&mut self, vn: VarnodeId) {
        self.kuna_storage_sources.remove(&vn);
        self.kuna_call_transport.remove(&vn);
        self.kuna_call_transport_projections.remove(&vn);
    }

    pub(crate) fn kuna_was_call_transport(&self, vn: VarnodeId) -> bool {
        self.kuna_call_transport.contains(&vn)
    }

    pub(crate) fn kuna_mark_call_transport(&mut self, vn: VarnodeId) {
        if self.glb.name_style_angr && self.vbank.get(vn).is_some() {
            self.kuna_call_transport.insert(vn);
            if let Some(size) = self.vbank.get(vn).map(|v| v.get_size()) {
                self.kuna_deny_storage_write(vn, size);
            }
        }
    }

    pub(crate) fn kuna_forget_call_transport(&mut self, vn: VarnodeId) {
        self.kuna_call_transport.remove(&vn);
        self.kuna_call_transport_projections.remove(&vn);
    }

    pub(crate) fn kuna_call_transport_projection_size(&self, vn: VarnodeId) -> Option<int4> {
        self.kuna_call_transport_projections.get(&vn).copied()
    }

    pub(crate) fn kuna_mark_call_transport_projection(&mut self, vn: VarnodeId, size: int4) {
        self.kuna_call_transport_projections
            .entry(vn)
            .and_modify(|current| *current = (*current).max(size))
            .or_insert(size);
        self.kuna_deny_storage_write(vn, size);
    }

    fn kuna_deny_storage_write(&mut self, vn: VarnodeId, size: int4) {
        let Some(value) = self.vbank.get(vn) else {
            return;
        };
        let Some(operation) = value.get_def().and_then(|id| self.obank.get(id)) else {
            return;
        };
        let Some(pc_space) = operation.get_addr().get_space() else {
            return;
        };
        let key = (
            pc_space.get_index(),
            operation.get_addr().get_offset(),
            value.get_space().get_index(),
        );
        let offset = value.get_offset()
            + if value.get_addr().is_big_endian() {
                (value.get_size() - size) as u64
            } else {
                0
            };
        let ranges = self.kuna_denied_storage_writes.entry(key).or_default();
        if ranges.iter().any(|range| *range == (offset, size)) {
            return;
        }
        ranges.push((offset, size));
        for sources in self.kuna_storage_sources.values_mut() {
            sources.retain(|source| {
                !Self::kuna_storage_write_matches(&self.kuna_denied_storage_writes, source)
                    || Self::kuna_storage_write_matches(
                        &self.kuna_meaningful_storage_writes,
                        source,
                    )
            });
        }
    }

    pub(crate) fn kuna_mark_meaningful_storage_write(&mut self, vn: VarnodeId) {
        let Some(value) = self.vbank.get(vn) else {
            return;
        };
        if value.get_space().get_type() == kuna_base::space::spacetype::IPTR_INTERNAL
            || value.is_constant()
            || value.is_annotation()
        {
            return;
        }
        let Some(operation) = value.get_def().and_then(|id| self.obank.get(id)) else {
            return;
        };
        let Some(pc_space) = operation.get_addr().get_space() else {
            return;
        };
        let key = (
            pc_space.get_index(),
            operation.get_addr().get_offset(),
            value.get_space().get_index(),
        );
        let range = (value.get_offset(), value.get_size());
        let ranges = self.kuna_meaningful_storage_writes.entry(key).or_default();
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    }

    pub(crate) fn kuna_storage_write_has_local_use(&self, vn: VarnodeId, size: int4) -> bool {
        let Some(value) = self.vbank.get(vn) else {
            return false;
        };
        let Some(operation) = value.get_def().and_then(|id| self.obank.get(id)) else {
            return false;
        };
        let offset = if value.get_addr().is_big_endian() {
            value.get_size() - size
        } else {
            0
        };
        let source = crate::kuna_varsources::StorageSource {
            address: value.get_addr() + offset as i64,
            size,
            write_address: Some(operation.get_addr().clone()),
        };
        Self::kuna_storage_write_matches(&self.kuna_meaningful_storage_writes, &source)
    }

    fn kuna_storage_write_matches(
        denied: &crate::kuna_fasthash::FxHashMap<(int4, u64, int4), Vec<(u64, int4)>>,
        source: &crate::kuna_varsources::StorageSource,
    ) -> bool {
        let Some(pc) = source.write_address.as_ref() else {
            return false;
        };
        let Some(pc_space) = pc.get_space() else {
            return false;
        };
        let Some(storage_space) = source.address.get_space() else {
            return false;
        };
        let key = (
            pc_space.get_index(),
            pc.get_offset(),
            storage_space.get_index(),
        );
        denied.get(&key).is_some_and(|ranges| {
            ranges.iter().any(|(offset, size)| {
                *offset as u128 <= source.address.get_offset() as u128
                    && source.address.get_offset() as u128 + source.size as u128
                        <= *offset as u128 + *size as u128
            })
        })
    }

    pub(crate) fn kuna_rekey_storage_sources(
        &mut self,
        original: VarnodeId,
        destination: VarnodeId,
    ) {
        if original != destination {
            if let Some(size) = self.kuna_call_transport_projections.remove(&original) {
                self.kuna_mark_call_transport_projection(destination, size);
            }
            if self.kuna_call_transport.remove(&original)
                && self
                    .vbank
                    .get(destination)
                    .and_then(|v| v.get_def())
                    .and_then(|op| self.obank.get(op))
                    .is_none_or(|op| op.code() == kuna_num::opcodes::OpCode::CPUI_COPY)
            {
                self.kuna_mark_call_transport(destination);
            }
            if let Some(sources) = self.kuna_storage_sources.remove(&original) {
                self.kuna_extend_storage_sources(destination, sources);
            }
        }
    }
    /// Borrow the PcodeOp container (C++ `obank`).
    pub fn obank(&self) -> &PcodeOpBank {
        &self.obank
    }
    /// Mutably borrow the PcodeOp container.
    pub fn obank_mut(&mut self) -> &mut PcodeOpBank {
        &mut self.obank
    }

    /// Split-borrow the Varnode and PcodeOp containers **simultaneously**
    /// (the accessor `funcdata_op.cc`/`funcdata_varnode.cc` documented they need).
    ///
    /// In C++ the two banks are plain members of `Funcdata` and every method
    /// aliases them freely; the read-repointing `xref` callback (`replace_reads`)
    /// runs *inside* a `vbank` mutation yet reaches `obank`.  Rust forbids holding
    /// two `&mut` through separate `&mut self` accessors, so the
    /// `vbank.setInput`/`setDef`/`createDef` callers (`opSetOutput`,
    /// `setInputVarnode`, `newVarnodeOut`/`newUniqueOut`) split-borrow here and
    /// build [`replace_reads_thunk`](Funcdata::replace_reads_thunk) over the `obank`
    /// half while mutating the `vbank` half.
    ///
    /// `pub(crate)` so only the funcdata_op/funcdata_varnode ports reach it.
    pub(crate) fn banks_mut(&mut self) -> (&mut VarnodeBank, &mut PcodeOpBank) {
        // Disjoint borrows of two distinct fields: the borrow checker accepts
        // this single split, where two separate `&mut self` accessors would not.
        (&mut self.vbank, &mut self.obank)
    }
    /// Get the total number of Varnodes (C++ `numVarnodes`).
    pub fn num_varnodes(&self) -> int4 {
        self.vbank.num_varnodes()
    }

    /// (kuna `coverage`) The bytes of every instruction the flow decoded for
    /// this function, delay slots included: engine byte offsets, half-open,
    /// ascending and joined where they touch. Empty before the flow runs.
    pub fn flow_ranges(&self) -> &[(u64, u64)] {
        &self.kuna_flow_ranges
    }

    /// (kuna `flowgraph`) The instruction-level control-flow graph of the flow
    /// that built this function's IR, in engine byte offsets, or `None` before
    /// the flow runs, on a thread that keeps no graphs
    /// ([`crate::kuna_flowgraph::keep`]), and for a flow that cannot be read as
    /// instructions
    /// ([`crate::kuna_flowgraph`]).
    pub fn flow_graph(&self) -> Option<&std::sync::Arc<crate::kuna_flowgraph::FlowGraph>> {
        self.kuna_flow_graph.as_ref()
    }

    /// Get the basic blocks container (C++ `getBasicBlocks`).
    pub fn bblocks_ref(&self) -> &BlockGraph {
        &self.bblocks
    }
    /// Mutably borrow the basic blocks container.
    pub fn bblocks_mut(&mut self) -> &mut BlockGraph {
        self.store_paths.get_mut().clear();
        self.affecting_ops_changed();
        &mut self.bblocks
    }
    /// Get the control-flow structuring hierarchy (C++ `getStructure`).
    pub fn sblocks_ref(&self) -> &BlockGraph {
        &self.sblocks
    }
    /// Mutably borrow the structuring hierarchy.
    pub fn sblocks_mut(&mut self) -> &mut BlockGraph {
        &mut self.sblocks
    }

    /// The root graph node of `bblocks` (the C++ `bblocks` *is* this graph; its
    /// `list` holds the basic blocks).
    fn bblocks_root(&self) -> BlockId {
        self.bblocks.root.expect("Funcdata: bblocks root not constructed (internal invariant)")
    }
    /// Number of basic blocks (C++ `bblocks.getSize()`).
    pub fn bblocks_get_size(&self) -> int4 {
        let root = self.bblocks_root();
        self.bblocks.block(root).get_size()
    }
    /// The i-th basic block (C++ `bblocks.getBlock(i)`).
    pub fn bblocks_get_block(&self, i: int4) -> BlockId {
        let root = self.bblocks_root();
        self.bblocks.block(root).get_block(i)
    }
    /// The starting code address of a basic block (C++ `FlowBlock::getStart`).
    /// Used to place a forced-input extension op at the function entry block.
    pub fn bblocks_block_start(&self, bl: BlockId) -> Address {
        crate::block::block_get_start(&self.bblocks.arena, bl)
    }
    /// The root graph node of `sblocks`.
    pub(crate) fn sblocks_root(&self) -> BlockId {
        self.sblocks.root.expect("Funcdata: sblocks root not constructed (internal invariant)")
    }
    /// Number of structured blocks (C++ `sblocks.getSize()`).
    pub fn sblocks_get_size(&self) -> int4 {
        let root = self.sblocks_root();
        self.sblocks.block(root).get_size()
    }

    /// (kuna) Tally the `quality` goto-count structure-quality metric over the
    /// structured tree (C++ `IfcKunaQuality`).  Pub wrapper over the private
    /// `sblocks_root` so the console command can read the metric.
    pub fn kuna_quality_counts(&self) -> crate::block::KunaQualityCounts {
        let mut counts = crate::block::KunaQualityCounts::default();
        let root = self.sblocks_root();
        self.sblocks.kuna_count_quality(root, &mut counts);
        counts
    }

    /// Seed `sblocks` with a `BlockCopy` mirror of every `bblocks` basic block
    /// (the first half of C++ `ActionBlockStructure::apply`, blockaction.cc:2170 —
    /// `graph.buildCopy(data.getBasicBlocks())`).  Borrows `sblocks` mutably and
    /// `bblocks` immutably at once (distinct fields) so the cross-arena
    /// [`BlockGraph::build_copy_from`] can mirror the topology.  The
    /// [`CollapseStructure`](crate::blockaction::CollapseStructure) engine then
    /// runs over the seeded `sblocks` (driven by `ActionBlockStructure`).
    pub(crate) fn seed_sblocks_copy(&mut self) {
        let sroot = self.sblocks.root.expect("sblocks root");
        let broot = self.bblocks.root.expect("bblocks root");
        // C++ `buildCopy` writes `(*iter)->copymap = copyblock` back into each
        // SOURCE basic block (block.cc:1938).  The cross-arena port returns the
        // src(bblocks)->dst(sblocks BlockCopy) map; apply it here.
        let copymap = self.sblocks.build_copy_from(sroot, &self.bblocks, broot);
        for (src, dst) in copymap {
            self.bblocks.set_copy_map(src, Some(dst));
        }
    }

    /// (kuna) Discard a partially-structured `sblocks` graph and rebuild a fresh
    /// `BlockCopy` mirror of `bblocks`.  Used only by the region-based structurer
    /// fallback (`option regionstructure`): when the region structurer cannot
    /// collapse the graph to a single root it leaves `sblocks` half-structured, so
    /// this resets it to a clean seed before `CollapseStructure` runs.  Replaces
    /// `sblocks` with a fresh empty `BlockGraph` (the half-structured arena is
    /// dropped) and re-runs [`seed_sblocks_copy`](Self::seed_sblocks_copy).
    pub(crate) fn reseed_sblocks_copy(&mut self) {
        let mut sb = BlockGraph::new();
        let sroot = sb.arena.insert(FlowBlock::new_kind(BlockKind::Graph));
        sb.root = Some(sroot);
        self.sblocks = sb;
        self.seed_sblocks_copy();
    }

    // -----------------------------------------------------------------------
    // Jump-table identity (W4 contents seamed out)
    // -----------------------------------------------------------------------

    /// Get the number of jump-tables for \b this function (C++ `numJumpTables`).
    pub fn num_jump_tables(&self) -> int4 {
        self.jumpvec.len() as int4
    }
    /// Get the i-th jump-table (C++ `getJumpTable`).
    pub fn get_jump_table(&self, i: int4) -> &crate::jumptable::JumpTable {
        &self.jumpvec[i as usize]
    }
    /// Mutable access to the i-th jump-table.
    pub fn get_jump_table_mut(&mut self, i: int4) -> &mut crate::jumptable::JumpTable {
        &mut self.jumpvec[i as usize]
    }
    /// Mutable access to the jump-table vector (for the recovery chain and the
    /// `clear_jump_tables`/`structure_reset` sweeps).
    pub(crate) fn jumpvec_mut(&mut self) -> &mut Vec<crate::jumptable::JumpTable> {
        &mut self.jumpvec
    }
    /// Immutable slice of the jump-table vector (recovery-chain read accessor).
    pub(crate) fn jumpvec_slice(&self) -> &[crate::jumptable::JumpTable] {
        &self.jumpvec
    }

    // -----------------------------------------------------------------------
    // VarnodeBank callbacks (the seam varnode.rs documented)
    // -----------------------------------------------------------------------

    /// Build the `replace_reads` callback `VarnodeBank::xref` invokes when it
    /// unifies a fresh varnode with an existing equivalent free varnode.
    ///
    /// In the C++ this is the inline read-repointing inside `xref` (a
    /// `totalReplace` of `oldvn` by `newvn`): for every op reading `oldvn`,
    /// repoint that input slot to `newvn` and add the op to `newvn`'s descend
    /// list.  Because it runs *inside* a `&mut VarnodeBank` borrow it cannot also
    /// borrow `self.obank`; the closure therefore captures `&mut self.obank`
    /// only and is handed the bank as its first argument, exactly as
    /// [`crate::varnode::ReplaceReads`] is typed.
    ///
    /// STUB(W3-op): the op-side read iteration/repointing is the funcdata_op
    /// wave's; this method establishes the closure shape and where it captures.
    /// Until funcdata_op ports `opSetInput`, the bodies that *call* `xref`
    /// (`setInputVarnode`, `opSetOutput`) live in funcdata_op; this thunk is the
    /// surface they use, declared here so they need no seam edit.
    pub fn replace_reads_thunk(obank: &mut PcodeOpBank) -> impl FnMut(&mut VarnodeBank, VarnodeId, VarnodeId) -> KunaResult<()> + '_ {
        move |bank: &mut VarnodeBank, oldvn: VarnodeId, newvn: VarnodeId| -> KunaResult<()> {
            // C++ `VarnodeBank::replace` (varnode.cc:1351).
            // C++ walks oldvn's descend list (one entry per op-read of oldvn) and,
            // for each non-skipped entry, severs *that one* link, repoints the
            // single slot getSlot finds, and adds the op to newvn's descend.
            //
            // Iterate a snapshot in descend (push_back) order since we mutate the
            // list; mirror the `iter++` cursor by erasing exactly the visited link
            // (not a blanket destroy) so the self-def skip leaves oldvn's link to
            // that op intact, just as C++ does.
            let readers: Vec<OpId> = bank
                .get(oldvn)
                .map(|vn| vn.descend_iter().collect())
                .unwrap_or_default();
            for op in readers {
                // An op cannot be an input to its own definition; leave its slot
                // reading oldvn and leave oldvn's descend link to it untouched.
                if obank.get(op).and_then(|o| o.get_out()) == Some(newvn) {
                    continue;
                }
                // The first slot reading oldvn; this descend entry corresponds to
                // exactly that read.  (-1 only if a prior entry for the same op
                // already consumed the read, leaving none — then there is no slot
                // to repoint and no link to sever.)
                let i = obank.get(op).map(|o| o.get_slot(oldvn)).unwrap_or(-1);
                if i < 0 {
                    continue;
                }
                // Sever just this one link.
                bank.erase_descend(oldvn, op);
                bank.add_descend(newvn, op)?;
                if let Some(o) = obank.get_mut(op) {
                    o.set_input(Some(newvn), i);
                    // Slot 0 is the new CSE root already bumped by add_descend;
                    // a non-root slot change alters the hash but not membership.
                    if i != 0 {
                        if let Some(vn0) = o.get_in(0) {
                            bank.bump_dirty_gen(vn0);
                        }
                    }
                }
            }
            Ok(())
        }
    }

    /// Map an `OpId` to its `(getAddr, getTime)` for `VarnodeBank::find`
    /// (the def-op address/time confirmation, C++ inline in `find`).
    pub fn def_addr_time(&self, op: OpId) -> (Address, uintm) {
        let o = self.obank.get(op).expect("def_addr_time: stale op (internal invariant)");
        (o.get_addr().clone(), o.get_time())
    }

    /// The point at which a Varnode first comes into scope (C++
    /// `Varnode::getUsePoint`, `varnode.cc:715`): the def-op's address if written,
    /// else `fd.getAddress() + -1`.  Used as the `usepoint` of a
    /// `queryProperties` look-up.
    ///
    /// Consumed by [`Funcdata::set_varnode_properties`] as the `usepoint` of the
    /// global `queryProperties` look-up, and by `linkSymbol`'s
    /// `query_container_for_link` (the local-scope usepoint-scoped Symbol query).
    pub(crate) fn vn_use_point(&self, vn: VarnodeId) -> Address {
        let v = self.vbank().get(vn).expect("vn_use_point: stale vn");
        if v.is_written() {
            if let Some(op) = v.get_def() {
                return self.obank().get(op).expect("vn_use_point: stale def").get_addr().clone();
            }
        }
        // fd.getAddress()+-1
        &self.get_address().clone() + -1
    }

    /// Identity of the smallest containing local SymbolEntry for a Varnode — the
    /// kuna analog of C++ `Varnode::getSymbolEntry()` (the `mapentry` pointer).
    ///
    /// Re-derives the entry with the same containment query `linkSymbol` uses
    /// (`localmap->findContainer(addr, 1, vn->getUsePoint())`) and keys it by
    /// `(SymbolId, entry-base-offset, entry-size)`.  Returns `None` when the
    /// Varnode is not mapped into the local scope (no containing entry).  Used by
    /// `RulePieceStructure`/`PieceNode::isLeaf` to compare two Varnodes' entries.
    pub(crate) fn vn_container_entry_key(
        &self,
        vn: VarnodeId,
    ) -> Option<(crate::database::SymbolId, kuna_base::types::uintb, int4)> {
        let usepoint = self.vn_use_point(vn);
        let addr = self.vbank().get(vn)?.get_addr().clone();
        self.get_scope_local()?.container_entry_key(&addr, &usepoint)
    }

    /// Seed unmapped Varnodes with symbol flags, isolated local type locks and
    /// exact global types, preserving existing mapped properties. In high-level mode, create
    /// a missing cover and mark its HighVariable cover dirty when necessary.
    /// (C++ `Funcdata::setVarnodeProperties`, `funcdata_varnode.cc:25`).
    pub fn set_varnode_properties(&mut self, vn: VarnodeId) {
        // An already-mapped Varnode keeps its flags.
        let already_mapped = match self.vbank().get(vn) {
            Some(v) => v.is_mapped(),
            None => return,
        };
        if !already_mapped {
            // Both halves of the C++ walk are now wired: the LOCAL symbol-map half
            // (recovered stack locals, via `ScopeLocal::query_properties`) and the
            // GLOBAL half — the parent-scope reach that paints a global-mapped RAM
            // store `mapped | addrtied | persist` (+ `readonly`/`volatile`), the
            // `GlobalQuery` snapshot wired onto `glb`.  For a register / unique
            // address both queries return 0, so such Varnodes are untouched, exactly
            // as the C++ local-then-global walk leaves them with `vflags == 0`.
            //
            // Marking `addrtied`/`persist` here is the keystone the merge + naming
            // seams need: `Merge::mergeTestSpeculative` (merge.cc:226-233) refuses to
            // speculatively merge `persist`/`addrtied` highs, so two distinct global
            // stores of the same data-type (`globalfree`/`globaloct`) stay in
            // separate HighVariables instead of collapsing into one; and the global
            // store's HighVariable reports `addrtied`/`persist` so it carries its
            // global Symbol name in `ActionNameVars` rather than a `dat_`/`Unique`.
            let usepoint = self.vn_use_point(vn);
            let (addr, size) = match self.vbank().get(vn) {
                Some(v) => (v.get_addr().clone(), v.get_size()),
                None => return,
            };
            use crate::varnode::varnode_flags;
            // The LOCAL-scope half of `setVarnodeProperties` (funcdata_varnode.cc:30).
            // A `map addr`/restructure-mapped stack range returns `mapped|addrtied`
            // here, so a Varnode freshly created at a mapped stack address (e.g. a
            // per-byte COPY output split out of a wide stack COPY by `RuleSplitCopy`
            // in the cleanup pool, just before `RuleStringCopy`) is marked
            // address-tied — the keystone `RuleStringCopy::applyOp`'s
            // `outvn->isAddrTied()` guard reads.  OR'd with the global half below.
            let mut vflags = self.query_local_properties(&addr, size, &usepoint);
            vflags |= self.get_arch().query_global_properties(&addr, size, &usepoint);
            if vflags != 0 {
                // typelock is set by `updateType`, never here.  These flags
                // (`mapped|addrtied|persist`, plus any `readonly`/`volatile`) are
                // what survival + merge + naming read.
                if let Some(v) = self.vbank_mut().get_mut(vn) {
                    v.set_flags_pub(vflags & !varnode_flags::typelock);
                }
            }
            let local_type = self.get_scope_local().filter(|lm| lm.has_isolated_symbols())
                .and_then(|lm| {
                    let entry = lm.query_container_for_link(&addr, &usepoint)?;
                    if !entry.is_isolated { return None; }
                    self.get_arch().types()
                        .and_then(|types| lm.build_localtype_seed_at(&addr, size, &usepoint, types))
                });
            if let Some(dt) = local_type {
                if let Some(v) = self.vbank_mut().get_mut(vn) {
                    v.update_type_locked(dt, true, true);
                }
            }
            // C++ `Varnode::setSymbolProperties` (varnode.cc:429) -> `entry->updateType`
            // (database.cc:136): a type-locked covering Symbol forces its
            // `getSizedType` onto the Varnode via `updateType(dt, lock=true,
            // override=true)`.  This is the type-force half of the global query that
            // the prior flag-only stand-in deferred: it seeds `ActionInferTypes` from
            // the mapped global's data-type (e.g. `octint4` for `globaloct`), so the
            // forced display format propagates through the store's COPY to the stored
            // constant (`globaloct = 05555`). Ordinary recovered local types
            // remain the inference/naming wave's seam.
            if let Some((symtype, off)) =
                self.get_arch().sized_type_for_global_varnode(&addr, size, &usepoint)
            {
                // The exact type piece against the shared TypeFactory; null (no
                // exact piece) leaves the Varnode untyped, as C++ `getSizedType`
                // returning NULL skips the `updateType`.
                let dt = self
                    .get_arch()
                    .types()
                    .and_then(|t| t.get_exact_piece(symtype, off, size).ok().flatten());
                if let Some(dt) = dt {
                    if let Some(v) = self.vbank_mut().get_mut(vn) {
                        v.update_type_locked(dt, true, true);
                    }
                }
            }
        }
        self.ensure_varnode_cover(vn);
    }

    /// The cover half of [`set_varnode_properties`](Funcdata::set_varnode_properties):
    /// allocate `vn`'s cover once high-level analysis is on.
    pub(crate) fn ensure_varnode_cover(&mut self, vn: VarnodeId) {
        // C++ `if (vn->cover == 0) { if (isHighOn()) vn->calcCover(); }`
        // (funcdata_varnode.cc:42).  This ALLOCATES the Varnode's Cover object (and
        // sets `coverdirty`) the first time `setVarnodeProperties` runs on a
        // covered, high-enabled Varnode — for example the fresh `newUnique` output
        // of a `Merge::allocateCopyTrim` COPY, which `opSetOutput` routes through
        // here right after `setDef` marks it written.  Without this, the trim
        // COPY's `cover` field stays `None`; the lazy `Varnode::updateCover`
        // (`update_varnode_cover`) only rebuilds a cover it can clone out (i.e. a
        // `Some(_)`), so a `None` cover never gets rebuilt and the Varnode
        // contributes an EMPTY cover to its HighVariable.  That fragments a
        // register's merged high (the loop-counter phi-temps lose their back-edge
        // span), letting an unrelated same-typed value speculatively merge into it
        // — the gh1276 / gh9218 cover-fragmentation bug.  (kuna fix)
        let needs_calc = match self.vbank().get(vn) {
            Some(v) => v.cover().is_none(),
            None => return,
        };
        if needs_calc && self.is_high_on() {
            if let Some(v) = self.vbank_mut().get_mut(vn) {
                v.calc_cover();
            }
            // C++ `Varnode::calcCover` sets `coverdirty` through `setFlags`, which
            // forwards the bit to `high->coverDirty()` (varnode.cc:371-380).  In the
            // arena model `Varnode::set_flags` cannot reach `high_bank`, so the
            // forward happens here: without it the freshly re-allocated (empty)
            // Cover sits inside a HighVariable that still reads clean, so
            // `HighIntersectTest::updateHigh` skips the rebuild and the member
            // contributes nothing to the intersection test.
            let realloced = self.vbank().get(vn).map(|v| v.cover().is_some()).unwrap_or(false);
            if realloced {
                if let Some(h) = self.vbank().get(vn).and_then(|v| v.get_high()) {
                    self.high_bank_mut().cover_dirty(h);
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Basic-block op-list manipulation (cross-arena; the seam opInsert* needs)
    // -----------------------------------------------------------------------
    //
    // These reproduce `BlockBasic::insert`/`removeOp`/`setOrder` (block.cc) but
    // live on `Funcdata` because they touch both the op arena (the per-op basic
    // links + order) and the block arena (the BasicData head/tail/len).  The op
    // membership links are the third intrusive list of ADR 0001.

    pub(crate) fn affecting_ops_revision(&self) -> u64 {
        self.affecting_ops_revision
    }

    pub(crate) fn affecting_ops_changed(&mut self) {
        self.affecting_ops_revision = self.affecting_ops_revision.wrapping_add(1);
    }

    pub(crate) fn op_is_call_or_store(&self, op: OpId) -> bool {
        self.obank.get(op).is_some_and(|o| {
            o.is_call() || o.get_opcode().is_some_and(|t| t.get_opcode() == OpCode::CPUI_STORE)
        })
    }

    /// First op in basic block `bl` (C++ `BlockBasic::beginOp()` front /
    /// `firstOp`), `None` when empty.
    pub fn bb_op_head(&self, bl: BlockId) -> Option<OpId> {
        match self.bblocks.block(bl).kind() {
            BlockKind::Basic(b) => b.op_head,
            _ => None,
        }
    }
    /// Last op in basic block `bl` (C++ `BlockBasic::lastOp`), `None` when empty.
    pub fn bb_op_tail(&self, bl: BlockId) -> Option<OpId> {
        match self.bblocks.block(bl).kind() {
            BlockKind::Basic(b) => b.op_tail,
            _ => None,
        }
    }
    /// The op following `op` in its basic block's intrusive op list (C++
    /// `++iter` over `bb->beginOp()`), `None` at the end of the block.  The
    /// printer's `emitBlockBasic` walks the block ops with this.
    pub fn bb_op_next(&self, op: OpId) -> Option<OpId> {
        self.obank.get(op).and_then(|o| o.basic_neighbours().1)
    }
    /// Number of ops in basic block `bl` (C++ `op.size()`).
    pub fn bb_op_len(&self, bl: BlockId) -> usize {
        match self.bblocks.block(bl).kind() {
            BlockKind::Basic(b) => b.op_len,
            _ => 0,
        }
    }
    /// Return \b true if basic block `bl` contains no operations (C++ `emptyOp`).
    pub fn bb_empty_op(&self, bl: BlockId) -> bool {
        self.bb_op_len(bl) == 0
    }

    /// Mutable access to a block's [`BasicData`] (panics if `bl` is not basic).
    fn basic_data_mut(&mut self, bl: BlockId) -> &mut BasicData {
        match self.bblocks.block_mut(bl).kind_mut() {
            BlockKind::Basic(b) => b,
            _ => panic!("Funcdata: expected BlockBasic (internal invariant)"),
        }
    }

    /// Insert `op` into basic block `bl` immediately before `before` (or at the
    /// end if `before` is `None`), assigning the SeqNum order index.
    ///
    /// C++ `BlockBasic::insert` (`block.cc:2262`): set the
    /// op's parent, splice it onto the per-op intrusive basic-block list before
    /// `before`, then compute `ordbefore`/`ordafter` from neighbours and either
    /// set an overflow-safe midpoint, extend a run of INDIRECT guards by one
    /// order, or recompute the whole order. An append that
    /// finds no room renumbers into the lower half of the order space, and an
    /// append that makes a block 256 ops or longer takes a gap that shrinks with
    /// the block's length, so each renumbering leaves room for as many appends as
    /// the block already holds and building a block stays linear in its ops.
    /// The BRANCHIND `f_switch_out` mark is applied via the block flags.
    pub fn bb_insert_op(&mut self, op: OpId, bl: BlockId, before: Option<OpId>) {
        if self.op_is_call_or_store(op) {
            self.affecting_ops_changed();
        }
        self.obank.get_mut(op).expect("bb_insert_op: stale op").set_parent(Some(bl));

        // Determine the predecessor `prev` of the insertion point.  Inserting
        // before `before` means `prev = before->basic_prev`; before == None
        // (end) means `prev = tail`.
        let prev: Option<OpId> = match before {
            Some(b) => self.obank.get(b).expect("bb_insert_op: stale before").basic_neighbours().0,
            None => self.bb_op_tail(bl),
        };

        // Splice `op` between `prev` and `before`.
        self.op_set_basic_prev(op, prev);
        self.op_set_basic_next(op, before);
        match prev {
            Some(p) => self.op_set_basic_next(p, Some(op)),
            None => self.basic_data_mut(bl).op_head = Some(op),
        }
        match before {
            Some(b) => self.op_set_basic_prev(b, Some(op)),
            None => self.basic_data_mut(bl).op_tail = Some(op),
        }
        self.basic_data_mut(bl).op_len += 1;

        // ordbefore: if newiter == op.begin() => 2 (minimum possible) else the
        // order of the preceding op.
        let ordbefore: uintm = match prev {
            None => 2,
            Some(p) => self.obank.get(p).expect("bb_insert_op").get_seq_num().get_order(),
        };
        // ordafter: if iter == op.end() => ordbefore + 0x1000000 (clamped to ~0
        // on overflow) else the order of the op we inserted before.
        let ordafter: uintm = match before {
            None => {
                let gap = (uintm::MAX / self.bb_op_len(bl) as uintm).min(0x1000000);
                let oa = ordbefore.wadd(gap);
                if oa <= ordbefore {
                    uintm::MAX
                } else {
                    oa
                }
            }
            Some(b) => self.obank.get(b).expect("bb_insert_op").get_seq_num().get_order(),
        };
        if ordafter.wsub(ordbefore) <= 1 {
            let span = if before.is_none() { uintm::MAX / 2 } else { uintm::MAX };
            self.bb_set_order_within(bl, span);
        } else {
            // Heritage prepends MULTIEQUALs and places INDIRECTs before the
            // same effect. After the first midpoint, use one slot per marker.
            let opcode = |id| {
                self.obank.get(id).and_then(|o| o.get_opcode()).map(|t| t.get_opcode())
            };
            let order = match (prev, before) {
                (None, Some(next)) if opcode(op) == Some(OpCode::CPUI_MULTIEQUAL)
                    && opcode(next) == Some(OpCode::CPUI_MULTIEQUAL) => ordafter.wsub(1),
                (Some(last), Some(_)) if opcode(op) == Some(OpCode::CPUI_INDIRECT)
                    && opcode(last) == Some(OpCode::CPUI_INDIRECT) => ordbefore.wadd(1),
                _ => ordbefore.wadd(ordafter.wsub(ordbefore) / 2),
            };
            self.obank.get_mut(op).expect("bb_insert_op").set_order(order);
        }

        if self.obank.get(op).expect("bb_insert_op").is_branch()
            && self.obank.get(op).expect("bb_insert_op").code()
                == kuna_num::opcodes::OpCode::CPUI_BRANCHIND
        {
            self.bblocks.block_mut(bl).set_flag(block_flags::f_switch_out);
        }
    }

    /// Remove `op` from its basic block `bl` (C++ `BlockBasic::removeOp`,
    /// `block.cc:2296`).  `op` \e must be in `bl`.  Clears the op's parent and
    /// splices it out of the per-op intrusive list, fixing head/tail/len.
    pub fn bb_remove_op(&mut self, bl: BlockId, op: OpId) {
        if self.op_is_call_or_store(op) {
            self.affecting_ops_changed();
        }
        self.obank.get_mut(op).expect("bb_remove_op: stale op").set_parent(None);
        let (prev, next) = self.obank.get(op).expect("bb_remove_op").basic_neighbours();
        match prev {
            Some(p) => self.op_set_basic_next(p, next),
            None => self.basic_data_mut(bl).op_head = next,
        }
        match next {
            Some(n) => self.op_set_basic_prev(n, prev),
            None => self.basic_data_mut(bl).op_tail = prev,
        }
        // Detach the removed op's own links.
        self.op_set_basic_prev(op, None);
        self.op_set_basic_next(op, None);
        let len = self.bb_op_len(bl);
        self.basic_data_mut(bl).op_len = len - 1;
    }

    /// Recompute the SeqNum order field for every op in basic block `bl`
    /// (C++ `BlockBasic::setOrder`, `block.cc:2686`).
    ///
    /// `step = (~0 / op.size()) - 1`; each op gets `count += step`.
    pub fn bb_set_order(&mut self, bl: BlockId) {
        self.bb_set_order_within(bl, uintm::MAX);
    }

    /// Spread the orders of `bl`'s ops evenly over `[0, span]`.  Cover points
    /// cache these orders, so the covers of every Varnode the block reads or
    /// writes (and their HighVariables) are marked dirty for a rebuild.
    fn bb_set_order_within(&mut self, bl: BlockId, span: uintm) {
        self.affecting_ops_changed();
        let n = self.bb_op_len(bl);
        if n == 0 {
            return;
        }
        let step = (span / n as uintm).wsub(1);
        let mut count: uintm = 0;
        let mut cur = self.bb_op_head(bl);
        while let Some(op) = cur {
            count = count.wadd(step);
            self.obank.get_mut(op).expect("bb_set_order").set_order(count);
            cur = self.obank.get(op).expect("bb_set_order").basic_neighbours().1;
        }
        let mut cur = self.bb_op_head(bl);
        while let Some(op) = cur {
            let operation = self.obank.get(op).expect("bb_set_order");
            cur = operation.basic_neighbours().1;
            let mut vns: smallvec::SmallVec<[VarnodeId; 4]> = smallvec::SmallVec::new();
            if let Some(out) = operation.get_out() {
                vns.push(out);
            }
            for i in 0..operation.num_input() {
                if let Some(vn) = operation.get_in(i) {
                    vns.push(vn);
                }
            }
            for vn in vns {
                let marked = self.vbank.get(vn).is_none_or(|v| v.is_cover_dirty_flag() && v.get_high().is_none());
                if !marked {
                    crate::p6_variables::merge::MergeContext::vn_set_cover_dirty(self, vn);
                }
            }
        }
    }

    /// Iterate the ops of basic block `bl` in list order (head..tail).
    pub fn bb_ops(&self, bl: BlockId) -> Vec<OpId> {
        let mut out = Vec::with_capacity(self.bb_op_len(bl));
        let mut cur = self.bb_op_head(bl);
        while let Some(op) = cur {
            out.push(op);
            cur = self.obank.get(op).expect("bb_ops").basic_neighbours().1;
        }
        out
    }

    /// C++ `BlockBasic::noInterveningStatement` (`block.cc`): \b true if the block
    /// contains no statement that would have to be emitted before a switch is
    /// reached — i.e. every op is a marker/branch, a side-effect-free COPY/SUBPIECE,
    /// or its output is used only within this block (so folding the guard branch
    /// directly into the switch does not strand a visible statement).
    pub fn block_no_intervening_statement(&self, bl: BlockId) -> bool {
        use crate::op::pcodeop_flags;
        for bop in self.bb_ops(bl) {
            let o = match self.obank().get(bop) {
                Some(o) => o,
                None => continue,
            };
            if o.is_marker() {
                continue;
            }
            if o.is_branch() {
                continue;
            }
            if o.get_eval_type() == pcodeop_flags::special {
                if o.is_call() {
                    return false;
                }
                let opc = o.code();
                if opc == OpCode::CPUI_STORE || opc == OpCode::CPUI_NEW {
                    return false;
                }
            } else {
                let opc = o.code();
                if opc == OpCode::CPUI_COPY || opc == OpCode::CPUI_SUBPIECE {
                    continue;
                }
            }
            let outvn = match o.get_out() {
                Some(v) => v,
                None => continue,
            };
            if self.vbank().get(outvn).map(|v| v.is_addr_tied()).unwrap_or(false) {
                return false;
            }
            // Every use of the output must be inside this same block.
            let descend: Vec<OpId> =
                self.vbank().get(outvn).map(|v| v.descend_iter().collect()).unwrap_or_default();
            for dop in descend {
                if self.obank().get(dop).and_then(|d| d.get_parent()) != Some(bl) {
                    return false;
                }
            }
        }
        true
    }

    // Thin op-link setters so bb_* helpers don't repeatedly unwrap.
    fn op_set_basic_prev(&mut self, op: OpId, v: Option<OpId>) {
        self.obank.get_mut(op).expect("op_set_basic_prev: stale op").set_basic_prev(v);
    }
    fn op_set_basic_next(&mut self, op: OpId, v: Option<OpId>) {
        self.obank.get_mut(op).expect("op_set_basic_next: stale op").set_basic_next(v);
    }

    // -----------------------------------------------------------------------
    // clear / printRaw (W3-portable / seam-noted)
    // -----------------------------------------------------------------------

    /// The caller-local PPC32 import calls this entry's flow applied.
    pub fn ppc32_import_calls(&self) -> impl Iterator<Item = &crate::kuna_ppc32piccalls::CallBinding> {
        self.ppc32_pic_calls.values()
    }

    /// Clear everything associated with decompilation analysis
    /// (C++ `Funcdata::clear`, `funcdata.cc:84`).
    ///
    /// Like upstream, the local scope keeps only the symbols the function was
    /// given (type-locked, equates, asserted identities) and the prototype only
    /// its locked parts, so a restarted analysis starts where a fresh decompile
    /// does. The W3 IR clears (`clearBlocks`, `obank.clear`, `vbank.clear`) and
    /// the flag/index reset are faithful. Buffered comments survive; the
    /// restart drive drops the warnings (`refollow_flow`) and the prototype
    /// store the analysis attached (`run_pipeline`). What the passes of one
    /// analysis carry to each other (frame slots and records, latch joins, the
    /// type plateau, return notes for callers) goes too; what the drive seeded
    /// before the first pass stays, and so does pending native-SP interest
    /// (`stackalloc`) until a later pass re-proves or withdraws it.
    pub fn clear(&mut self) {
        self.kuna_atomic_xadds.clear();
        self.kuna_tailmerge_dropped.clear();
        self.kuna_tailmerge_calls.clear();
        self.ppc32_pic_calls.clear();
        self.kuna_reclaimed_args.clear();
        self.kuna_kept_registers.clear();
        self.kuna_noreturn_notes.clear();
        self.kuna_regnarrow_runs = 0;
        self.kuna_regnarrow_values.clear();
        self.kuna_regnarrow_failed.clear();
        self.kuna_regsigned_values.clear();

        self.kuna_call_mechanisms = Default::default();
        self.kuna_entry_values.clear();
        self.open_dispatch_returns.clear();
        self.kuna_fpu_trunc_views.clear();
        self.kuna_thumb_links.clear();
        self.kuna_x87_empty_returns.clear();
        self.kuna_stack_scopes.clear();
        self.joined_frame_stores.clear();
        self.kuna_stack_scope_holds.clear();
        self.kuna_stack_call_sp.clear();
        self.kuna_stack_alloc_spoiled = None;
        // Keep native-SP interest across reflow until a later pass settles it.
        self.kuna_stack_alloc_settled = false;
        self.kuna_stack_alloc_notes.clear();
        *self.kuna_flag_tests = Default::default();
        self.kuna_vararg_save = false;
        self.kuna_vararg_named = None;
        self.kuna_vararg_incomplete = false;
        self.kuna_vararg_named_stack = None;
        self.kuna_vararg_layout = None;
        self.kuna_refused_args.clear();
        self.kuna_unbound_calls.clear();
        self.kuna_bound_arguments.clear();
        self.kuna_returned_members.clear();
        self.kuna_result_entry = None;
        self.kuna_home_spills.clear();
        self.kuna_dropped_frame_args.clear();
        self.kuna_locked_call_writes.clear();
        self.kuna_frame_realigns.clear();
        self.kuna_frame_bases_subtracted = false;
        self.kuna_frame_rounding_assumed.set(false);
        self.kuna_mba_rewrote = false;
        self.kuna_mba_rewrites = 0;
        self.kuna_mba_merged_copies.clear();
        self.kuna_mba_work.set(0);
        self.kuna_mba_effort.set(0);
        self.kuna_mba_round = Default::default();
        self.kuna_new_masks = Default::default();
        self.kuna_folded_reads = Default::default();
        self.kuna_frame_inherited = false;
        self.kuna_flow_ranges.clear();
        self.kuna_skip_branches.clear();
        self.kuna_structure_failure = None;
        self.kuna_flow_graph = None;
        self.kuna_guard_reads.clear();
        self.kuna_unoptimized = None;
        self.kuna_frame_pointer = false;
        self.kuna_o0returns = None;
        self.kuna_o0select = None;
        self.kuna_o0switch = None;
        self.kuna_o0jumps = None;
        self.kuna_o0gotos = None;
        // Clear the analysis-derived flags (the exact mask from funcdata.cc:88).
        self.flags &= !(funcdata_flags::highlevel_on
            | funcdata_flags::blocks_generated
            | funcdata_flags::processing_started
            | funcdata_flags::typerecovery_start
            | funcdata_flags::typerecovery_on
            | funcdata_flags::double_precis_on
            | funcdata_flags::restart_pending
            | funcdata_flags::normalization_on
            | funcdata_flags::kuna_dropped_call
            | funcdata_flags::kuna_install_probe);
        self.clean_up_index = 0;
        self.high_level_index = 0;
        self.cast_phase_index = 0;
        self.min_laned_size = self.glb.get_minimum_laned_register_size();
        self.kuna_hiddenret_vetoed.clear();
        self.kuna_condstmts_hits.clear();
        self.kuna_fatalchain_relaxed.clear();
        self.kuna_chainfold_any = false;
        self.kuna_chainfold_given_up = false;
        self.kuna_chainfold_granted = false;
        self.kuna_restart_now = false;
        self.kuna_infertypes_settled = false;
        self.kuna_headless = None;
        self.kuna_latch_joins = 0;
        self.kuna_latch_threads = 0;
        self.kuna_test_joins = 0;
        self.kuna_latch_blocks.clear();
        self.kuna_test_blocks.clear();
        self.kuna_float_bits_return = false;
        self.kuna_callret_returned.clear();
        self.frame_slots.borrow_mut().clear();
        self.stack_records.borrow_mut().clear();
        self.cast_objects.borrow_mut().clear();
        self.libc_released.borrow_mut().clear();

        // localmap->clearUnlocked(); localmap->resetLocalWindow() (funcdata.cc:95):
        // a restart re-derives every symbol the analysis recovered, as a fresh
        // decompile does, instead of finding the previous pass's symbols mapped.
        let glb = std::rc::Rc::clone(&self.glb);
        if let Some(lm) = self.localmap.as_mut() {
            let _ = lm.clear_unlocked(glb.types());
        }
        self.reset_local_window();
        // clearActiveOutput() (funcdata.cc): drop the output-trial state.
        self.clear_active_output();
        // funcp.clearUnlockedOutput() (funcdata.cc:99). Upstream's unlocked
        // inputs are symbols of the localmap; the port keeps them in the
        // prototype's own store, so they are cleared here.
        if self.funcp.has_store() {
            if let Some(types) = glb.types() {
                let _ = self.funcp.clear_unlocked_output(types);
                let _ = self.funcp.reset_size_locked_inputs(types);
            }
            self.funcp.clear_unlocked_input();
        }
        // unionMap.clear() (funcdata.cc:90): drop the union-field resolution cache.
        self.union_map.clear();
        self.stack_write_views.clear();
        self.local_stack_views = Default::default();
        self.stack_parameter_store_extents.clear();
        self.stack_objects.clear();
        self.stack_object_bound_uses.clear();
        self.stack_alias_holds = None;
        self.stack_frame_published = None;
        self.spontaneous_indirects = false;
        self.kuna_loopkeep = Default::default();
        self.carmel_empty_vector = None;
        self.kuna_assumed_modes = Default::default();
        self.callee_memory.clear();
        self.clear_blocks();
        self.obank.clear();
        self.vbank.clear();
        self.kuna_storage_sources.clear();
        self.kuna_guarded_reads = Default::default();
        self.kuna_call_transport.clear();
        self.kuna_call_transport_projections.clear();
        self.kuna_denied_storage_writes.clear();
        self.kuna_meaningful_storage_writes.clear();
        self.kuna_home_reads.clear();
        self.kuna_call_target_types.clear();
        // clearCallSpecs() (funcdata.cc:104): drop the call-spec list so a restart
        // (which re-follows flow and rebuilds qlst) does not keep stale ops.
        self.clear_call_specs();
        self.clear_jump_tables();
        // heritage.clear() (funcdata.cc:107): reset the SSA-construction state.
        self.heritage.clear();
        // covermerge.clear() tears down the HighVariable arena (the
        // `new HighVariable`s are freed); the W7 high bank is cleared here to
        // mirror that lifecycle.
        self.high_bank.clear();
        if let Some(merge) = self.covermerge.as_mut() {
            merge.clear();
        }
        // (kuna, ghidra Phase 4) The wire symbols are keyed by HighVariableId,
        // so they MUST die with the arena that issued those ids — a restart
        // would otherwise let a rebuilt high inherit another variable's symbol
        // id and hand the GUI the wrong rename target.
        self.kuna_wire_symbols.clear();
        self.kuna_wrapped_wire_storage.clear();
        self.kuna_wire_symbol_for_high.clear();
        self.kuna_directive_symbols.clear();
        // (kuna `slotptr`) The evidence names ops by SeqNum, which a rebuilt op
        // bank reissues.
        self.slot_evidence.borrow_mut().clear();
        self.kuna_callee_split_calls.clear();
        self.kuna_passthrough_claims.clear();
        self.kuna_passthrough_vararg_calls.clear();
        self.kuna_passthrough_stack_arg_calls.clear();
        self.kuna_passthrough_stub_jump = None;
        self.kuna_msvc_byval_sites.clear();
        self.kuna_readarg_vararg_calls.clear();
        self.kuna_stack_arg_stores.clear();
        self.kuna_offered_args.clear();
        self.kuna_known_float_reads.clear();
        self.kuna_passthrough_variadic = false;
        self.kuna_entry_reads = None;
        self.kuna_forwardable = None;
        self.kuna_moved_back_returns.clear();
        self.store_reach_committed.set(false);
        *self.store_reach_checks.borrow_mut() = Default::default();
        self.indexed_guard_stores.borrow_mut().clear();
        self.stack_byte_copy_ops.clear();
        self.indexed_guard_indirects.borrow_mut().clear();
        self.guard_only_seen.borrow_mut().clear();
        self.touched_seen.borrow_mut().clear();
        self.kuna_forced_return_planted.clear();
        self.kuna_float_pair_halves.clear();
        self.kuna_vfp_core_moves.clear();
        self.kuna_forced_claims.clear();
        self.kuna_zext_word = None;
        self.kuna_narrowret_reads.clear();
        self.kuna_pairs_first_low = false;
    }

    /// Set a delay/flag bit directly (test/seam helper; not a C++ method).
    /// Used by the funcdata_op/funcdata_varnode waves to set flags whose toggle
    /// is not a public setter (e.g. `blocks_generated`).
    pub fn set_flag_raw(&mut self, fl: uint4) {
        self.flags |= fl;
    }
    /// Clear a raw flag bit (companion to [`set_flag_raw`](Funcdata::set_flag_raw)).
    pub fn clear_flag_raw(&mut self, fl: uint4) {
        self.flags &= !fl;
    }
    /// Read the raw flags word (test/seam helper).
    pub fn flags_raw(&self) -> uint4 {
        self.flags
    }
}

// The funcdata_block.cc method ports live in the sibling module and add to the
// same `impl Funcdata`.  Re-export nothing here; `funcdata_block.rs` is wired by
// `lib.rs` and references `Funcdata` directly.

/// Convenience newtype the funcdata_op wave uses for the defining-op carrier the
/// VarnodeBank `set_def`/`create_def` paths take (re-exported so the parallel
/// wave needs no extra import path).
pub type DefOp = DefOpInfo;

// =============================================================================
// W7 HighVariable / Cover lifecycle wiring (STUB(W7))
// =============================================================================
//
// The C++ `Varnode::cover` rebuild (`Cover::rebuild`) and the `HighVariable`
// re-derivation walk the op/block/varnode graphs; with the ADR 0001 arenas those
// reads cross from `Funcdata`'s `vbank` into its `obank`/`bblocks`.  The
// `cover::CoverContext` / `variable::HighContext` adapters below let those ported
// algorithms reach the graph through `Funcdata`, exactly where the C++ reads it.

use crate::cover::{Cover, CoverContext, CoverPoint};
use crate::dtype::Datatype;
use crate::variable::{CompareNameView, HighContext, VarnodeTypeView, VarnodeView, VarnodeViewLoc};
use kuna_num::opcodes::OpCode;
use std::rc::Rc;

impl Funcdata {
    /// Convert a constant pointer into a `PTRSUB(spacebase, off)` (+ extra/zext/
    /// subpiece adjusters) anchored on the symbol the constant points to (C++
    /// `Funcdata::spacebaseConstant`, `funcdata.cc:358-460`).
    ///
    /// `op` is the PcodeOp referencing the constant pointer in slot `slot`;
    /// `entry` is the global Symbol being pointed (in)to (its data-type and entry
    /// address, the result of `ActionConstantPtr::isPointer`'s `queryContainer`);
    /// `rampoint` is the constant interpreted as an Address; `origval`/`origsize`
    /// are the original constant value and Varnode size.
    ///
    /// The LOAD-BEARING lines (funcdata.cc:413/417): `ptrentrytype =
    /// getTypePointerStripArray(sz, sym->getType(), wordsize)` — the STRIPPED-array
    /// pointer type — is forced onto the PTRSUB output, so `RulePtrArith` (which
    /// keys on a `TYPE_PTR` input) selects it and builds the already-correct
    /// `AddTreeState` for the 2D/3D global array.
    ///
    /// `uintb` is `u64` with wrapping ops.
    pub fn spacebase_constant(
        &mut self,
        op: OpId,
        slot: int4,
        entry: &crate::context::GlobalContainer,
        rampoint: &Address,
        origval: u64,
        origsize: int4,
    ) -> KunaResult<()> {
        use crate::dtype::TypeFactory;
        use crate::varnode::varnode_flags;
        use kuna_base::space::AddrSpace;

        let sz = rampoint.get_addr_size();
        let spaceid = rampoint.get_space().expect("spacebaseConstant: rampoint has no space").clone();
        let wordsize = spaceid.get_word_size();

        let types =
            self.get_arch().types_rc().ok_or_else(|| {
                kuna_base::error::KunaError::lowlevel("spacebaseConstant: no type factory")
            })?;
        let invalid = Address::new_invalid();
        let sb_spacebase = types.get_type_spacebase(Rc::clone(&spaceid), &invalid)?;
        let sb_type = types.get_type_pointer(sz, sb_spacebase, wordsize)?;
        // The covering Symbol's declared type.
        let entrytype = entry
            .symbol_type
            .clone()
            .ok_or_else(|| kuna_base::error::KunaError::lowlevel("spacebaseConstant: entry has no type"))?;
        let ptrentrytype =
            types.get_type_pointer_strip_array(sz, Rc::clone(&entrytype), wordsize)?;

        let extra_bytes = rampoint.get_offset().wrapping_sub(entry.entry_addr.get_offset());
        let extra = AddrSpace::byte_to_address(extra_bytes, wordsize);

        // COPY-replacement bookkeeping (funcdata.cc:370-388).  For the INT_ADD/
        // STORE/CALL/comparison cases isCopy stays false and addOp/extraOp/... are
        // freshly created below.
        let opc = self.obank().get(op).expect("spacebaseConstant: stale op").code();
        let mut add_op: Option<OpId> = None;
        let mut extra_op: Option<OpId> = None;
        let mut zext_op: Option<OpId> = None;
        let mut sub_op: Option<OpId> = None;
        let is_copy = opc == OpCode::CPUI_COPY;
        if is_copy {
            if sz < origsize {
                zext_op = Some(op);
            } else {
                // PTRSUB/ADD/SUBPIECE all take 2 parameters.
                self.obank_mut().get_mut(op).expect("spacebaseConstant: stale op").insert_input(1);
                if origsize < sz {
                    sub_op = Some(op);
                } else if extra != 0 {
                    extra_op = Some(op);
                } else {
                    add_op = Some(op);
                }
            }
        }

        let spacebase_vn = self.new_constant(sz, 0);
        {
            let v = self.vbank_mut().get_mut(spacebase_vn).expect("spacebaseConstant: spacebase vn");
            v.update_type_locked(sb_type, true, true);
            v.set_flags_pub(varnode_flags::spacebase);
        }

        let op_addr = self.obank().get(op).expect("spacebaseConstant: stale op").get_addr().clone();
        // addOp: reuse the COPY (if addOp==op) else create a fresh 2-input op.
        let add_op = match add_op {
            None => {
                let new = self.new_op(2, op_addr.clone());
                self.op_set_opcode_code(new, OpCode::CPUI_PTRSUB);
                self.new_unique_out(sz, new)?;
                self.op_insert_before(new, op);
                new
            }
            Some(existing) => {
                self.op_set_opcode_code(existing, OpCode::CPUI_PTRSUB);
                existing
            }
        };
        let mut outvn =
            self.obank().get(add_op).expect("spacebaseConstant: addOp").get_out().expect("addOp out");

        // origval - extra, all already in address units.
        let newconstoff = origval.wrapping_sub(extra);
        let newconst = self.new_constant(sz, newconstoff);
        self.vbank_mut().get_mut(newconst).expect("spacebaseConstant: newconst").set_ptr_check();
        if spaceid.is_truncated() {
            self.obank_mut().get_mut(add_op).expect("spacebaseConstant: addOp").set_ptr_flow();
        }
        self.op_set_input(add_op, spacebase_vn, 0)?;
        self.op_set_input(add_op, newconst, 1)?;

        // THE load-bearing line (updateType with the entry pointer type).
        let mut typelock = entry.is_type_locked();
        if typelock && entrytype.get_metatype() == crate::dtype::type_metatype::TYPE_UNKNOWN {
            typelock = false;
        }
        self.vbank_mut()
            .get_mut(outvn)
            .expect("spacebaseConstant: outvn")
            .update_type_locked(ptrentrytype, typelock, false);

        if extra != 0 {
            let extra_op = match extra_op {
                None => {
                    let new = self.new_op(2, op_addr.clone());
                    self.op_set_opcode_code(new, OpCode::CPUI_INT_ADD);
                    self.new_unique_out(sz, new)?;
                    self.op_insert_before(new, op);
                    new
                }
                Some(existing) => {
                    self.op_set_opcode_code(existing, OpCode::CPUI_INT_ADD);
                    existing
                }
            };
            let extconst = self.new_constant(sz, extra);
            self.vbank_mut().get_mut(extconst).expect("spacebaseConstant: extconst").set_ptr_check();
            self.op_set_input(extra_op, outvn, 0)?;
            self.op_set_input(extra_op, extconst, 1)?;
            outvn = self.obank().get(extra_op).expect("spacebaseConstant: extraOp").get_out().expect("extraOp out");
        }

        if sz < origsize {
            // Extend the smaller new constant back up to the original Varnode size.
            let zext_op = match zext_op {
                None => {
                    let new = self.new_op(1, op_addr.clone());
                    self.op_set_opcode_code(new, OpCode::CPUI_INT_ZEXT);
                    self.new_unique_out(origsize, new)?;
                    self.op_insert_before(new, op);
                    new
                }
                Some(existing) => {
                    self.op_set_opcode_code(existing, OpCode::CPUI_INT_ZEXT);
                    existing
                }
            };
            self.op_set_input(zext_op, outvn, 0)?;
            outvn = self.obank().get(zext_op).expect("spacebaseConstant: zextOp").get_out().expect("zextOp out");
        } else if origsize < sz {
            // Truncate the bigger new constant down to the original Varnode size.
            let sub_op = match sub_op {
                None => {
                    let new = self.new_op(2, op_addr.clone());
                    self.op_set_opcode_code(new, OpCode::CPUI_SUBPIECE);
                    self.new_unique_out(origsize, new)?;
                    self.op_insert_before(new, op);
                    new
                }
                Some(existing) => {
                    self.op_set_opcode_code(existing, OpCode::CPUI_SUBPIECE);
                    existing
                }
            };
            self.op_set_input(sub_op, outvn, 0)?;
            let lsb = self.new_constant(4, 0); // Take least significant piece
            self.op_set_input(sub_op, lsb, 1)?;
            outvn = self.obank().get(sub_op).expect("spacebaseConstant: subOp").get_out().expect("subOp out");
        }

        if !is_copy {
            self.op_set_input(op, outvn, slot)?;
        }
        Ok(())
    }

    /// Borrow the HighVariable arena (the W7 high-variable map).
    pub fn high_bank(&self) -> &crate::variable::HighVariableBank {
        &self.high_bank
    }
    /// Mutably borrow the HighVariable arena.
    pub fn high_bank_mut(&mut self) -> &mut crate::variable::HighVariableBank {
        &mut self.high_bank
    }

    /// C++ `Varnode::updateType(Datatype*)` (`varnode.cc:475-483`) in full,
    /// including the `high->typeDirty()` the Varnode-local
    /// [`Varnode::update_type`](crate::varnode::Varnode::update_type) cannot reach
    /// (the high lives in this arena, not on the Varnode).  Returns whether the
    /// Datatype changed.
    pub fn vn_update_type(&mut self, vn: VarnodeId, ct: std::rc::Rc<crate::dtype::Datatype>) -> bool {
        let high = self.vbank().get(vn).and_then(|v| v.get_high());
        let changed = self
            .vbank_mut()
            .get_mut(vn)
            .map(|v| v.update_type(ct))
            .unwrap_or(false);
        if changed {
            if let Some(h) = high {
                if let Some(hh) = self.high_bank_mut().get_mut(h) {
                    hh.type_dirty();
                }
            }
        }
        changed
    }

    /// C++ `Varnode::updateType(Datatype*,bool,bool)` (`varnode.cc:485-500`) with
    /// the `high->typeDirty()` the Varnode-local
    /// [`Varnode::update_type_locked`](crate::varnode::Varnode::update_type_locked)
    /// cannot reach.  Without the notification `HighVariable::update_type`
    /// returns at its first line, so `high_get_type` -- and with it the printed
    /// prototype and the merge tests that compare high types by `Rc` identity --
    /// keeps reading the stale type.  Returns whether the Datatype changed.
    pub fn vn_update_type_locked(
        &mut self,
        vn: VarnodeId,
        ct: std::rc::Rc<crate::dtype::Datatype>,
        lock: bool,
        over: bool,
    ) -> bool {
        let high = self.vbank().get(vn).and_then(|v| v.get_high());
        let changed = self
            .vbank_mut()
            .get_mut(vn)
            .map(|v| v.update_type_locked(ct, lock, over))
            .unwrap_or(false);
        if changed {
            if let Some(h) = high {
                if let Some(hh) = self.high_bank_mut().get_mut(h) {
                    hh.type_dirty();
                }
            }
        }
        changed
    }

    /// Map a `BlockId` to the block's own `getIndex()`.
    fn block_index(&self, bl: BlockId) -> int4 {
        self.bblocks.block(bl).get_index()
    }

    /// `CoverBlock::getUIndex(op)` for a real op (`cover.cc:29-49`): the SeqNum
    /// order, with the MULTIEQUAL/INDIRECT special-casing.  Returns the
    /// `(uindex, code)` pair the [`CoverPoint::Op`] caches.
    fn op_uindex_code(&self, op: OpId) -> (uintm, OpCode) {
        let o = self.obank.get(op).expect("op_uindex_code: stale op");
        let code = o.code();
        if o.is_marker() {
            if code == OpCode::CPUI_MULTIEQUAL {
                // MULTIEQUALs are considered at the very beginning (order 0).
                return (0, code);
            } else if code == OpCode::CPUI_INDIRECT {
                // INDIRECTs are at the location of the op they are indirect for.
                if let Some(in1) = o.get_in(1) {
                    if let Some(vn) = self.vbank.get(in1) {
                        let addr = vn.get_addr();
                        // getOpFromConst: the iop offset is the op's slotmap ffi key
                        let target = OpId::from(slotmap::KeyData::from_ffi(addr.get_offset()));
                        if let Some(t) = self.obank.get(target) {
                            return (t.get_seq_num().get_order(), code);
                        }
                    }
                }
                // Fall through to the default order if the iop target is gone.
            }
        }
        (o.get_seq_num().get_order(), code)
    }

    /// Build the [`CoverPoint`] for a real op (the `(block_index, point)` the
    /// Cover stores for a def/ref).
    fn op_cover_point(&self, op: OpId) -> CoverPoint {
        let (uindex, code) = self.op_uindex_code(op);
        CoverPoint::Op { uindex, multiequal: code == OpCode::CPUI_MULTIEQUAL }
    }

    // -----------------------------------------------------------------------
    // Helpers the `funcdata_merge` MergeContext bridge delegates to (the C++
    // `Merge`/`Cover`/`Varnode` reads that cross the arena boundary).
    // -----------------------------------------------------------------------

    /// `bl->getIndex()` (the bridge's `op_parent_index`/`varnode_def_point`).
    pub(crate) fn block_index_pub(&self, bl: BlockId) -> int4 {
        self.bblocks.block(bl).get_index()
    }

    /// `(block_index, CoverPoint)` of `op` for the merge cover tests.
    pub(crate) fn op_cover_point_pub(&self, op: OpId) -> CoverPoint {
        self.op_cover_point(op)
    }

    /// `((BlockBasic*)bl)->getStop()` (the MULTIEQUAL trim insert point).
    pub(crate) fn block_stop_addr(&self, bl: BlockId) -> Address {
        crate::block::block_get_stop(&self.bblocks.arena, bl)
    }

    /// C++ `Varnode::copyShadow` (`varnode.cc:996`): `a` and `b` are the same
    /// value through a COPY chain.
    pub(crate) fn varnode_copy_shadow(&self, a: VarnodeId, b: VarnodeId) -> bool {
        if a == b {
            return true;
        }
        // One step up a COPY chain: `vn`'s COPY-input, or `None` at the source.
        let copy_pred = |vn: VarnodeId| -> Option<VarnodeId> {
            let v = self.vbank.get(vn)?;
            if !v.is_written() {
                return None;
            }
            let def = v.get_def()?;
            if self.obank.get(def).map(|o| o.code())? != OpCode::CPUI_COPY {
                return None;
            }
            self.obank.get(def).and_then(|o| o.get_in(0))
        };
        // Trace `a` to the source of its COPY chain; hit `b` -> shadow.
        let mut vn = a;
        while let Some(pred) = copy_pred(vn) {
            vn = pred;
            if vn == b {
                return true;
            }
        }
        // Trace `b` to the source; the two sources matching -> shadow.
        let mut ob = b;
        while let Some(pred) = copy_pred(ob) {
            ob = pred;
            if vn == ob {
                return true;
            }
        }
        false
    }

    /// One step up `vn`'s COPY chain (`vn->getDef()->getIn(0)` when `vn` is a
    /// written COPY, or a SUBPIECE keeping every byte of its input), or `None`
    /// at the chain source.  Shared by the shadow helpers below (C++ inlines the
    /// same `while(isWritten && COPY)` walk).
    fn copy_chain_pred(&self, vn: VarnodeId) -> Option<VarnodeId> {
        let v = self.vbank.get(vn)?;
        if !v.is_written() {
            return None;
        }
        let def = self.obank.get(v.get_def()?)?;
        match def.code() {
            OpCode::CPUI_COPY => def.get_in(0),
            OpCode::CPUI_SUBPIECE => {
                let whole = def.get_in(0)?;
                let off = self.vbank.get(def.get_in(1)?)?.get_offset();
                (off == 0 && self.vbank.get(whole)?.get_size() == v.get_size()).then_some(whole)
            }
            _ => None,
        }
    }

    /// Walk `vn` to the end of its COPY chain (`while(isWritten && COPY) vn = in0`).
    fn skip_copy_chain(&self, mut vn: VarnodeId) -> VarnodeId {
        while let Some(pred) = self.copy_chain_pred(vn) {
            vn = pred;
        }
        vn
    }

    /// C++ `Varnode::findSubpieceShadow` (`varnode.cc:1025-1072`): does `vn`
    /// equal `whole` truncated by `least_byte` least-significant bytes, allowing
    /// COPY/MULTIEQUAL in the flow path (bounded recursion depth 1).  A constant
    /// `whole` wider than 8 bytes holds zero above bit 63, so a truncation of 8
    /// or more bytes reads 0 (the C++ shift is undefined there).
    fn find_subpiece_shadow(&self, vn: VarnodeId, least_byte: int4, whole: VarnodeId, recurse: int4) -> bool {
        let vn = self.skip_copy_chain(vn);
        let v = match self.vbank.get(vn) {
            Some(v) => v,
            None => return false,
        };
        if !v.is_written() {
            if v.get_addr().is_constant() {
                let whole = self.skip_copy_chain(whole);
                let wv = match self.vbank.get(whole) {
                    Some(w) => w,
                    None => return false,
                };
                if !wv.get_addr().is_constant() {
                    return false;
                }
                let off = wv.get_offset().checked_shr(least_byte as u32 * 8).unwrap_or(0)
                    & kuna_base::address::calc_mask(v.get_size());
                return off == v.get_offset();
            }
            return false;
        }
        let def = match v.get_def() {
            Some(d) => d,
            None => return false,
        };
        let opc = self.obank.get(def).map(|o| o.code()).unwrap_or(OpCode::CPUI_COPY);
        if opc == OpCode::CPUI_SUBPIECE {
            let o = self.obank.get(def).unwrap();
            let tmpvn = match o.get_in(0) {
                Some(t) => t,
                None => return false,
            };
            let off = o
                .get_in(1)
                .and_then(|c| self.vbank.get(c))
                .map(|c| c.get_offset() as int4)
                .unwrap_or(0);
            let tmp_size = self.vbank.get(tmpvn).map(|t| t.get_size()).unwrap_or(0);
            let whole_size = self.vbank.get(whole).map(|w| w.get_size()).unwrap_or(0);
            if off != least_byte || tmp_size != whole_size {
                return false;
            }
            if tmpvn == whole {
                return true;
            }
            return self.skip_copy_chain(tmpvn) == self.skip_copy_chain(whole);
        } else if opc == OpCode::CPUI_MULTIEQUAL {
            let recurse = recurse + 1;
            if recurse > 1 {
                return false; // Truncate the recursion at maximum depth
            }
            let whole = self.skip_copy_chain(whole);
            let wv = match self.vbank.get(whole) {
                Some(w) => w,
                None => return false,
            };
            if !wv.is_written() {
                return false;
            }
            let big_op = match wv.get_def() {
                Some(d) => d,
                None => return false,
            };
            if self.obank.get(big_op).map(|o| o.code()) != Some(OpCode::CPUI_MULTIEQUAL) {
                return false;
            }
            let small_op = def;
            let big_parent = self.obank.get(big_op).and_then(|o| o.get_parent());
            let small_parent = self.obank.get(small_op).and_then(|o| o.get_parent());
            if big_parent != small_parent {
                return false;
            }
            let ni = self.obank.get(small_op).map(|o| o.num_input()).unwrap_or(0);
            for i in 0..ni {
                let small_in = self.obank.get(small_op).and_then(|o| o.get_in(i));
                let big_in = self.obank.get(big_op).and_then(|o| o.get_in(i));
                match (small_in, big_in) {
                    (Some(si), Some(bi)) => {
                        if !self.find_subpiece_shadow(si, least_byte, bi, recurse) {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
            return true; // All branches were copy shadows
        }
        false
    }

    /// C++ `Varnode::findPieceShadow` (`varnode.cc:1081-1110`): is `vn` formed out
    /// of `piece` via PIECE (backtracking COPY chains and nested PIECEs), with
    /// `least_byte` least-significant bytes truncated from `vn` to reach `piece`.
    fn find_piece_shadow(&self, vn: VarnodeId, mut least_byte: int4, piece: VarnodeId) -> bool {
        let vn = self.skip_copy_chain(vn);
        let v = match self.vbank.get(vn) {
            Some(v) => v,
            None => return false,
        };
        if !v.is_written() {
            return false;
        }
        let def = match v.get_def() {
            Some(d) => d,
            None => return false,
        };
        if self.obank.get(def).map(|o| o.code()) != Some(OpCode::CPUI_PIECE) {
            return false;
        }
        // tmpvn = getIn(1) (least significant part)
        let o = self.obank.get(def).unwrap();
        let mut tmpvn = match o.get_in(1) {
            Some(t) => t,
            None => return false,
        };
        let tmp_size = self.vbank.get(tmpvn).map(|t| t.get_size()).unwrap_or(0);
        let piece_size = self.vbank.get(piece).map(|p| p.get_size()).unwrap_or(0);
        if least_byte >= tmp_size {
            least_byte -= tmp_size;
            tmpvn = match o.get_in(0) {
                Some(t) => t,
                None => return false,
            };
        } else if piece_size + least_byte > tmp_size {
            return false;
        }
        let tmp_size = self.vbank.get(tmpvn).map(|t| t.get_size()).unwrap_or(0);
        if least_byte == 0 && tmp_size == piece_size {
            if tmpvn == piece {
                return true;
            }
            return self.skip_copy_chain(tmpvn) == self.skip_copy_chain(piece);
        }
        // CPUI_PIECE input is too big, recursively search for another CPUI_PIECE
        self.find_piece_shadow(tmpvn, least_byte, piece)
    }

    /// C++ `Varnode::partialCopyShadow` (`varnode.cc:1121-1147`): does one of `a`
    /// / `b` contain the other (as a value) via a SUBPIECE or CONCAT chain at the
    /// given relative byte offset.  Used by `Merge::inflateTest` /
    /// `HighIntersectTest::blockIntersection` to allow partial-shadow overlaps.
    pub(crate) fn varnode_partial_copy_shadow(&self, a: VarnodeId, b: VarnodeId, rel_off: int4) -> bool {
        let sa = match self.vbank.get(a) {
            Some(v) => v.get_size(),
            None => return false,
        };
        let sb = match self.vbank.get(b) {
            Some(v) => v.get_size(),
            None => return false,
        };
        // Pick the smaller as `vn`, the larger as `op2` (swap rel_off when swapped).
        let (vn, op2, rel_off) = if sa < sb {
            (a, b, rel_off)
        } else if sa > sb {
            (b, a, -rel_off)
        } else {
            return false;
        };
        if rel_off < 0 {
            return false; // Not proper containment
        }
        let vn_size = self.vbank.get(vn).map(|v| v.get_size()).unwrap_or(0);
        let op2_size = self.vbank.get(op2).map(|v| v.get_size()).unwrap_or(0);
        if rel_off + vn_size > op2_size {
            return false; // Not proper containment
        }
        // C++ `bigEndian = getSpace()->isBigEndian()` reads the space of `this`
        // (the original caller `b`, BEFORE the size-driven `vn`/`op2` swap), not
        // of `vn`.  Read it from `b` to match (endianness is architecture-uniform
        // per space, so this is equivalent on a single-arch corpus, but the
        // faithful source is the caller varnode).
        let big_endian = self
            .vbank
            .get(b)
            .map(|v| v.get_space().is_big_endian())
            .unwrap_or(false);
        let least_byte = if big_endian { (op2_size - vn_size) - rel_off } else { rel_off };
        if self.find_subpiece_shadow(vn, least_byte, op2, 0) {
            return true;
        }
        if self.find_piece_shadow(op2, least_byte, vn) {
            return true;
        }
        false
    }

    /// C++ `Varnode::characterizeOverlap` (`varnode.cc:155`): 0 = no overlap,
    /// 1 = partial, 2 = identical storage range.
    pub(crate) fn varnode_characterize_overlap(&self, a: VarnodeId, b: VarnodeId) -> int4 {
        let (va, vb) = match (self.vbank.get(a), self.vbank.get(b)) {
            (Some(va), Some(vb)) => (va, vb),
            _ => return 0,
        };
        let (sa, sb) = (va.get_addr().get_space(), vb.get_addr().get_space());
        if sa.map(|s| s.get_index()) != sb.map(|s| s.get_index()) {
            return 0;
        }
        let (oa, ob) = (va.get_addr().get_offset(), vb.get_addr().get_offset());
        let (za, zb) = (va.get_size() as u64, vb.get_size() as u64);
        if oa == ob {
            if za == zb {
                2
            } else {
                1
            }
        } else if oa < ob {
            let thisright = oa + (za - 1);
            if thisright < ob {
                0
            } else {
                1
            }
        } else {
            let opright = ob + (zb - 1);
            if opright < oa {
                0
            } else {
                1
            }
        }
    }

    /// C++ `Merge::allocateCopyTrim` (`merge.cc:411`): build a COPY of `in_vn`
    /// into a fresh unique, returning the new (unattached) COPY op.
    pub(crate) fn build_copy_trim_op(
        &mut self,
        in_vn: VarnodeId,
        addr: Address,
        readers: &[OpId],
    ) -> KunaResult<OpId> {
        let copy_op = self.new_op(1, addr);
        self.op_set_opcode(copy_op, crate::typeop::type_op_for(OpCode::CPUI_COPY));
        let v = self.vbank.get(in_vn).expect("build_copy_trim_op: stale in_vn");
        let size = v.get_size();
        // Do not put the storage type back on a join whose inputs resolved
        // to integers. A shared temporary must suit every redirected read.
        let integer = crate::p5_types::coreaction_infertypes::union_integer(v.get_type()).filter(|integer| {
            use crate::dtype::type_metatype::{TYPE_INT, TYPE_UINT};
            !readers.is_empty() && readers.iter().all(|&id| {
                let Some(op) = self.obank.get(id) else { return false };
                let Some(out) = op.get_out().and_then(|out| self.vbank.get(out)) else { return false };
                match op.code() {
                    OpCode::CPUI_MULTIEQUAL => out.get_size() == size
                        && matches!(out.get_type().get_metatype(), TYPE_INT | TYPE_UINT),
                    OpCode::CPUI_COPY => Rc::ptr_eq(out.get_type(), integer),
                    _ => false,
                }
            })
        });
        let ct = Rc::clone(integer.or_else(|| self.union_member_read(in_vn, readers)).unwrap_or_else(|| v.get_type()));
        let out_vn = self.new_unique(size, Some(ct));
        self.op_set_output(copy_op, out_vn)?;
        self.op_set_input(copy_op, in_vn, 0)?;
        // (kuna LOSS-229) Preserve the dynamic-symbol / `mapped` binding across a
        // cover-trim re-insertion.  In upstream the firstuse COPY that carries a
        // dynamic-hash symbol is never destroyed, so its `mapped` output survives to
        // `ActionMarkExplicit` (coreaction.cc:3148, isMapped arm) and is rendered as
        // an explicit named local.  In the kuna pipeline `RulePropagateCopy` collapses
        // that COPY during the fullloop and `Merge::mergeAddrTied` cover-separation
        // re-materialises it here; the fresh unique output must inherit the `mapped`
        // bit from the cover-forced input so the SAME markexplicit arm fires (the
        // post-merge late `ActionDynamicSymbols` then re-attaches the name).  Guarded
        // on the input actually being mapped, so non-dynamic cover trims are unchanged.
        if self.vbank.get(in_vn).map(|v| v.is_mapped()).unwrap_or(false) {
            if let Some(v) = self.vbank.get_mut(out_vn) {
                v.set_flags_pub(crate::varnode::varnode_flags::mapped);
            }
        }
        Ok(copy_op)
    }

    /// (kuna) The type of the one union member as which every op of `readers` reads `vn`. A
    /// copy of `vn` for them has that type: `v1 = v2.u.stream; v1->Release();`.
    fn union_member_read(&self, vn: VarnodeId, readers: &[OpId]) -> Option<&Rc<Datatype>> {
        let union = self.vbank.get(vn).map(|v| v.get_type()).filter(|t| t.get_metatype() == crate::dtype::type_metatype::TYPE_UNION)?;
        let member = |&id: &OpId| {
            let op = self.obank.get(id)?;
            let slot = (0..op.num_input()).find(|&slot| op.get_in(slot) == Some(vn))?;
            self.get_union_field(union, id, slot).filter(|field| field.get_field_num() >= 0)
        };
        let first = member(readers.first()?)?;
        let same = |id| member(id).is_some_and(|field| field.get_field_num() == first.get_field_num());
        readers.iter().all(same).then(|| first.get_datatype())
    }

    /// C++ `Merge::trimOpOutput` (`merge.cc:656`): bump the op's output forward
    /// through a new COPY so its Cover shrinks to a single point.
    pub(crate) fn do_trim_op_output(&mut self, op: OpId) -> KunaResult<()> {
        let code = self.obank.get(op).expect("do_trim_op_output: stale op").code();
        let afterop = if code == OpCode::CPUI_INDIRECT {
            let addr = self
                .obank
                .get(op)
                .and_then(|o| o.get_in(1))
                .and_then(|in1| self.vbank.get(in1))
                .map(|v| v.get_addr().get_offset())
                .unwrap_or(0);
            OpId::from(slotmap::KeyData::from_ffi(addr))
        } else {
            op
        };
        let (vn, ct, size, op_addr) = {
            let o = self.obank.get(op).expect("do_trim_op_output: stale op");
            let vn = o.get_out().expect("do_trim_op_output: op has no output");
            let op_addr = o.get_addr().clone();
            let v = self.vbank.get(vn).expect("do_trim_op_output: stale out");
            (vn, Rc::clone(v.get_type()), v.get_size(), op_addr)
        };
        let copyop = self.new_op(1, op_addr);
        self.op_set_opcode(copyop, crate::typeop::type_op_for(OpCode::CPUI_COPY));
        let uniq = self.new_unique(size, Some(ct));
        self.op_set_output(op, uniq)?; // op output is now the stubby uniq
        self.op_set_output(copyop, vn)?; // original output bumped onto the copy
        self.op_set_input(copyop, uniq, 0)?;
        self.op_insert_after(copyop, afterop);
        Ok(())
    }

    /// C++ `data.opMarkNonPrinting` (the merge copymarker suppression).  The
    /// non-printing bit is consumed by the printer; wired through the addl-flag.
    pub(crate) fn op_mark_non_printing_pub(&mut self, op: OpId) {
        if let Some(o) = self.obank_mut().get_mut(op) {
            o.set_flag(crate::op::pcodeop_flags::nonprinting);
        }
    }

    /// C++ `Funcdata::opMarkSpecialPrint` (`funcdata_op.cc`): set the
    /// `special_print` additional flag.  The bitfield transforms mark the
    /// INSERT (and its terminating STORE) so the printer renders them with the
    /// dedicated `pushBitfield` path rather than the raw operator.
    pub(crate) fn op_mark_special_print(&mut self, op: OpId) {
        if let Some(o) = self.obank_mut().get_mut(op) {
            o.set_additional_flag(crate::op::pcodeop_addlflags::special_print);
        }
    }

    /// `op->outputTypeLocal()` — the local-from-op output type (C++
    /// `TypeOp::getOutputLocal`, typeop.cc:262).
    ///
    /// (kuna L3) Routes through the per-op-code [`crate::typeop::type_op_info`] dispatch on the
    /// shared (INTERNED) [`crate::dtype::TypeFactory`] (`glb->types`), so two ops whose local
    /// type is the same size+metatype return the SAME `Rc<Datatype>`.  This is
    /// load-bearing for `Merge::mergeAdjacent`'s pointer-identity same-type test
    /// (merge.cc:990 `ct != op->inputTypeLocal(i)`): a fresh `Rc` per call would
    /// never compare equal, so `mergeAdjacent` could never tie an op's input to
    /// its output.  Falls back to a fresh unknown only when no TypeFactory is
    /// attached (hand-built fixtures) or the op-code's dispatch errors.
    pub(crate) fn op_output_type_local_pub(&self, op: OpId) -> Rc<Datatype> {
        let (sz, opc) = match self.obank.get(op) {
            Some(o) => {
                let sz = o
                    .get_out()
                    .and_then(|out| self.vbank.get(out))
                    .map(|v| v.get_size())
                    .unwrap_or(1);
                (sz, o.code())
            }
            None => (1, OpCode::CPUI_COPY),
        };
        if opc == OpCode::CPUI_CALLOTHER {
            if let Some(ty) = crate::kuna_octeoneffects::output_type(self, op) {
                return ty;
            }
        }
        if let Some(tlst) = self.get_arch().types() {
            if let Ok(ct) = crate::typeop::type_op_info(opc).get_output_local(tlst, sz) {
                return ct;
            }
        }
        Rc::new(Datatype::new(sz, crate::dtype::type_metatype::TYPE_UNKNOWN))
    }

    /// `op->inputTypeLocal(slot)` — see `op_output_type_local_pub`.
    pub(crate) fn op_input_type_local_pub(&self, op: OpId, slot: int4) -> Rc<Datatype> {
        let (sz, opc) = match self.obank.get(op) {
            Some(o) => {
                let sz = o
                    .get_in(slot)
                    .and_then(|inv| self.vbank.get(inv))
                    .map(|v| v.get_size())
                    .unwrap_or(1);
                (sz, o.code())
            }
            None => (1, OpCode::CPUI_COPY),
        };
        if opc == OpCode::CPUI_CALLOTHER {
            if let Some(ty) = crate::kuna_octeoneffects::input_type(self, op, slot) {
                return ty;
            }
        }
        if let Some(tlst) = self.get_arch().types() {
            if let Ok(ct) = crate::typeop::type_op_info(opc).get_input_local(tlst, slot, sz) {
                return ct;
            }
        }
        Rc::new(Datatype::new(sz, crate::dtype::type_metatype::TYPE_UNKNOWN))
    }

    /// C++ `Cover single; single.addDefPoint(vn); single.addRefPoint(op,vn)`
    /// (`merge.cc:503-505`) — the cover of a single read, used by
    /// `Merge::eliminateIntersect` to decide whether the read crosses an
    /// intervening write at the same storage address.
    pub(crate) fn build_single_read_cover(&self, vn: VarnodeId, op: OpId) -> Cover {
        // The `addRefPoint` extends the cover from `vn`'s def to the reading op so
        // intervening writes at the same storage address fall inside it; omitting it
        // collapses the cover to the def point and no intersection is ever found
        // (LOSS-229: the dynamic-hash firstuse COPY was never cover-trimmed).
        let mut single = Cover::new();
        let ctx = FuncdataCoverCtx::new(self);
        let (def, is_input) = ctx.def_point(vn);
        single.add_def_point(def, is_input);
        single.add_ref_point_for(&ctx, op, vn);
        single
    }

    /// C++ `Merge::checkCopyPair` cover range (`merge.cc:1120-1121`):
    /// `range.addDefPoint(domOp->getOut()); range.addRefPoint(subOp,subOp->getIn(0))`.
    ///
    /// Both points are required.  With only the def point the range collapses to
    /// the dominant COPY's write and no intervening write to the HighVariable is
    /// ever found inside it, so `checkCopyPair` reports every dominated COPY
    /// redundant and `markRedundantCopies` deletes a load-bearing restore from
    /// the emitted C (the same omission `build_single_read_cover` records as
    /// LOSS-229).
    pub(crate) fn build_copy_pair_range(&self, dom_op: OpId, sub_op: OpId) -> Cover {
        let mut range = Cover::new();
        let ctx = FuncdataCoverCtx::new(self);
        if let Some(dom_out) = self.obank.get(dom_op).and_then(|o| o.get_out()) {
            let (def, is_input) = ctx.def_point(dom_out);
            range.add_def_point(def, is_input);
        }
        if let Some(sub_in) = self.obank.get(sub_op).and_then(|o| o.get_in(0)) {
            range.add_ref_point_for(&ctx, sub_op, sub_in);
        }
        range
    }

    /// (kuna) Does the `checkCopyPair` range of `dom_op` and `sub_op`
    /// ([`Self::build_copy_pair_range`]) contain a point `writes` lists for its
    /// block?  The walk stops at the first one.
    pub(crate) fn copy_pair_crossed(
        &self,
        dom_op: OpId,
        sub_op: OpId,
        table: &BlockTable,
        writes: &std::collections::BTreeMap<int4, Vec<CoverPoint>>,
    ) -> bool {
        let mut range = Cover::new();
        let ctx = FuncdataCoverCtx::sharing(self, table);
        if let Some(dom_out) = self.obank.get(dom_op).and_then(|o| o.get_out()) {
            let (def, is_input) = ctx.def_point(dom_out);
            range.add_def_point(def, is_input);
        }
        let hit = |bl: int4, cb: &crate::cover::CoverBlock| {
            writes.get(&bl).is_some_and(|points| points.iter().any(|&p| cb.contain(Some(p))))
        };
        match self.obank.get(sub_op).and_then(|o| o.get_in(0)) {
            Some(sub_in) => range.add_ref_point_until(&ctx, sub_op, sub_in, hit),
            None => range.any_block(hit),
        }
    }

    /// The `getTiedVarnode`/`getInputVarnode` read on a HighVariable, across the
    /// `high_bank` <-> `vbank`/`obank` field split (the bridge cannot destructure
    /// private fields from another module).  `which` selects tied (`false`) vs
    /// input (`true`).
    #[inline]
    pub(crate) fn high_tied_or_input_varnode(
        &self,
        high: crate::context::HighVariableId,
        input: bool,
    ) -> Option<VarnodeId> {
        let Funcdata { high_bank, vbank, obank, .. } = self;
        let ctx = HighReadView::new(vbank, obank);
        let h = high_bank.get(high)?;
        if input {
            h.get_input_varnode(&ctx).ok()
        } else {
            h.get_tied_varnode(&ctx).ok()
        }
    }

    /// Keep each absorbed member list until the bank releases its read
    /// view, then update the back-pointers and merge groups together.
    pub(crate) fn bank_merge_members(
        &mut self,
        high1: crate::context::HighVariableId,
        high2: crate::context::HighVariableId,
        isspeculative: bool,
        cache: &mut crate::variable::HighIntersectTest,
    ) -> KunaResult<()> {
        let Funcdata { high_bank, vbank, obank, .. } = self;
        // Only the immediately preceding join can supply a shared owner.
        let previous = cache.adjacent_members.as_mut().and_then(|a| a.owner.take());
        let mut retained = smallvec::SmallVec::<[VarnodeId; 8]>::new();
        if isspeculative && high1 != high2 && cache.adjacent_members.is_some() {
            retained.extend_from_slice(high_bank.adjacent_prefix(high1, high2));
        }
        let ctx = HighReadView::new(vbank, obank);
        let mut batches = smallvec::SmallVec::new();
        let mark_set = std::cell::RefCell::new(std::collections::BTreeSet::new());
        let mut set_mark = |id: crate::context::HighVariableId| {
            mark_set.borrow_mut().insert(id);
        };
        let mut clear_mark = |id: crate::context::HighVariableId| {
            mark_set.borrow_mut().remove(&id);
        };
        let is_mark = |id: crate::context::HighVariableId| mark_set.borrow().contains(&id);
        let result = high_bank.merge_with_writes(
            high1,
            high2,
            isspeculative,
            &ctx,
            &mut crate::variable::MemberWrites::Deferred(&mut batches),
            Some(cache),
            &mut set_mark,
            &mut clear_mark,
            &is_mark,
        );
        if result.is_ok() && batches.len() == 1 && !retained.is_empty() {
            let (members, high, offset) = batches.pop().unwrap();
            let owner = if let Some(owner) = previous.filter(|p| p.covers(high2, members.len())) {
                owner.advance(high, offset);
                owner
            } else {
                let owner = crate::varnode::SharedHigh::new(high);
                for vn in members {
                    vbank.get_mut(vn).expect("merge: stale member").share_high(&owner, offset);
                }
                owner
            };
            for vn in retained {
                vbank.get_mut(vn).expect("merge: stale member").share_high(&owner, 0);
            }
            cache.adjacent_members.as_mut().unwrap().owner = Some(owner);
        }
        // A grouped merge can commit several pairs before an error. They
        // are non-speculative, so repeated moves never add a class offset.
        for (members, high, offset) in batches {
            for vn in members {
                let v = vbank.get_mut(vn).expect("merge: stale member");
                v.set_high(high, v.get_merge_group() + offset);
            }
        }
        result
    }

    /// C++ `Merge::snipReads` insert-point (`merge.cc:454-466`).  Reached by
    /// `snipReads`/`eliminateIntersect` (not on the `mergeMarker` path).
    pub(crate) fn do_snip_reads_insert_point(&self, vn: VarnodeId) -> (BlockId, Address, Option<OpId>) {
        let v = self.vbank.get(vn).expect("snip_reads_insert_point: stale vn");
        if v.is_input() {
            // C++ `Merge::snipReads` (merge.cc:454): for an input Varnode the trim
            // COPY is placed at the entry block's START (`bl->getStart()`), not its
            // stop — so the firstuse-address dynamic-hash COPY lands at the function
            // entry where `DynamicHash::findVarnode` (dynamic.cc:571) expects it.
            let bl = self.bblocks_get_block(0);
            (bl, self.bblocks_block_start(bl), None)
        } else {
            let def = v.get_def().expect("snip_reads_insert_point: non-input has no def");
            let o = self.obank.get(def).expect("snip: stale def");
            let bl = o.get_parent().expect("snip: def no parent");
            let pc = o.get_addr().clone();
            // C++ merge.cc:461-464: an INDIRECT def places the COPY after the op
            // CAUSING the effect (in(1)'s iop encoding), not the INDIRECT itself.
            let afterop = if o.code() == OpCode::CPUI_INDIRECT {
                let off = o
                    .get_in(1)
                    .and_then(|in1| self.vbank.get(in1))
                    .map(|iv| iv.get_addr().get_offset())
                    .expect("snip: INDIRECT without iop input");
                crate::funcdata_varnode::op_iop_decode(off)
            } else {
                def
            };
            (bl, pc, Some(afterop))
        }
    }

    /// Replace a set of COPYs from the same Varnode with a single dominant COPY
    /// (C++ `Merge::buildDominantCopy`, `merge.cc:1151-1238`).
    ///
    /// This is the IR-surgery body of `buildDominantCopy`: the cover math
    /// (`bCover`/`aCover`/`intersect`) decides which COPY outputs can be redirected
    /// to one dominating Varnode without introducing a Cover intersection, then the
    /// non-intersecting ones are `totalReplace`d and destroyed.  Faithful to the
    /// C++; the `needsResolution` union arm is the conservative default (no union
    /// types in the merged tree).
    pub(crate) fn build_dominant_copy_impl(
        &mut self,
        high: crate::context::HighVariableId,
        copy: &[OpId],
        pos: int4,
        size: int4,
    ) -> KunaResult<()> {
        let mut block_set: Vec<BlockId> = Vec::with_capacity(size as usize);
        for i in 0..size {
            let op = copy[(pos + i) as usize];
            let parent = self.obank.get(op).and_then(|o| o.get_parent());
            block_set.push(parent.expect("build_dominant_copy: copy op has no parent"));
        }
        let dom_bl = self.bblocks.find_common_block_set(&block_set);

        let mut dom_copy = copy[pos as usize];
        let root_vn = self.obank.get(dom_copy).and_then(|o| o.get_in(0)).expect("build_dominant_copy: domCopy in0");
        let mut dom_vn = self.obank.get(dom_copy).and_then(|o| o.get_out()).expect("build_dominant_copy: domCopy out");
        let dom_copy_parent = self.obank.get(dom_copy).and_then(|o| o.get_parent());
        let dom_copy_is_new = dom_copy_parent != Some(dom_bl);
        if dom_copy_is_new {
            // (the needsResolution union-facing arm is the conservative default —
            //  no `needsResolution` types in the merged tree.)
            let stop_addr = self.block_stop_addr(dom_bl);
            let new_copy = self.new_op(1, stop_addr);
            self.op_set_opcode(new_copy, crate::typeop::type_op_for(OpCode::CPUI_COPY));
            let (ct, size_root) = {
                let v = self.vbank.get(root_vn).expect("build_dominant_copy: stale rootVn");
                (Rc::clone(v.get_type()), v.get_size())
            };
            let new_vn = self.new_unique(size_root, Some(ct));
            self.op_set_output(new_copy, new_vn)?;
            self.op_set_input(new_copy, root_vn, 0)?;
            self.op_insert_end(new_copy, dom_bl);
            dom_copy = new_copy;
            dom_vn = new_vn;
        }

        // bCover: cover formed by removing all COPYs from rootVn (skip COPY
        // instances whose in0 copyShadows rootVn).
        let n = self.high_bank.get(high).map(|h| h.num_instances()).unwrap_or(0);
        let members = (0..n).filter_map(|i| {
            let vn = self.high_bank.get(high).expect("build_dominant_copy: stale high").get_instance(i);
            let source = self.vbank.get(vn)
                .filter(|v| v.is_written())
                .and_then(|v| v.get_def())
                .and_then(|op| self.obank.get(op))
                .filter(|op| op.code() == OpCode::CPUI_COPY)
                .and_then(|op| op.get_in(0));
            if source.is_some_and(|input| self.varnode_copy_shadow(input, root_vn)) {
                return None;
            }
            Some(self.full_varnode_cover(vn))
        });
        let b_cover = Cover::from_rebuilt(members);

        // For each non-dominant COPY, build the hypothetical aCover (def at domVn,
        // refs at outVn's reads); if it intersects bCover by >1 the redirect would
        // create a Cover intersection, so leave that COPY in place (mark it).
        let mut marked: Vec<bool> = vec![false; size as usize];
        let mut count = size;
        for i in 0..size {
            let op = copy[(pos + i) as usize];
            if op == dom_copy {
                continue; // No intersections from domVn already proven
            }
            let out_vn = self.obank.get(op).and_then(|o| o.get_out()).expect("build_dominant_copy: copy out");
            let mut a_cover = Cover::new();
            {
                let ctx = FuncdataCoverCtx::new(self);
                let (def, is_input) = ctx.def_point(dom_vn);
                a_cover.add_def_point(def, is_input);
                let descend: Vec<OpId> =
                    self.vbank.get(out_vn).map(|v| v.descend_iter().collect()).unwrap_or_default();
                a_cover.add_ref_points_for(&ctx, &descend, out_vn);
            }
            if b_cover.intersect(&a_cover) > 1 {
                count -= 1;
                marked[i as usize] = true;
            }
        }

        if count <= 1 {
            // Don't bother if we only replace one COPY with another.
            for m in marked.iter_mut() {
                *m = true;
            }
            count = 0;
            if dom_copy_is_new {
                self.op_destroy(dom_copy);
            }
        }

        // Replace all non-intersecting COPYs with a read of the dominating Varnode.
        for i in 0..size {
            let op = copy[(pos + i) as usize];
            if marked[i as usize] {
                // The marked-set was local; nothing to clear.
                continue;
            }
            let out_vn = self.obank.get(op).and_then(|o| o.get_out()).expect("build_dominant_copy: copy out");
            if out_vn != dom_vn {
                if let Some(out_high) = self.vbank.get(out_vn).and_then(|v| v.get_high()) {
                    self.high_remove_member(out_high, out_vn);
                }
                self.total_replace(out_vn, dom_vn)?;
                self.op_destroy(op);
            }
        }

        if count > 0 && dom_copy_is_new {
            if let Some(dom_high) = self.vbank.get(dom_vn).and_then(|v| v.get_high()) {
                if dom_high != high {
                    self.merge_two_highs(high, dom_high, true)?;
                }
            }
        }
        Ok(())
    }

    /// `vn->getCover()` as a freshly rebuilt [`Cover`] (the C++ `bCover.merge`
    /// reads each member's rebuilt cover).  Builds the full def/use cover off the
    /// live graph rather than relying on the cached (possibly dirty) one.
    fn full_varnode_cover(&self, vn: VarnodeId) -> Cover {
        let mut cover = Cover::new();
        let ctx = FuncdataCoverCtx::new(self);
        cover.rebuild(&ctx, vn);
        cover
    }

    /// After redirecting a shadow COPY within a clean high, its new read
    /// usually falls inside the member's old live range. Check all endpoints,
    /// including implied reads, before keeping the high's union.
    pub(crate) fn unchanged_shadow_cover(&mut self, high: crate::context::HighVariableId, vn: VarnodeId) -> bool {
        let Some(h) = self.high_bank.get(high) else { return false };
        if h.is_cover_dirty() || self.high_bank.high_piece_id(high).is_some() {
            return false;
        }
        let Some(v) = self.vbank.get(vn) else { return false };
        if v.get_high() != Some(high) || !v.has_cover() || !v.is_cover_dirty_flag()
            || v.cover().is_none_or(|old| *old != self.full_varnode_cover(vn))
        {
            return false;
        }
        // Consume only the notification for this read. The old source's
        // variable still needs its normal dirty propagation.
        let mut skipped = false;
        for id in self.vbank.take_cover_dirty_highs() {
            if id == high && !skipped {
                skipped = true;
            } else {
                self.high_bank.cover_dirty(id);
            }
        }
        if !skipped || self.high_bank.get(high).unwrap().is_cover_dirty() {
            return false;
        }
        self.vbank.get_mut(vn).unwrap().clear_cover_dirty();
        true
    }

    /// `outVn->getHigh()->remove(outVn)` across the bank field split (the high
    /// loses one member; its cover is marked dirty).
    pub(crate) fn high_remove_member(&mut self, high: crate::context::HighVariableId, vn: VarnodeId) {
        let has_symbol_entry = false; // no symbol entries in the merged tree
        let Funcdata { high_bank, vbank, obank, .. } = self;
        let ctx = HighReadView::new(vbank, obank);
        high_bank.remove_member(high, vn, has_symbol_entry, &ctx);
    }

    /// `high1->merge(high2, &testCache, isspeculative)` for the dominant-copy
    /// path, using the same deferred member updates as ordinary merges.
    /// The intersection cache is local here (the new dominating high has no cached
    /// edges yet), matching the C++ pass of `data.getMerge()`'s `testCache`.
    fn merge_two_highs(
        &mut self,
        high1: crate::context::HighVariableId,
        high2: crate::context::HighVariableId,
        isspeculative: bool,
    ) -> KunaResult<()> {
        let opset = crate::cover::PcodeOpSet::new(Box::new(Vec::new), Box::new(|_, _| false));
        let mut cache = crate::variable::HighIntersectTest::new(opset);
        self.bank_merge_members(high1, high2, isspeculative, &mut cache)
    }

    /// Rebuild a Varnode's Cover, driving `Varnode::updateCover` across the arena
    /// boundary (the C++ `vn->updateCover()` / `Cover::rebuild`).  Called by the
    /// Merge driver after data-flow changes.  This is the `// STUB(W7)` cover
    /// rebuild that `funcdata_block`/merge will invoke.
    pub fn update_varnode_cover(&mut self, vn: VarnodeId) {
        // C++ `Varnode::updateCover`: if coverdirty, and hasCover & cover!=0,
        // rebuild; then clear coverdirty.  We clone the Cover out, rebuild it
        // against a read-only graph view, and write it back (the borrow split).
        let v = self.vbank.get(vn).expect("update_varnode_cover: stale vn");
        if !v.is_cover_dirty_flag() {
            return; // not dirty: nothing to do (C++ early-out)
        }
        let cover0 = if v.has_cover() { v.cover().cloned() } else { None };
        if let Some(mut cover) = cover0 {
            {
                let ctx = FuncdataCoverCtx::new(self);
                cover.rebuild(&ctx, vn);
            }
            self.vbank_mut()
                .get_mut(vn)
                .expect("update_varnode_cover: stale vn")
                .set_cover(cover);
        }
        self.vbank_mut()
            .get_mut(vn)
            .expect("update_varnode_cover: stale vn")
            .clear_cover_dirty();
    }
}

/// Single-reader chains checked during one descendants-first MarkImplied walk.
/// The walk classifies each output once and never edits uses or operation order.
/// Keep no proof across passes: an edit can dirty a distant reader without
/// dirtying every implied ancestor that used to reach it.
#[derive(Default)]
pub(crate) struct ImpliedTails {
    checked: crate::kuna_fasthash::FxHashSet<VarnodeId>,
}

impl ImpliedTails {
    pub(crate) fn update(&mut self, fd: &mut Funcdata, vn: VarnodeId) {
        // Avoid allocating an index for short expressions in small functions.
        if fd.num_varnodes() < 64 {
            fd.update_varnode_cover(vn);
            return;
        }
        let Some((bl, start, stop)) = self.interval(fd, vn) else {
            fd.update_varnode_cover(vn);
            return;
        };
        let v = fd.vbank.get_mut(vn).unwrap();
        if v.is_cover_dirty_flag() {
            v.set_cover(Cover::local_interval(bl, start, stop));
            v.clear_cover_dirty();
        } else if v.cover().and_then(|c| c.local_stop(bl, start)) != Some(stop) {
            // Preserve update_varnode_cover's clean early-out without certifying
            // a previously cached interval that disagrees with the live graph.
            return;
        }
        self.checked.insert(vn);
    }

    fn interval(&self, fd: &Funcdata, vn: VarnodeId) -> Option<(int4, CoverPoint, CoverPoint)> {
        let v = fd.vbank.get(vn)?;
        if !v.has_cover() || v.cover().is_none() {
            return None;
        }
        let def = v.get_def()?;
        let read = fd.lone_descend(vn)?;
        let definition = fd.obank.get(def)?;
        let reader = fd.obank.get(read)?;
        let block = definition.get_parent()?;
        if reader.get_parent()? != block || definition.get_out()? != vn
            || matches!(definition.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT)
            || matches!(reader.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT)
        {
            return None;
        }
        let bl = fd.block_index(block);
        let start = fd.op_cover_point(def);
        let point = fd.op_cover_point(read);
        if start.get_uindex() >= point.get_uindex() {
            return None;
        }
        // A chain ends at an operation with no output or an explicit output.
        // Every other link must have already proved its own increasing suffix.
        let mut stop = point;
        if let Some(out) = reader.get_out() {
            let child = fd.vbank.get(out)?;
            if child.is_implied() {
                if child.is_cover_dirty_flag() || child.get_def()? != read || !self.checked.contains(&out) {
                    return None;
                }
                stop = child.cover()?.local_stop(bl, point)?;
            } else if !child.is_explicit() {
                return None;
            }
        }
        Some((bl, start, stop))
    }
}

/// Read-only graph view for the [`Cover`] def/use walk (the cross-arena reads
/// `Cover::rebuild` makes off the held `Varnode *`/`PcodeOp *`/`FlowBlock *`).
pub(crate) struct FuncdataCoverCtx<'a> {
    fd: &'a Funcdata,
    own: BlockTable,
    shared: Option<&'a BlockTable>,
}

/// The first basic block in list order with each block index, built on first
/// use by [`FuncdataCoverCtx`].
pub(crate) type BlockTable = std::cell::OnceCell<Vec<Option<BlockId>>>;

impl<'a> FuncdataCoverCtx<'a> {
    pub(crate) fn new(fd: &'a Funcdata) -> Self {
        FuncdataCoverCtx { fd, own: BlockTable::new(), shared: fd.cover_blocks.as_ref() }
    }

    /// A view keeping its block table in `table`, for a run of Cover walks over
    /// blocks that do not change between them.
    pub(crate) fn sharing(fd: &'a Funcdata, table: &'a BlockTable) -> Self {
        FuncdataCoverCtx { fd, own: BlockTable::new(), shared: Some(table) }
    }

    /// Resolve a block *index* to its `BlockId` (the inverse of `getIndex()`):
    /// the first block in list order with that index, from the block table so
    /// a walk over many blocks does not rescan the block list at each one.
    fn block_id_of_index(&self, index: int4) -> BlockId {
        let n = self.fd.bblocks_get_size();
        let table = self.shared.unwrap_or(&self.own).get_or_init(|| {
            let mut table = vec![None; n.max(0) as usize];
            for i in 0..n {
                let bid = self.fd.bblocks_get_block(i);
                let at = self.fd.bblocks.block(bid).get_index();
                if let Some(slot) = usize::try_from(at).ok().and_then(|at| table.get_mut(at)) {
                    slot.get_or_insert(bid);
                }
            }
            table
        });
        if let Some(&Some(bid)) = usize::try_from(index).ok().and_then(|at| table.get(at)) {
            debug_assert_eq!(self.fd.bblocks.block(bid).get_index(), index);
            return bid;
        }
        for i in 0..n {
            let bid = self.fd.bblocks_get_block(i);
            if self.fd.bblocks.block(bid).get_index() == index {
                return bid;
            }
        }
        panic!("FuncdataCoverCtx: no block with index {index}");
    }
}

impl<'a> CoverContext for FuncdataCoverCtx<'a> {
    fn size_in(&self, bl: int4) -> int4 {
        let bid = self.block_id_of_index(bl);
        self.fd.bblocks.block(bid).size_in()
    }
    fn get_in(&self, bl: int4, j: int4) -> int4 {
        let bid = self.block_id_of_index(bl);
        let pred = self.fd.bblocks.block(bid).get_in(j);
        self.fd.bblocks.block(pred).get_index()
    }
    fn def_point(&self, vn: VarnodeId) -> (Option<(int4, CoverPoint)>, bool) {
        let v = self.fd.vbank.get(vn).expect("def_point: stale vn");
        match v.get_def() {
            Some(op) => {
                let parent = self.fd.obank.get(op).and_then(|o| o.get_parent());
                let blk = parent.map(|p| self.fd.block_index(p)).unwrap_or(0);
                (Some((blk, self.fd.op_cover_point(op))), false)
            }
            None => (None, v.is_input()),
        }
    }
    fn descend(&self, vn: VarnodeId) -> Vec<OpId> {
        self.fd.vbank.get(vn).map(|v| v.descend_iter().collect()).unwrap_or_default()
    }
    fn ref_point(&self, op: OpId, vn: VarnodeId) -> (int4, CoverPoint, bool, Vec<int4>) {
        let o = self.fd.obank.get(op).expect("ref_point: stale op");
        let parent = o.get_parent().expect("ref_point: op has no parent");
        let bl = self.fd.block_index(parent);
        let point = self.fd.op_cover_point(op);
        let is_multiequal = o.code() == OpCode::CPUI_MULTIEQUAL;
        let mut preds = Vec::new();
        if is_multiequal {
            o.visit_input_slots(vn, |j| {
                let pred = self.fd.bblocks.block(parent).get_in(j);
                preds.push(self.fd.bblocks.block(pred).get_index());
            });
        }
        (bl, point, is_multiequal, preds)
    }
    fn out_implied(&self, op: OpId) -> Option<VarnodeId> {
        let o = self.fd.obank.get(op)?;
        let out = o.get_out()?;
        let ov = self.fd.vbank.get(out)?;
        if ov.is_implied() {
            Some(out)
        } else {
            None
        }
    }
}

impl Funcdata {
    /// Split the `high_bank` field off from the rest of `Funcdata` so a
    /// `&mut HighVariableBank` and a read-only [`HighContext`] over the remaining
    /// fields can coexist (the high arena is a distinct field from `vbank`/`obank`).
    ///
    /// Returns a re-borrowing closure runner: the caller's `f` gets the mutable
    /// high bank plus a `HighContext` view of the other fields.
    pub(crate) fn with_high_split<R>(
        &mut self,
        f: impl FnOnce(&mut crate::variable::HighVariableBank, &dyn HighContext) -> R,
    ) -> R {
        // Field-split borrow: `high_bank` mutable, the rest immutable through a
        // dedicated read view that borrows only vbank/obank.
        let Funcdata { high_bank, vbank, obank, .. } = self;
        let ctx = HighReadView { vbank, obank };
        f(high_bank, &ctx)
    }

    /// If HighVariables are enabled, ensure the given Varnode has one assigned
    /// (C++ `Funcdata::assignHigh`, `funcdata_varnode.cc:48-61`).
    ///
    /// STUB(W4): the `hasWarning`/`issueDatatypeWarning` datatype-warning step
    /// (`glb->types`) is a W4 surface and is omitted.  The `calcCover` + `new
    /// HighVariable(vn)` + `vn->setHigh(id,0)` lifecycle is wired here.
    pub fn assign_high_var(&mut self, vn: VarnodeId) -> Option<crate::context::HighVariableId> {
        if !self.is_high_on() {
            return None;
        }
        let v = self.vbank.get(vn).expect("assign_high_var: stale vn");
        if v.has_cover() {
            self.vbank_mut().get_mut(vn).unwrap().calc_cover();
        }
        if self.vbank.get(vn).unwrap().is_annotation() {
            return None;
        }
        let id = self.high_bank.new_high(vn);
        self.vbank_mut().get_mut(vn).unwrap().set_high(id, 0);
        Some(id)
    }

    /// Turn on HighVariable objects for all Varnodes (C++
    /// `Funcdata::setHighLevel`, `funcdata_varnode.cc:613-623`).
    pub fn set_high_level(&mut self) {
        if self.is_high_on() {
            return;
        }
        self.flags |= funcdata_flags::highlevel_on;
        self.high_level_index = self.vbank.get_create_index();
        let all: Vec<VarnodeId> = self.vbank.iter_loc().collect();
        for vn in all {
            self.assign_high_var(vn);
        }
    }

    /// Get the (re-derived) data-type of a Varnode's HighVariable (the C++
    /// `vn->getHigh()->getType()` the type-read paths use — M1).  Returns `None`
    /// if the Varnode has no HighVariable yet.
    ///
    /// `symbol_submeta` is the backing-symbol metatype for the `stripType`
    /// partial-union case (STUB(W4): `None` until the Varnode-Symbol link lands).
    pub fn high_get_type(&mut self, vn: VarnodeId) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
        let id = self.vbank.get(vn)?.get_high()?;
        Some(self.with_high_split(|hb, ctx| hb.get_mut(id).unwrap().get_type(ctx, None)))
    }

    /// Drive a HighVariable's external cover update (the C++
    /// `HighVariable::updateCover`, called by Merge).  Convenience over
    /// `with_high_split` for the bank's `update_cover`.
    pub fn high_update_cover(&mut self, id: crate::context::HighVariableId) {
        self.with_high_split(|hb, ctx| hb.update_cover(id, ctx));
    }

    /// Mark dirty the HighVariables whose member Covers went stale since the
    /// last call (the C++ `Varnode::setFlags` -> `high->coverDirty()` forward).
    pub fn sync_cover_dirty_highs(&mut self) {
        for h in self.vbank_mut().take_cover_dirty_highs() {
            self.high_bank_mut().cover_dirty(h);
        }
    }

    /// The HighVariable's name representative Varnode (C++
    /// `HighVariable::getNameRepresentative`), across the bank field-split.
    /// `None` if the high is gone.
    pub fn high_name_representative(&mut self, id: crate::context::HighVariableId) -> Option<VarnodeId> {
        self.high_bank.get(id)?;
        Some(self.with_high_split(|hb, ctx| hb.get_mut(id).unwrap().get_name_representative(ctx)))
    }

    /// Whether a HighVariable can carry a name (C++ `HighVariable::hasName`),
    /// across the bank field-split.  `false` if the high is gone or its
    /// coverability check errors (the C++ `LowlevelError` -> conservative `false`).
    pub fn high_has_name(&mut self, id: crate::context::HighVariableId) -> bool {
        if self.high_bank.get(id).is_none() {
            return false;
        }
        self.with_high_split(|hb, ctx| hb.get_mut(id).unwrap().has_name(ctx).unwrap_or(false))
    }

    /// Anchor a constant equate or a normal local to its dataflow hash.
    pub fn build_dynamic_symbol(
        &mut self,
        vn: VarnodeId,
        maxduplicates: uint4,
        base1_unknown: std::rc::Rc<crate::dtype::Datatype>,
    ) -> KunaResult<()> {
        use kuna_base::error::KunaError;
        let v = self
            .vbank
            .get(vn)
            .ok_or_else(|| KunaError::lowlevel("build_dynamic_symbol: stale varnode"))?;
        if v.is_type_lock() || v.is_name_lock() {
            return Err(KunaError::lowlevel(
                "Trying to build dynamic symbol on locked varnode",
            ));
        }
        if !self.is_high_on() {
            return Err(KunaError::lowlevel(
                "Cannot create dynamic symbols until decompile has completed",
            ));
        }
        let is_constant = v.is_constant();
        let value = v.get_offset();
        let high = self
            .vbank
            .get(vn)
            .and_then(|v| v.get_high())
            .ok_or_else(|| KunaError::lowlevel("build_dynamic_symbol: varnode has no high"))?;
        if self
            .high_bank
            .get(high)
            .and_then(|h| h.kuna_equate_symbol().or(h.kuna_dynamic_symbol()))
            .is_some()
        {
            return Ok(());
        }
        let (hash, addr) =
            crate::dynamic::dynamic_unique_hash(vn, maxduplicates, self)?;
        if hash == 0 {
            return Err(KunaError::lowlevel("Unable to find unique hash for varnode"));
        }
        if !is_constant {
            let dtype = self.with_high_split(|bank, ctx| {
                bank.get_mut(high).expect("dynamic symbol: stale high").get_type(ctx, None)
            });
            let localmap = self.localmap.as_mut()
                .ok_or_else(|| KunaError::lowlevel("build_dynamic_symbol: no local scope"))?;
            let sym = localmap.add_dynamic_symbol("", dtype, &addr, hash)?;
            let entry = localmap.database().dynamic_entries(localmap.scope_id()).into_iter()
                .find(|entry| entry.symbol == sym)
                .ok_or_else(|| KunaError::lowlevel("build_dynamic_symbol: missing entry"))?;
            crate::kuna_dynamiclocals::bind(self, vn, &entry)?;
            return Ok(());
        }
        let localmap = self
            .localmap
            .as_mut()
            .ok_or_else(|| KunaError::lowlevel("build_dynamic_symbol: no local scope"))?;
        let sym = localmap.add_equate_symbol(
            "",
            crate::database::symbol_dispflags::FORCE_HEX,
            value,
            &addr,
            hash,
            base1_unknown,
        )?;
        if let Some(h) = self.high_bank.get_mut(high) {
            h.set_kuna_equate_symbol(sym);
        }
        Ok(())
    }

    /// The equate-Symbol bound to `vn`'s HighVariable by
    /// [`build_dynamic_symbol`](Self::build_dynamic_symbol) (the merged-tree
    /// `vn->getHigh()->getSymbol()` stand-in for the constant-format path).
    /// `None` if the Varnode has no high or no bound equate symbol.
    pub fn vn_high_equate_symbol(&self, vn: VarnodeId) -> Option<crate::database::SymbolId> {
        // Prefer the HighVariable mirror (set when a High existed at mapping time),
        // then fall back to the Varnode-level binding (C++ `vn->getSymbolEntry()`):
        // the early `ActionDynamicMapping` may bind the constant before its High is
        // built, so the render must still see the equate.  The fallback only applies
        // when the bound Symbol is an equate (the render reads its display format).
        if let Some(high) = self.vbank.get(vn).and_then(|v| v.get_high()) {
            if let Some(sym) = self.high_bank.get(high).and_then(|h| h.kuna_equate_symbol()) {
                return Some(sym);
            }
        }
        let sym = self.vbank.get(vn)?.kuna_symbol_entry()?;
        let localmap = self.localmap.as_ref()?;
        if localmap.database().symbol(sym).get_category() == crate::database::symbol_category::EQUATE
        {
            Some(sym)
        } else {
            None
        }
    }

    /// The merged-tree stand-in for the C++ `vn->getSymbolEntry() != 0`
    /// idempotency guard in `attemptDynamicMapping[Late]`
    /// (`funcdata_varnode.cc:1347,1378`): a dynamic SymbolEntry has already been
    /// bound to `vn` when its HighVariable carries either the attached name (the
    /// non-equate arm's `set_kuna_name`) OR the attached equate Symbol (the
    /// equate arm's `set_kuna_equate_symbol`).  Both arms set
    /// `vn->setSymbolEntry(entry)` in the C++, so a faithful stand-in must treat
    /// either binding as "already labeled" — otherwise a re-run of the (early)
    /// equate arm would re-bind an already-equated Varnode (the C++ returns
    /// `false` there).
    fn vn_high_has_dynamic_binding(&self, vn: VarnodeId) -> bool {
        // C++ `vn->getSymbolEntry() != 0` (funcdata_varnode.cc:1348): the binding
        // lives on the Varnode itself, so it survives heritage rebuilding the High.
        if self.vbank.get(vn).and_then(|v| v.kuna_symbol_entry()).is_some() {
            return true;
        }
        // Fall back to the HighVariable mirror (set by the late name/equate arms when
        // a High already exists) so a name bound there is likewise idempotent.
        let high = match self.vbank.get(vn).and_then(|v| v.get_high()) {
            Some(h) => h,
            None => return false,
        };
        match self.high_bank.get(high) {
            Some(h) => h.kuna_name().is_some() || h.kuna_equate_symbol().is_some(),
            None => false,
        }
    }

    /// Bind a dynamic symbol before type propagation and variable merging.
    pub fn attempt_dynamic_mapping(
        &mut self,
        entry: &crate::database::SymbolEntry,
    ) -> KunaResult<bool> {
        use crate::database::symbol_category;
        let sym_id = entry.symbol;
        let category = {
            let localmap = match self.localmap.as_ref() {
                Some(l) => l,
                None => return Ok(false),
            };
            let sym = localmap.database().symbol(sym_id);
            sym.get_category()
        };
        if category == symbol_category::UNION_FACET {
            return self.apply_union_facet(entry);
        }
        let first_use = entry.get_first_use_address();
        let hash = entry.get_hash();
        let mut dhash = crate::dynamic::DynamicHash::new();
        let vn = match dhash.find_varnode(self, &first_use, hash) {
            Some(v) => v,
            None => return Ok(false),
        };
        if category == symbol_category::EQUATE {
            if self.vn_high_has_dynamic_binding(vn) {
                return Ok(false);
            }
            // C++ `vn->setSymbolEntry(entry)` (varnode.cc:448) marks the matched
            // Varnode `Varnode::mapped`.  That `mapped` bit is load-bearing for the
            // EARLY mapping: it pins the dynamic-hash constant as explicit storage so
            // it survives the merge/copy-propagation passes that run before the LATE
            // mapping + render (the C++ class comment, coreaction.cc, calls this the
            // whole point of the early pass).  Without it the COPY carrying the
            // equated constant is propagated away, the late `findVarnode` finds
            // nothing, and the forced display format is never applied.  The binding
            // (symbol id) goes on the Varnode so this stays idempotent across passes;
            // the HighVariable mirror (read by the printer) is refreshed when present.
            if let Some(v) = self.vbank.get_mut(vn) {
                v.set_kuna_symbol_entry(sym_id);
            }
            if let Some(high) = self.vbank.get(vn).and_then(|v| v.get_high()) {
                if let Some(h) = self.high_bank.get_mut(high) {
                    h.set_kuna_equate_symbol(sym_id);
                }
            }
            return Ok(true);
        }
        crate::kuna_dynamiclocals::bind(self, vn, entry)
    }

    /// Refresh the dynamic symbol on the final high, following an inserted CAST.
    pub fn attempt_dynamic_mapping_late(
        &mut self,
        entry: &crate::database::SymbolEntry,
    ) -> KunaResult<bool> {
        use crate::database::symbol_category;
        // Read the symbol's identity, category, name (for the warning), and size up
        // front (snapshot so the `&mut self` DynamicHash search below does not alias
        // the scope borrow).
        let sym_id = entry.symbol;
        let (category, sym_name, sym_name_undefined) = {
            let localmap = match self.localmap.as_ref() {
                Some(l) => l,
                None => return Ok(false), // no local scope: nothing dynamic to map
            };
            let sym = localmap.database().symbol(sym_id);
            (
                sym.get_category(),
                sym.get_name().to_string(),
                sym.is_name_undefined(),
            )
        };
        if category == symbol_category::UNION_FACET {
            return self.apply_union_facet(entry);
        }
        let first_use = entry.get_first_use_address();
        let hash = entry.get_hash();
        let mut dhash = crate::dynamic::DynamicHash::new();
        let vn = match dhash.find_varnode(self, &first_use, hash) {
            Some(v) => v,
            None => return Ok(false),
        };
        if category == symbol_category::EQUATE {
            if self.vn_high_has_dynamic_binding(vn) {
                return Ok(false);
            }
            // C++ `setSymbolEntry` marks the Varnode `Varnode::mapped` (varnode.cc:448)
            // and binds the entry; mirror both here as in the early arm
            // (`attempt_dynamic_mapping`) so the re-run stays idempotent.
            if let Some(v) = self.vbank.get_mut(vn) {
                v.set_kuna_symbol_entry(sym_id);
            }
            if let Some(high) = self.vbank.get(vn).and_then(|v| v.get_high()) {
                if let Some(h) = self.high_bank.get_mut(high) {
                    h.set_kuna_equate_symbol(sym_id);
                }
            }
            return Ok(true);
        }
        let vn_size = self.vbank.get(vn).map(|v| v.get_size()).unwrap_or(0);
        if vn_size != entry.get_size() {
            let mut s = String::from("Unable to use symbol ");
            if !sym_name_undefined {
                s.push_str(&sym_name);
                s.push(' ');
            }
            s.push_str(": Size does not match variable it labels");
            self.warning_header(&s);
            return Ok(false);
        }
        // When vn is implied, use the explicit varnode on the other side of a CAST.
        let mut vn = vn;
        if self.vbank.get(vn).map(|v| v.is_implied()).unwrap_or(false) {
            let mut newvn: Option<VarnodeId> = None;
            let v = self.vbank.get(vn);
            let written = v.map(|v| v.is_written()).unwrap_or(false);
            let def = v.and_then(|v| v.get_def());
            if written && def.and_then(|d| self.obank.get(d)).map(|o| o.code()) == Some(OpCode::CPUI_CAST) {
                newvn = def.and_then(|d| self.obank.get(d)).and_then(|o| o.get_in(0));
            } else {
                let mut it = self.vbank.get(vn).map(|v| v.descend_iter().collect::<Vec<_>>()).unwrap_or_default();
                if it.len() == 1 {
                    let castop = it.pop().unwrap();
                    if self.obank.get(castop).map(|o| o.code()) == Some(OpCode::CPUI_CAST) {
                        newvn = self.obank.get(castop).and_then(|o| o.get_out());
                    }
                }
            }
            if let Some(nv) = newvn {
                if self.vbank.get(nv).map(|v| v.is_explicit()).unwrap_or(false) {
                    vn = nv;
                }
            }
        }

        crate::kuna_dynamiclocals::bind(self, vn, entry)
    }

    /// The forced integer display format of the equate-Symbol bound to `vn`'s
    /// HighVariable (`vn->getHigh()->getSymbol()->getDisplayFormat()`, the value
    /// `PrintC::push_integer` reads at printc.cc:1376).  `0` (no override) when
    /// there is no bound equate Symbol — including the no-local-scope case.
    pub fn vn_high_display_format(&self, vn: VarnodeId) -> uint4 {
        let sym = match self.vn_high_equate_symbol(vn) {
            Some(s) => s,
            None => return 0,
        };
        match self.localmap.as_ref() {
            Some(lm) => lm.database().symbol(sym).get_display_format(),
            None => 0,
        }
    }
}

/// A field-split read view used by [`Funcdata::with_high_split`]: implements
/// [`HighContext`] borrowing only `vbank`/`obank`, so the sibling `high_bank`
/// field stays mutably borrowable.
impl Funcdata {
    /// (kuna `sitetypelock`) Is the SSA value produced at `out` never joined
    /// with a value not derived from it? A per-site output lock is honest only
    /// then: if `out`'s value reaches a MULTIEQUAL alongside a foreign input (a
    /// parameter, global, different allocation, or LOAD), the forced type would
    /// propagate across the phi and mislabel the merged variable — so the
    /// client refuses such a site rather than lock it. High-independent: it
    /// reads the def-use graph, which is in SSA form by type-recovery time.
    pub(crate) fn site_value_is_pure(&self, out: VarnodeId) -> bool {
        use std::collections::HashSet;
        // Forward value-carrier set: `out` and everything a COPY/INDIRECT/phi
        // forwards its value to.
        let mut carriers: HashSet<VarnodeId> = HashSet::new();
        carriers.insert(out);
        let mut work = vec![out];
        let mut phis: Vec<OpId> = Vec::new();
        let mut guard = 0u32;
        while let Some(x) = work.pop() {
            guard += 1;
            if guard > 8192 {
                return false; // pathological graph — refuse conservatively
            }
            let Some(v) = self.vbank.get(x) else { continue };
            for op in v.descend_iter() {
                let Some(o) = self.obank.get(op) else { continue };
                match o.code() {
                    OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT => {
                        if o.get_in(0) == Some(x) {
                            if let Some(out2) = o.get_out() {
                                if carriers.insert(out2) {
                                    work.push(out2);
                                }
                            }
                        }
                    }
                    OpCode::CPUI_MULTIEQUAL => {
                        phis.push(op);
                        if let Some(out2) = o.get_out() {
                            if carriers.insert(out2) {
                                work.push(out2);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // Every phi that carries `out`'s value must take ALL its inputs from
        // values derived from `out`; a foreign sibling input makes the join
        // ambiguous.
        let mut memo = std::collections::HashMap::new();
        for op in phis {
            let Some(o) = self.obank.get(op) else { continue };
            for k in 0..o.num_input() {
                if let Some(ik) = o.get_in(k) {
                    if !derives_from_banks(&self.vbank, &self.obank, ik, out, &mut memo, 0) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// (kuna `sitetypelock`) Does the HighVariable with members `insts` hold a
/// member foreign to the per-call-site lock on `lock_vn`? A member is foreign
/// when it is wider than the lock, or does not reach `lock_vn` through only
/// same-value edges ([`derives_from_banks`]). Shared by the two `HighContext`
/// bank views so `get_type_representative` can demote a dishonest site lock.
pub(crate) fn high_has_foreign_member_banks(
    vbank: &VarnodeBank,
    obank: &PcodeOpBank,
    insts: &[VarnodeId],
    lock_vn: VarnodeId,
    lock_size: int4,
) -> bool {
    let mut memo: std::collections::HashMap<VarnodeId, bool> = std::collections::HashMap::new();
    for &m in insts {
        if m == lock_vn {
            continue;
        }
        if vbank.get(m).map(|mv| mv.get_size() > lock_size).unwrap_or(true) {
            return true;
        }
        if !derives_from_banks(vbank, obank, m, lock_vn, &mut memo, 0) {
            return true;
        }
    }
    false
}

/// The longest same-value chain [`derives_from_banks`] walks before reporting
/// foreign — copy/phi chains in allocation flow are short; the bound only
/// stops a pathological cycle.
const SITE_DERIVE_DEPTH_CAP: u32 = 48;

/// `true` when `n` is `src` or reaches it through only same-value edges: a
/// COPY/INDIRECT of a deriving value, or a MULTIEQUAL every input of which
/// derives. An input/constant/global, a different call output, a LOAD, or a
/// phi mixing such a value in is NOT deriving.
fn derives_from_banks(
    vbank: &VarnodeBank,
    obank: &PcodeOpBank,
    n: VarnodeId,
    src: VarnodeId,
    memo: &mut std::collections::HashMap<VarnodeId, bool>,
    depth: u32,
) -> bool {
    if n == src {
        return true;
    }
    if depth > SITE_DERIVE_DEPTH_CAP {
        return false;
    }
    if let Some(&b) = memo.get(&n) {
        return b;
    }
    memo.insert(n, false); // cycle guard: a value on the recursion stack is foreign
    let res = (|| {
        let v = vbank.get(n)?;
        if v.is_constant() || v.is_input() || !v.is_written() {
            return Some(false);
        }
        let o = obank.get(v.get_def()?)?;
        Some(match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT => o
                .get_in(0)
                .map(|i0| derives_from_banks(vbank, obank, i0, src, memo, depth + 1))
                .unwrap_or(false),
            OpCode::CPUI_MULTIEQUAL => (0..o.num_input()).all(|k| {
                o.get_in(k)
                    .map(|ik| derives_from_banks(vbank, obank, ik, src, memo, depth + 1))
                    .unwrap_or(false)
            }),
            _ => false,
        })
    })()
    .unwrap_or(false);
    memo.insert(n, res);
    res
}

pub(crate) struct HighReadView<'a> {
    vbank: &'a VarnodeBank,
    obank: &'a PcodeOpBank,
}

impl<'a> HighReadView<'a> {
    /// Build the read view from the two banks (the `funcdata_merge` bridge uses
    /// this for the bank-merge field-split, mirroring [`Funcdata::with_high_split`]).
    pub(crate) fn new(vbank: &'a VarnodeBank, obank: &'a PcodeOpBank) -> HighReadView<'a> {
        HighReadView { vbank, obank }
    }
}

impl<'a> HighContext for HighReadView<'a> {
    fn high_has_foreign_member(
        &self,
        insts: &[VarnodeId],
        lock_vn: VarnodeId,
        lock_size: int4,
    ) -> bool {
        high_has_foreign_member_banks(self.vbank, self.obank, insts, lock_vn, lock_size)
    }
    fn vn_view(&self, vn: VarnodeId) -> VarnodeView {
        let v = self.vbank.get(vn).expect("vn_view: stale vn");
        let space_internal = v
            .get_addr()
            .get_space()
            .map(|s| s.get_type() == kuna_base::space::spacetype::IPTR_INTERNAL)
            .unwrap_or(false);
        let def_time = v
            .get_def()
            .and_then(|op| self.obank.get(op))
            .map(|o| o.get_time())
            .unwrap_or(0);
        VarnodeView {
            flags: v.get_flags(),
            size: v.get_size(),
            type_: std::rc::Rc::clone(v.get_type()),
            type_lock: v.is_type_lock(),
            site_locked: v.is_site_locked(),
            merge_group: v.get_merge_group(),
            written: v.is_written(),
            def_time,
            space_internal,
            create_index: v.get_create_index(),
        }
    }
    fn vn_type_view(&self, vn: VarnodeId) -> VarnodeTypeView {
        self.vbank.get(vn).expect("vn_type_view: stale vn").into()
    }
    fn vn_merge_group(&self, vn: VarnodeId) -> int2 {
        self.vbank.get(vn).expect("vn_merge_group: stale vn").get_merge_group()
    }
    fn vn_flags(&self, vn: VarnodeId) -> uint4 {
        self.vbank.get(vn).expect("vn_flags: stale vn").get_flags()
    }
    fn vn_cover(&self, vn: VarnodeId) -> Option<&Cover> {
        self.vbank.get(vn).and_then(|v| v.cover())
    }
    fn vn_has_cover(&self, vn: VarnodeId) -> bool {
        self.vbank.get(vn).map(|v| v.has_cover()).unwrap_or(false)
    }
    fn vn_name_view(&self, vn: VarnodeId) -> CompareNameView {
        let v = self.vbank.get(vn).expect("vn_name_view: stale vn");
        let space_internal = v
            .get_addr()
            .get_space()
            .map(|s| s.get_type() == kuna_base::space::spacetype::IPTR_INTERNAL)
            .unwrap_or(false);
        let def_time = v
            .get_def()
            .and_then(|op| self.obank.get(op))
            .map(|o| o.get_time())
            .unwrap_or(0);
        CompareNameView {
            name_lock: v.is_name_lock(),
            unaffected: v.is_unaffected(),
            persist: v.is_persist(),
            input: v.is_input(),
            addr_tied: v.is_addr_tied(),
            proto_partial: v.is_proto_partial(),
            space_internal,
            written: v.is_written(),
            def_time,
        }
    }
    fn vn_loc_view(&self, vn: VarnodeId) -> VarnodeViewLoc {
        let v = self.vbank.get(vn).expect("vn_loc_view: stale vn");
        VarnodeViewLoc { addr: v.get_addr().clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    use kuna_base::address::Address;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };
    use kuna_num::opcodes::OpCode;

    use crate::dtype::{type_metatype, Datatype};
    use crate::context::{ArchContext, TypeOp};

    /// Build an AddrSpaceManager with constant/unique/ram spaces, mirroring the
    /// op.rs/block.rs test harness.
    fn build_manager() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m
    }

    fn ram_space(fd: &Funcdata) -> Rc<AddrSpace> {
        Rc::clone(fd.glb.manage().get_space_by_name("ram").unwrap())
    }

    fn build_fd() -> Funcdata {
        let manage = build_manager();
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap()
    }

    fn unk_type() -> Rc<Datatype> {
        Rc::new(Datatype::new(4, type_metatype::TYPE_UNKNOWN))
    }

    #[test]
    fn adjacent_members_follow_their_high_and_keep_their_class_order() {
        use crate::cover::{Cover, PcodeOpSet};
        use crate::variable::HighIntersectTest;

        let mut fd = build_fd();
        let mut cache = HighIntersectTest::new(PcodeOpSet::new(Box::new(Vec::new), Box::new(|_, _| true)));
        cache.adjacent_members = Some(Default::default());
        let ram = ram_space(&fd);
        let mut order = Vec::new();
        let mut root = None;
        let mut snapshot = None;
        for i in 0..203 {
            let vn = fd.new_varnode(4, &Address::new(Rc::clone(&ram), 0x100 + 4 * i), Some(unk_type()));
            let next = fd.high_bank_mut().new_high(vn);
            fd.vbank_mut().get_mut(vn).unwrap().set_high(next, 0);
            let keep_root = matches!(i, 95 | 153);
            let high = match root {
                None => next,
                Some(prev) if keep_root => {
                    fd.bank_merge_members(prev, next, true, &mut cache).unwrap();
                    prev
                }
                Some(prev) => {
                    fd.bank_merge_members(next, prev, true, &mut cache).unwrap();
                    next
                }
            };
            if keep_root {
                order.push(vn);
            } else {
                order.insert(0, vn);
            }
            root = Some(high);
            if i == 70 {
                let v = fd.vbank_mut().get_mut(vn).unwrap();
                v.set_cover(Cover::new());
                snapshot = Some((v.clone(), high));
                v.clear_cover();
            }
            if i == 180 {
                cache.adjacent_members = None;
            }
            if let Some(state) = &cache.adjacent_members {
                assert_eq!(state.owner.is_some(), i >= 64 && !keep_root);
            }
            for (group, &v) in order.iter().enumerate() {
                let value = fd.vbank().get(v).unwrap();
                assert_eq!(value.get_high(), Some(high));
                assert_eq!(value.get_merge_group(), group as i16);
            }
        }
        let (snapshot, original) = snapshot.unwrap();
        assert_eq!(snapshot.get_high(), Some(original));
        assert_eq!(snapshot.get_merge_group(), 0);
        assert!(snapshot.cover().is_some());
    }

    #[test]
    fn construction_sets_up_containers() {
        let fd = build_fd();
        assert_eq!(fd.get_name(), "func");
        assert_eq!(fd.get_size(), 0x40);
        assert_eq!(fd.num_varnodes(), 0);
        assert!(fd.obank().empty());
        // Two graph roots exist.
        assert_eq!(fd.bblocks_get_size(), 0);
        assert_eq!(fd.sblocks_get_size(), 0);
        // Default flags clear.
        assert!(!fd.is_proc_started());
        assert!(!fd.is_high_on());
        assert!(fd.has_no_struct_blocks());
    }

    #[test]
    fn flag_toggles_match_cpp_masks() {
        let mut fd = build_fd();
        fd.set_no_code(true);
        assert!(fd.has_no_code());
        fd.set_no_code(false);
        assert!(!fd.has_no_code());

        // jumptable recovery toggle clears/sets the *dont* bit (inverse sense).
        fd.set_jumptable_recovery(true);
        assert_eq!(fd.flags & funcdata_flags::jumptablerecovery_dont, 0);
        fd.set_jumptable_recovery(false);
        assert_ne!(fd.flags & funcdata_flags::jumptablerecovery_dont, 0);

        assert!(fd.start_type_recovery()); // first call -> true
        assert!(!fd.start_type_recovery()); // already started -> false
        assert!(fd.has_type_recovery_started());
    }

    #[test]
    fn create_index_phases_track_vbank() {
        let mut fd = build_fd();
        let ram = ram_space(&fd);
        let ct = unk_type();
        // Create a few free varnodes to advance the create index.
        let _ = fd.vbank.create(4, Address::new(Rc::clone(&ram), 0x40), Rc::clone(&ct));
        let _ = fd.vbank.create(4, Address::new(Rc::clone(&ram), 0x44), Rc::clone(&ct));
        let ci = fd.vbank.get_create_index();
        assert_eq!(ci, 2);
        fd.start_clean_up();
        assert_eq!(fd.get_clean_up_index(), 2);
        fd.start_cast_phase();
        assert_eq!(fd.get_cast_phase_index(), 2);
    }

    /// Build a basic block holding `n` ops, returning (block id, op ids in order).
    fn make_block_with_ops(fd: &mut Funcdata, n: int4) -> (BlockId, Vec<OpId>) {
        let root = fd.bblocks_root();
        let bl = fd.bblocks.new_block_basic(root);
        let ram = ram_space(fd);
        let mut ops = Vec::new();
        for i in 0..n {
            let pc = Address::new(Rc::clone(&ram), 0x1000 + i as u64 * 4);
            let op = fd.obank.create_at(2, pc);
            // Give the op an opcode so code() works (COPY = harmless).
            fd.obank.change_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.bb_insert_op(op, bl, None); // append at end
            ops.push(op);
        }
        (bl, ops)
    }

    #[test]
    fn bb_insert_append_order_and_links() {
        let mut fd = build_fd();
        let (bl, ops) = make_block_with_ops(&mut fd, 3);
        assert_eq!(fd.bb_op_len(bl), 3);
        assert_eq!(fd.bb_op_head(bl), Some(ops[0]));
        assert_eq!(fd.bb_op_tail(bl), Some(ops[2]));
        // List order matches insertion order.
        assert_eq!(fd.bb_ops(bl), ops);
        // Orders are strictly increasing (insert assigns midpoints / setOrder).
        let orders: Vec<uintm> = ops
            .iter()
            .map(|&o| fd.obank.get(o).unwrap().get_seq_num().get_order())
            .collect();
        assert!(orders[0] < orders[1] && orders[1] < orders[2]);
    }

    #[test]
    fn bb_insert_before_middle() {
        let mut fd = build_fd();
        let (bl, ops) = make_block_with_ops(&mut fd, 3);
        // Insert a new op before ops[1].
        let ram = ram_space(&fd);
        let pc = Address::new(ram, 0x2000);
        let newop = fd.obank.create_at(1, pc);
        fd.obank.change_opcode(newop, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
        fd.bb_insert_op(newop, bl, Some(ops[1]));
        assert_eq!(fd.bb_op_len(bl), 4);
        assert_eq!(fd.bb_ops(bl), vec![ops[0], newop, ops[1], ops[2]]);
        // The inserted op is ordered between ops[0] and ops[1].
        let o0 = fd.obank.get(ops[0]).unwrap().get_seq_num().get_order();
        let on = fd.obank.get(newop).unwrap().get_seq_num().get_order();
        let o1 = fd.obank.get(ops[1]).unwrap().get_seq_num().get_order();
        assert!(o0 < on && on < o1);
    }

    #[test]
    fn bb_insert_preserves_order_between_odd_neighbors() {
        for (left, right) in [(5, 7), (5, 9), (uintm::MAX - 2, uintm::MAX)] {
            let mut fd = build_fd();
            let (bl, ops) = make_block_with_ops(&mut fd, 2);
            fd.obank.get_mut(ops[0]).unwrap().set_order(left);
            fd.obank.get_mut(ops[1]).unwrap().set_order(right);
            let newop = fd.obank.create_at(1, Address::new(ram_space(&fd), 0x2000));
            fd.obank.change_opcode(newop, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.bb_insert_op(newop, bl, Some(ops[1]));
            let middle = fd.obank.get(newop).unwrap().get_seq_num().get_order();
            assert!(left < middle && middle < right, "{left} < {middle} < {right}");
            assert_eq!(fd.bb_ops(bl), vec![ops[0], newop, ops[1]]);
            assert_eq!(fd.obank.get(ops[0]).unwrap().get_seq_num().get_order(), left);
            assert_eq!(fd.obank.get(ops[1]).unwrap().get_seq_num().get_order(), right);
        }
    }

    #[test]
    fn bb_insert_natural_gap_exhaustion_keeps_distinct_cover_points() {
        let mut fd = build_fd();
        let (block, ops) = make_block_with_ops(&mut fd, 2);
        fd.bb_set_order(block);
        let left = ops[0];
        let mut right = ops[1];
        loop {
            let a = fd.obank.get(left).unwrap().get_seq_num().get_order();
            let b = fd.obank.get(right).unwrap().get_seq_num().get_order();
            if b - a <= 3 { break; }
            let inserted = fd.obank.create_at(1, Address::new(ram_space(&fd), 0x2000));
            fd.obank.change_opcode(inserted, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.bb_insert_op(inserted, block, Some(right));
            right = inserted;
        }
        for _ in 0..2 {
            let inserted = fd.obank.create_at(1, Address::new(ram_space(&fd), 0x2000));
            fd.obank.change_opcode(inserted, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.bb_insert_op(inserted, block, Some(right));
        }
        assert_strict_block_order(&fd, block);
        let covers: Vec<_> = fd.bb_ops(block).iter()
            .map(|id| fd.op_cover_point_pub(*id).get_uindex()).collect();
        assert!(covers.windows(2).all(|pair| pair[0] < pair[1]));
    }

    fn assert_strict_block_order(fd: &Funcdata, block: BlockId) {
        let orders: Vec<_> = fd.bb_ops(block).into_iter()
            .map(|id| fd.obank.get(id).unwrap().get_seq_num().get_order()).collect();
        assert!(orders.windows(2).all(|pair| pair[0] < pair[1]), "{orders:?}");
    }

    #[test]
    fn bb_renumber_refreshes_cached_variable_covers() {
        use crate::p6_variables::merge::MergeContext;
        let mut fd = build_fd();
        let root = fd.bblocks_root();
        let block = fd.bblocks.new_block_basic(root);
        let ram = ram_space(&fd);
        let ops = [
            fd.new_op(1, Address::new(Rc::clone(&ram), 0x1000)),
            fd.new_op(1, Address::new(ram, 0x1004)),
        ];
        for op in ops {
            fd.op_set_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.bb_insert_op(op, block, None);
        }
        let value = fd.new_unique_out(4, ops[0]).unwrap();
        fd.new_unique_out(4, ops[1]).unwrap();
        let constant = fd.new_constant(4, 7);
        fd.op_set_input(ops[0], constant, 0).unwrap();
        fd.op_set_input(ops[1], value, 0).unwrap();
        fd.set_high_level();
        let high = fd.vbank.get(value).unwrap().get_high().unwrap();
        MergeContext::bank_update_cover(&mut fd, high);
        let original = fd.vbank.get(value).unwrap().cover().unwrap().clone();
        assert!(!fd.vbank.get(value).unwrap().is_cover_dirty_flag());
        assert!(!fd.high_bank.get(high).unwrap().is_cover_dirty());

        let previous_order = fd.obank.get(ops[0]).unwrap().get_seq_num().get_order();
        let mut right = ops[1];
        for _ in 0..64 {
            let inserted = fd.new_op(1, Address::new(ram_space(&fd), 0x1010));
            fd.op_set_opcode(inserted, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.op_set_input(inserted, constant, 0).unwrap();
            fd.new_unique_out(4, inserted).unwrap();
            fd.bb_insert_op(inserted, block, Some(right));
            right = inserted;
            if fd.obank.get(ops[0]).unwrap().get_seq_num().get_order() != previous_order {
                break;
            }
        }
        assert_ne!(fd.obank.get(ops[0]).unwrap().get_seq_num().get_order(), previous_order);
        assert!(fd.vbank.get(value).unwrap().is_cover_dirty_flag());
        assert!(fd.high_bank.get(high).unwrap().is_cover_dirty());
        MergeContext::bank_update_cover(&mut fd, high);
        let rebuilt = fd.vbank.get(value).unwrap().cover().unwrap();
        assert_ne!(format!("{original:?}"), format!("{rebuilt:?}"));
        let cover = rebuilt.get_cover_block(fd.block_index_pub(block));
        assert_eq!(cover.get_start().unwrap().get_uindex(), fd.op_cover_point_pub(ops[0]).get_uindex());
        assert_eq!(cover.get_stop().unwrap().get_uindex(), fd.op_cover_point_pub(ops[1]).get_uindex());
    }

    #[test]
    fn bb_append_past_order_space_renumbers_rarely() {
        let mut fd = build_fd();
        let (block, _) = make_block_with_ops(&mut fd, 1);
        let start = fd.affecting_ops_revision();
        for i in 0..200_000u64 {
            let op = fd.obank.create_at(1, Address::new(ram_space(&fd), 0x2000 + i));
            fd.obank.change_opcode(op, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.bb_insert_op(op, block, None);
        }
        assert_strict_block_order(&fd, block);
        let renumbers = fd.affecting_ops_revision() - start;
        assert!(renumbers <= 16, "{renumbers} renumbers");
    }

    #[test]
    fn bb_leading_phis_share_the_gap_before_the_first_op() {
        let mut fd = build_fd();
        let (block, ops) = make_block_with_ops(&mut fd, 2);
        let start = fd.affecting_ops_revision();
        let mut expected = Vec::new();
        for _ in 0..4096 {
            let phi = fd.new_op(2, Address::new(ram_space(&fd), 0x1000));
            fd.op_set_opcode_code(phi, OpCode::CPUI_MULTIEQUAL);
            fd.op_insert_begin(phi, block);
            expected.push(phi);
        }
        expected.reverse();
        for &phi in &expected {
            assert_eq!(fd.op_cover_point_pub(phi).get_uindex(), 0);
        }
        let copy = fd.new_op(1, Address::new(ram_space(&fd), 0x1000));
        fd.op_set_opcode_code(copy, OpCode::CPUI_COPY);
        fd.op_insert_begin(copy, block);
        expected.push(copy);
        expected.extend(ops);
        assert_eq!(fd.bb_ops(block), expected);
        assert_strict_block_order(&fd, block);
        assert_eq!(fd.affecting_ops_revision(), start);

        // Inserting between two adjacent markers still needs a full renumber.
        let middle = fd.new_op(2, Address::new(ram_space(&fd), 0x1000));
        fd.op_set_opcode_code(middle, OpCode::CPUI_MULTIEQUAL);
        fd.bb_insert_op(middle, block, Some(expected[1]));
        expected.insert(1, middle);
        assert_eq!(fd.bb_ops(block), expected);
        assert_strict_block_order(&fd, block);
        assert_eq!(fd.affecting_ops_revision(), start + 1);
    }

    #[test]
    fn bb_indirect_guards_share_the_gap_before_their_effect() {
        let mut manage = build_manager();
        manage.insert_space(Rc::new(kuna_base::space::IopSpace::new(3))).unwrap();
        let entry = Address::new(Rc::clone(manage.get_space_by_name("ram").unwrap()), 0x1000);
        let arch = Rc::new(ArchContext::new(manage));
        let mut fd = Funcdata::new("func", "func", arch, entry, 0x10000000, 0x40).unwrap();
        let (block, ops) = make_block_with_ops(&mut fd, 2);
        let effect = ops[1];
        let start = fd.affecting_ops_revision();
        let mut expected = vec![ops[0]];
        for _ in 0..4096 {
            let guard = fd.new_op(2, Address::new(ram_space(&fd), 0x1004));
            fd.op_set_opcode_code(guard, OpCode::CPUI_INDIRECT);
            let iop = fd.new_varnode_iop(effect);
            fd.op_set_input(guard, iop, 1).unwrap();
            fd.op_insert_before(guard, effect);
            expected.push(guard);
        }
        expected.push(effect);
        let copy = fd.new_op(1, Address::new(ram_space(&fd), 0x1004));
        fd.op_set_opcode_code(copy, OpCode::CPUI_COPY);
        fd.op_insert_before(copy, effect);
        expected.insert(1, copy);
        assert_eq!(fd.bb_ops(block), expected);
        assert_strict_block_order(&fd, block);
        assert_eq!(fd.affecting_ops_revision(), start);
        let at = fd.op_cover_point_pub(effect).get_uindex();
        for &guard in &expected[2..expected.len() - 1] {
            assert_eq!(fd.op_cover_point_pub(guard).get_uindex(), at);
        }
    }

    #[test]
    fn bb_insert_repeated_positions_preserve_list_and_cover_order() {
        let mut fd = build_fd();
        let (block, mut expected) = make_block_with_ops(&mut fd, 128);
        let mut state = 17u32;
        for i in 0..2000 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let at = state as usize % (expected.len() + 1);
            let inserted = fd.obank.create_at(1, Address::new(ram_space(&fd), 0x2000 + i));
            fd.obank.change_opcode(inserted, TypeOp::new(OpCode::CPUI_COPY, 0, "COPY"));
            fd.bb_insert_op(inserted, block, expected.get(at).copied());
            expected.insert(at, inserted);
            if i % 128 == 0 {
                assert_strict_block_order(&fd, block);
            }
        }
        assert_eq!(fd.bb_ops(block), expected);
        assert_strict_block_order(&fd, block);
        let covers: Vec<_> = expected.iter().map(|id| fd.op_cover_point_pub(*id).get_uindex()).collect();
        assert!(covers.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn bb_remove_op_fixes_links() {
        let mut fd = build_fd();
        let (bl, ops) = make_block_with_ops(&mut fd, 3);
        // Remove the middle op.
        fd.bb_remove_op(bl, ops[1]);
        assert_eq!(fd.bb_op_len(bl), 2);
        assert_eq!(fd.bb_ops(bl), vec![ops[0], ops[2]]);
        assert_eq!(fd.bb_op_head(bl), Some(ops[0]));
        assert_eq!(fd.bb_op_tail(bl), Some(ops[2]));
        // Removed op has no parent.
        assert_eq!(fd.obank.get(ops[1]).unwrap().get_parent(), None);

        // Remove head.
        fd.bb_remove_op(bl, ops[0]);
        assert_eq!(fd.bb_op_head(bl), Some(ops[2]));
        assert_eq!(fd.bb_op_tail(bl), Some(ops[2]));
        // Remove last remaining.
        fd.bb_remove_op(bl, ops[2]);
        assert!(fd.bb_empty_op(bl));
        assert_eq!(fd.bb_op_head(bl), None);
        assert_eq!(fd.bb_op_tail(bl), None);
    }

    #[test]
    fn branchind_marks_switch_out() {
        use crate::op::pcodeop_flags;
        let mut fd = build_fd();
        let root = fd.bblocks_root();
        let bl = fd.bblocks.new_block_basic(root);
        let ram = ram_space(&fd);
        let op = fd.obank.create_at(1, Address::new(ram, 0x1000));
        // The W6 TypeOp for BRANCHIND carries the `branch` flag; replicate it so
        // is_branch()/code() drive the f_switch_out mark in bb_insert_op.
        fd.obank.change_opcode(
            op,
            TypeOp::new(OpCode::CPUI_BRANCHIND, pcodeop_flags::branch, "BRANCHIND"),
        );
        fd.bb_insert_op(op, bl, None);
        assert!(fd.bblocks.block(bl).is_switch_out());
    }

    #[test]
    fn clear_resets_ir_and_flags() {
        let mut fd = build_fd();
        let (_bl, _ops) = make_block_with_ops(&mut fd, 2);
        fd.set_flag_raw(funcdata_flags::processing_started | funcdata_flags::highlevel_on);
        assert!(fd.is_proc_started());
        fd.clear();
        assert!(!fd.is_proc_started());
        assert!(!fd.is_high_on());
        assert!(fd.obank().empty());
        assert_eq!(fd.num_varnodes(), 0);
        // bblocks reset to a fresh empty graph.
        assert_eq!(fd.bblocks_get_size(), 0);
    }

    // ---- W7 HighVariable / Cover wiring ----------------------------------

    /// Create a coverable (insert-flagged) register varnode at the given offset,
    /// with the given datatype, returning its id.  Mirrors the post-heritage
    /// "real" varnode the merge phase sees.
    fn make_insert_vn(fd: &mut Funcdata, off: u64, ct: Rc<Datatype>) -> VarnodeId {
        let ram = ram_space(fd);
        let id = fd.vbank.create(ct.get_size(), Address::new(ram, off), ct);
        // Mark inserted (output of an op / input) so hasCover() is true.
        fd.vbank.get_mut(id).unwrap().set_insert_for_test();
        id
    }

    #[test]
    fn set_high_level_assigns_a_high_to_each_varnode() {
        let mut fd = build_fd();
        let v1 = make_insert_vn(&mut fd, 0x40, unk_type());
        let v2 = make_insert_vn(&mut fd, 0x48, unk_type());
        assert!(!fd.is_high_on());
        fd.set_high_level();
        assert!(fd.is_high_on());
        // Each non-annotation varnode got a HighVariable.
        assert!(fd.vbank.get(v1).unwrap().get_high().is_some());
        assert!(fd.vbank.get(v2).unwrap().get_high().is_some());
        assert_eq!(fd.high_bank().num_highs(), 2);
        // Distinct highs, in creation order (HighVariableId order).
        assert_ne!(
            fd.vbank.get(v1).unwrap().get_high(),
            fd.vbank.get(v2).unwrap().get_high()
        );
    }

    #[test]
    fn build_dynamic_symbol_guards_and_equate_format_accessors() {
        // The DynamicHash/equate-Symbol creation path needs a local scope + a
        // live decompiled IR (exercised end-to-end by the `force varnode` console
        // command); here we cover the C++ guard arms (`!isHighOn()` /
        // `isTypeLock()`) and the merged-tree `vn->getHigh()->getSymbol()`
        // display-format stand-in accessors (vn_high_equate_symbol /
        // vn_high_display_format), which return the no-equate sentinel until
        // build_dynamic_symbol binds one.
        let mut fd = build_fd();
        let c = fd.new_constant(4, 0xaa);
        let unk = unk_type();

        // !isHighOn() -> "Cannot create dynamic symbols until decompile has completed".
        assert!(!fd.is_high_on());
        let err = fd
            .build_dynamic_symbol(c, 8, Rc::clone(&unk))
            .expect_err("must reject before high-level");
        assert!(err.explain().contains("decompile has completed"));

        fd.set_high_level();
        // No equate symbol bound yet: the stand-in accessors report "none"/0.
        assert!(fd.vn_high_equate_symbol(c).is_none());
        assert_eq!(fd.vn_high_display_format(c), 0);

        // isTypeLock() -> "Trying to build dynamic symbol on locked varnode".
        fd.vbank.get_mut(c).unwrap().set_flags_pub(crate::varnode::varnode_flags::typelock);
        let err = fd
            .build_dynamic_symbol(c, 8, unk)
            .expect_err("must reject a type-locked varnode");
        assert!(err.explain().contains("locked varnode"));
    }

    /// (ghidra Phase 4, review round C2) The DYNAMIC name-recommendation
    /// channel — upstream `ScopeLocal::dynRecommend` +
    /// `recoverNameRecommendationsForSymbols`'s hash loop (varmap.cc:1557).
    ///
    /// This is the mechanism a GUI rename of a variable with hash storage
    /// (anything `requiresDynamicStorage`: a unique-space representative, a
    /// `splitOutMergeGroup` product) comes back through.  Seed a
    /// recommendation keyed on the SAME hash `DynamicHash` computes for a
    /// varnode, apply it, and the varnode's HighVariable must take the
    /// recommended name AND acquire a dynamic Symbol carrying that hash — so
    /// the re-encoded `<localdb>` hands Java a `<mapsym type="dynamic">` it
    /// resolves to the very variable the user renamed.
    #[test]
    fn dynamic_name_recommendation_renames_the_hashed_variable() {
        // A manager WITH a stack space so the Funcdata gets a real ScopeLocal
        // (the recommendation lists live on it).
        let mut m = build_manager();
        let regspc = Rc::new(kuna_base::space::AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "register",
            false,
            8,
            1,
            5,
            kuna_base::space::addrspace_flags::hasphysical,
            1,
            1,
        ));
        m.insert_space(Rc::clone(&regspc)).unwrap();
        m.insert_space(Rc::new(kuna_base::space::SpacebaseSpace::new(
            "stack", 6, 8, &regspc, 1, true, false,
        )))
        .unwrap();
        let glb = Rc::new(ArchContext::new(m));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let entry = Address::new(ram, 0x1000);
        let mut fd = Funcdata::new("func", "func", glb, entry, 0x10000000, 0x40).unwrap();
        assert!(fd.get_scope_local().is_some(), "fixture must have a local scope");
        let rs = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let root = fd.bblocks_root_pub();
        let bl = fd.bblocks_mut().new_block_basic(root);
        fd.bblocks_mut().set_start_block(root, bl);
        // out = in + in, so `out` is a written varnode the hasher can key on.
        let a = fd.new_varnode(4, &Address::new(Rc::clone(&rs), 0x100), None);
        let a = fd.set_input_varnode(a).unwrap();
        let op = fd.new_op(2, Address::new(Rc::clone(&rs), 0x1000));
        fd.op_set_opcode(op, crate::context::TypeOp::new(OpCode::CPUI_INT_ADD, 0, "ADD"));
        let out = fd.new_varnode_out(4, &Address::new(Rc::clone(&rs), 0x200), op).unwrap();
        fd.op_set_input(op, a, 0).unwrap();
        fd.op_set_input(op, a, 1).unwrap();
        fd.op_insert(op, bl, None);
        fd.structure_reset();
        fd.set_high_level();

        // The hash Java would compute for this variable (same algorithm, same
        // hardcoded budget of 8 — DynamicHash.java:440).
        let (hash, hash_addr) =
            crate::dynamic::dynamic_unique_hash(out, 8, &mut fd).expect("hash");
        assert_ne!(hash, 0, "the fixture varnode must hash uniquely");

        fd.seed_dynamic_recommendations(&[("user_renamed".to_string(), hash_addr, hash)]);
        fd.kuna_apply_dynamic_recommendations();

        let high = fd.vbank().get(out).and_then(|v| v.get_high()).expect("high");
        let h = fd.high_bank().get(high).expect("high present");
        assert_eq!(
            h.kuna_name(),
            Some("user_renamed"),
            "the dynamic recommendation did not name the hashed variable"
        );
        assert!(
            h.kuna_link_symbol().is_some(),
            "the recommendation must also bind a Symbol so the wire carries an id"
        );
        // A second apply is idempotent (the name is already resolved).
        fd.kuna_apply_dynamic_recommendations();
        assert_eq!(
            fd.high_bank().get(high).unwrap().kuna_name(),
            Some("user_renamed")
        );
    }

    #[test]
    fn build_dynamic_local_preserves_inferred_type_and_is_idempotent() {
        let mut manager = build_manager();
        let register = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 5,
            addrspace_flags::hasphysical, 1, 1,
        ));
        manager.insert_space(Rc::clone(&register)).unwrap();
        manager.insert_space(Rc::new(kuna_base::space::SpacebaseSpace::new(
            "stack", 6, 8, &register, 1, true, false,
        ))).unwrap();
        let arch = Rc::new(ArchContext::new(manager));
        let ram = Rc::clone(arch.manage().get_space_by_name("ram").unwrap());
        let mut fd = Funcdata::new(
            "func", "func", arch, Address::new(Rc::clone(&ram), 0x1000), 0, 0x40,
        ).unwrap();
        let root = fd.bblocks_root_pub();
        let block = fd.bblocks_mut().new_block_basic(root);
        let input = fd.new_varnode(4, &Address::new(Rc::clone(&ram), 0x100), None);
        let input = fd.set_input_varnode(input).unwrap();
        let op = fd.new_op(2, Address::new(Rc::clone(&ram), 0x1000));
        fd.op_set_opcode(op, TypeOp::new(OpCode::CPUI_INT_ADD, 0, "ADD"));
        let out = fd.new_varnode_out(4, &Address::new(ram, 0x200), op).unwrap();
        fd.op_set_input(op, input, 0).unwrap();
        fd.op_set_input(op, input, 1).unwrap();
        fd.op_insert(op, block, None);
        fd.structure_reset();
        fd.set_high_level();
        let dtype = fd.vbank().get(out).unwrap().get_type().clone();

        fd.build_dynamic_symbol(out, 8, unk_type()).unwrap();
        let symbol = fd.vbank().get(out).unwrap().kuna_symbol_entry().unwrap();
        assert_eq!(fd.dynamic_symbol_specs().len(), 1);
        assert!(Rc::ptr_eq(fd.vbank().get(out).unwrap().get_type(), &dtype));
        assert!(!fd.vbank().get(out).unwrap().is_type_lock());
        fd.build_dynamic_symbol(out, 8, unk_type()).unwrap();
        assert_eq!(fd.dynamic_symbol_specs().len(), 1);
        assert_eq!(fd.vbank().get(out).unwrap().kuna_symbol_entry(), Some(symbol));
    }

    /// Adversarial (Convert B2): binding a dynamic SymbolEntry to a Varnode marks
    /// it `Varnode::mapped` (the C++ `setSymbolEntry`/`varnode.cc:448` effect that
    /// pins it explicit so the equated COPY survives copy-elimination), and the
    /// binding is the idempotency key — `vn_high_has_dynamic_binding` reports it even
    /// when the Varnode has no HighVariable yet (the early `ActionDynamicMapping`
    /// runs before highs are built; without the Varnode-level key the repeat-apply
    /// pass loops forever).  Generic over any SymbolId — no convert-specific value.
    #[test]
    fn varnode_symbol_entry_binding_marks_mapped_and_is_idempotent() {
        use crate::database::SymbolId;
        let mut fd = build_fd();
        let c = fd.new_constant(4, 0x100);
        // Unbound, no high: not mapped, no dynamic binding.
        assert!(!fd.vbank.get(c).unwrap().is_mapped());
        assert!(fd.vbank.get(c).unwrap().get_high().is_none());
        assert!(!fd.vn_high_has_dynamic_binding(c));
        // Bind an arbitrary symbol id (slotmap default key stands in for any equate).
        let sym: SymbolId = Default::default();
        fd.vbank.get_mut(c).unwrap().set_kuna_symbol_entry(sym);
        // setSymbolEntry marks `mapped` (the B2 copy-elim survival pin) ...
        assert!(fd.vbank.get(c).unwrap().is_mapped());
        // ... and is the idempotency key even with no HighVariable present.
        assert!(fd.vbank.get(c).unwrap().get_high().is_none());
        assert!(fd.vn_high_has_dynamic_binding(c));
        assert_eq!(fd.vbank.get(c).unwrap().kuna_symbol_entry(), Some(sym));
    }

    #[test]
    fn high_get_type_reads_member_datatype() {
        let mut fd = build_fd();
        let int4_ty = Rc::new(Datatype::new(4, type_metatype::TYPE_INT));
        let v = make_insert_vn(&mut fd, 0x40, Rc::clone(&int4_ty));
        fd.set_high_level();
        // The high's type derives from its single member's type (INT).
        let ty = fd.high_get_type(v).expect("high present");
        assert_eq!(ty.get_metatype(), type_metatype::TYPE_INT);
    }

    #[test]
    fn update_varnode_cover_rebuilds_input_def_point() {
        // An input varnode with a single-block cover: its def-point is the input
        // marker in block 0.  Drive the cross-arena cover rebuild.
        let mut fd = build_fd();
        let root = fd.bblocks_root();
        let bl = fd.bblocks.new_block_basic(root);
        // Give the block index 0 (new_block_basic assigns indices in order).
        let _ = bl;
        let ram = ram_space(&fd);
        let v = fd.vbank.create(4, Address::new(ram, 0x40), unk_type());
        // Make it an input + inserted so it has a cover and is non-free.
        fd.vbank.get_mut(v).unwrap().set_insert_for_test();
        fd.vbank.get_mut(v).unwrap().set_input_for_test();
        fd.vbank.get_mut(v).unwrap().calc_cover();
        assert!(fd.vbank.get(v).unwrap().is_cover_dirty_flag());
        fd.update_varnode_cover(v);
        // No longer dirty; the cover now marks the input point in block 0.
        assert!(!fd.vbank.get(v).unwrap().is_cover_dirty_flag());
        let cover = fd.vbank.get(v).unwrap().cover().expect("cover built");
        assert!(!cover.get_cover_block(0).empty());
    }

    fn implied_chain(n: usize) -> (Funcdata, Vec<VarnodeId>, OpId) {
        let mut fd = build_fd();
        let root = fd.bblocks_root();
        let block = fd.bblocks.new_block_basic(root);
        fd.bblocks.block_mut(block).set_index(0);
        let mut values = Vec::new();
        let mut input = fd.new_constant(4, 1);
        for i in 0..n {
            let op = fd.new_op(2, Address::new(ram_space(&fd), 0x1000 + 4 * i as u64));
            fd.op_set_opcode_code(op, OpCode::CPUI_INT_ADD);
            let right = fd.new_constant(4, i as u64);
            fd.op_set_input(op, input, 0).unwrap();
            fd.op_set_input(op, right, 1).unwrap();
            input = fd.new_unique_out(4, op).unwrap();
            values.push(input);
            fd.op_insert_end(op, block);
        }
        let end = fd.new_op(2, Address::new(ram_space(&fd), 0x1000 + 4 * n as u64));
        fd.op_set_opcode_code(end, OpCode::CPUI_RETURN);
        let dest = fd.new_constant(8, 0);
        fd.op_set_input(end, dest, 0).unwrap();
        fd.op_set_input(end, input, 1).unwrap();
        fd.op_insert_end(end, block);
        fd.set_high_level();
        (fd, values, end)
    }

    #[test]
    fn implied_tails_match_the_full_walk_and_expire_between_passes() {
        let (mut fd, values, end) = implied_chain(128);
        for &vn in &values {
            fd.update_varnode_cover(vn);
        }
        let mut tails = ImpliedTails::default();
        for &vn in values.iter().rev() {
            let expected = fd.full_varnode_cover(vn);
            tails.update(&mut fd, vn);
            let v = fd.vbank.get(vn).unwrap();
            assert!(!v.is_cover_dirty_flag());
            assert_eq!(v.cover(), Some(&expected));
            assert!(tails.checked.contains(&vn));
            crate::merge::Merge::mark_implied(&mut fd, vn);
        }
        // Removing the final read does not dirty the whole implied chain.
        // Its first child still holds a clean but stale cover.
        let other = fd.new_constant(4, 42);
        fd.op_set_input(end, other, 1).unwrap();
        assert!(!fd.vbank.get(values[1]).unwrap().is_cover_dirty_flag());
        let first = values[0];
        let expected = fd.full_varnode_cover(first);
        assert_ne!(fd.vbank.get(first).unwrap().cover(), Some(&expected));
        fd.vbank.get_mut(first).unwrap().mark_cover_dirty();
        ImpliedTails::default().update(&mut fd, first);
        assert_eq!(fd.vbank.get(first).unwrap().cover(), Some(&expected));
    }

    #[test]
    fn implied_tails_reject_dirty_children_and_repeated_reads() {
        let (mut fd, values, end) = implied_chain(64);
        let mut tails = ImpliedTails::default();
        let (parent, child) = (values[62], values[63]);
        tails.update(&mut fd, child);
        crate::merge::Merge::mark_implied(&mut fd, child);
        assert!(tails.interval(&fd, parent).is_some());
        fd.vbank.get_mut(child).unwrap().mark_cover_dirty();
        assert!(tails.interval(&fd, parent).is_none());
        tails.update(&mut fd, parent);
        assert_eq!(fd.vbank.get(parent).unwrap().cover(), Some(&fd.full_varnode_cover(parent)));

        let mut next = ImpliedTails::default();
        fd.op_set_input(end, parent, 1).unwrap();
        assert_eq!(fd.vbank.get(parent).unwrap().num_descend(), 2);
        assert!(next.interval(&fd, parent).is_none());
        next.update(&mut fd, parent);
        assert_eq!(fd.vbank.get(parent).unwrap().cover(), Some(&fd.full_varnode_cover(parent)));
    }

    #[test]
    fn implied_tails_reject_markers_and_back_edges() {
        let (mut fd, values, end) = implied_chain(64);
        let tails = ImpliedTails::default();
        let last = values[63];
        for marker in [OpCode::CPUI_MULTIEQUAL, OpCode::CPUI_INDIRECT] {
            fd.op_set_opcode_code(end, marker);
            assert!(tails.interval(&fd, last).is_none());
        }
        // A use before the definition must retain the wrapped range.
        let first = fd.vbank.get(values[0]).unwrap().get_def().unwrap();
        let constant = fd.new_constant(4, 1);
        fd.op_set_input(end, constant, 1).unwrap();
        fd.op_set_input(first, last, 0).unwrap();
        fd.vbank.get_mut(values[0]).unwrap().set_explicit();
        assert!(tails.interval(&fd, last).is_none());
    }

    #[test]
    fn implied_tails_use_the_full_walk_across_blocks() {
        let (mut fd, values, end) = implied_chain(64);
        let block = fd.obank.get(end).unwrap().get_parent().unwrap();
        let root = fd.bblocks_root();
        let next = fd.bblocks.new_block_basic(root);
        fd.bblocks.block_mut(next).set_index(1);
        fd.bblocks.add_edge(block, next);
        fd.op_uninsert(end);
        fd.op_insert_end(end, next);
        let mut tails = ImpliedTails::default();
        for &vn in values.iter().rev().take(2) {
            tails.update(&mut fd, vn);
            assert!(!tails.checked.contains(&vn));
            let expected = fd.full_varnode_cover(vn);
            assert_eq!(expected.iter().count(), 2);
            assert_eq!(fd.vbank.get(vn).unwrap().cover(), Some(&expected));
            crate::merge::Merge::mark_implied(&mut fd, vn);
        }
    }

    #[test]
    fn shadow_copy_can_reuse_a_contained_read_but_not_a_later_one() {
        use crate::merge::MergeContext;
        let mut fd = build_fd();
        let (_, ops) = make_block_with_ops(&mut fd, 3);
        let a = make_insert_vn(&mut fd, 0x40, unk_type());
        let b = make_insert_vn(&mut fd, 0x48, unk_type());
        for vn in [a, b] {
            fd.vbank.get_mut(vn).unwrap().set_input_for_test();
        }
        fd.set_high_level();
        let ha = fd.vbank.get(a).unwrap().get_high().unwrap();
        let hb = fd.vbank.get(b).unwrap().get_high().unwrap();
        fd.op_set_input(ops[0], b, 0).unwrap();
        fd.op_set_input(ops[1], a, 0).unwrap();
        fd.bank_update_cover(ha);
        fd.bank_update_cover(hb);
        let before = fd.high_get_cover(ha).into_owned();

        fd.op_set_input(ops[0], a, 0).unwrap();
        assert!(fd.unchanged_shadow_cover(ha, a));
        assert!(!fd.high_is_cover_dirty(ha));
        assert!(!fd.vbank.get(a).unwrap().is_cover_dirty_flag());
        assert!(fd.high_is_cover_dirty(hb));
        assert_eq!(fd.high_get_cover(ha).as_ref(), &before);

        fd.op_set_input(ops[2], a, 0).unwrap();
        assert!(!fd.unchanged_shadow_cover(ha, a));
        fd.bank_update_cover(ha);
        assert_ne!(fd.high_get_cover(ha).as_ref(), &before);
    }

    #[test]
    fn recalculated_cover_dirties_the_owning_high() {
        // A Varnode whose Cover was dropped (`opUnsetOutput` -> `clearCover`) and
        // then re-allocated by `setVarnodeProperties` must leave its HighVariable
        // cover-dirty, mirroring the C++ `calcCover` -> `setFlags(coverdirty)` ->
        // `high->coverDirty()` forward.  Without it `HighIntersectTest::updateHigh`
        // reads a clean high, never rebuilds the empty member Cover, and an
        // intersecting merge looks legal.
        let mut fd = build_fd();
        let v = make_insert_vn(&mut fd, 0x40, unk_type());
        fd.set_high_level();
        let h = fd.vbank.get(v).unwrap().get_high().expect("high assigned");
        fd.high_update_cover(h);
        assert!(!fd.high_bank.get(h).unwrap().is_cover_dirty());
        // The `opUnsetOutput` half: the Cover object goes away entirely.
        fd.vbank.get_mut(v).unwrap().clear_cover();
        assert!(fd.vbank.get(v).unwrap().cover().is_none());
        // The `opSetOutput` half: `setVarnodeProperties` re-allocates it empty.
        fd.set_varnode_properties(v);
        assert!(fd.vbank.get(v).unwrap().cover().is_some());
        assert!(fd.vbank.get(v).unwrap().is_cover_dirty_flag());
        assert!(
            fd.high_bank.get(h).unwrap().is_cover_dirty(),
            "the re-allocated empty Cover must dirty its HighVariable"
        );
    }

    #[test]
    fn covermerge_persists_across_with_covermerge_calls() {
        // The persistent `covermerge` (C++ `Funcdata::covermerge`) must survive the
        // move-out / move-back of `with_covermerge`, so the `copyTrims` accumulated
        // by an earlier merge action (`ActionMergeRequired`) reach the later
        // `ActionDominantCopy` (`processCopyTrims`).  Pin that the engine instance
        // and its accumulator persist (this is the architectural fix that lets the
        // dominant-copy hoist see the trim COPYs at all).
        let mut fd = build_fd();
        assert!(fd.covermerge.is_none());
        // First use builds it lazily and reads an empty accumulator.
        let first = fd.with_covermerge(|merge, _data| merge.copy_trims_len());
        assert_eq!(first, 0);
        assert!(fd.covermerge.is_some(), "covermerge built lazily on first use");
        // Push a (fake) trim into the persistent engine, then re-enter: the push
        // must still be visible (the engine was moved back, not re-created).
        let fake = OpId::from(slotmap::KeyData::from_ffi(7));
        fd.covermerge.as_mut().unwrap().push_copy_trim_for_test(fake);
        let second = fd.with_covermerge(|merge, _data| merge.copy_trims_len());
        assert_eq!(second, 1, "copyTrims accumulator survives with_covermerge");
        // clear_covermerge empties it (C++ Merge::clear in Funcdata::clear).
        fd.clear_covermerge();
        let third = fd.with_covermerge(|merge, _data| merge.copy_trims_len());
        assert_eq!(third, 0);
    }

    /// Kuna #1674: a constant wider than 8 bytes holds zero above bit 63, so a
    /// piece 8 or more bytes into it shadows only the constant 0.
    #[test]
    fn partial_copy_shadow_reads_zero_above_bit_63_of_a_wide_constant() {
        let mut fd = build_fd();
        let zero16 = fd.new_constant(16, 0);
        let low16 = fd.new_constant(16, 0x1234);
        let zero8 = fd.new_constant(8, 0);
        let low8 = fd.new_constant(8, 0x1234);
        let zero4 = fd.new_constant(4, 0);
        assert!(fd.varnode_partial_copy_shadow(low8, low16, 0));
        assert!(fd.varnode_partial_copy_shadow(zero8, zero16, 8));
        assert!(fd.varnode_partial_copy_shadow(zero8, low16, 8));
        assert!(fd.varnode_partial_copy_shadow(zero4, low16, 12));
        assert!(!fd.varnode_partial_copy_shadow(low8, low16, 8));
        assert!(!fd.varnode_partial_copy_shadow(low8, zero16, 8));
    }
}

/// (kuna `tailmerge`) Is this the `tailcalljump` warning planted at `ad`?
pub(crate) fn is_tail_call_warning(tp: kuna_base::types::uint4, a: &Address, txt: &str, ad: &Address) -> bool {
    tp == crate::architecture::comment_type::warning && a == ad && txt.contains(": recovered tail call -> introduced call to ")
}
