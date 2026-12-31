//! Port of `decompiler/cpp/flow.{hh,cc}` (W3, item `w3-ir-flow`) — [`FlowInfo`],
//! the class that generates the control-flow structure for a single function by
//! following machine-instruction p-code, instruction-by-instruction, from the
//! entry address.
//!
//! ## Two-phase model (verbatim from `flow.hh`)
//!
//! Control-flow is generated in two phases.  [`FlowInfo::generate_ops`] produces
//! every raw p-code op (into the [`PcodeOpBank`](crate::op::PcodeOpBank) \e dead
//! list) for every machine instruction reachable from the entry point, following
//! all flow and trimming at RETURN; CALL/CALLIND are fall-through.
//! [`FlowInfo::generate_blocks`] then organizes the raw ops into
//! `PcodeBlockBasic`s and wires the directed control-flow edges.
//!
//! ## What this wave ports (self-contained at the W3 IR level)
//!
//! The **pure control-flow analysis** over the op graph + the visited-instruction
//! map + the address stack is fully transcribed, statement-for-statement, because
//! it touches only the W3 IR surface (`Funcdata`'s op/varnode/block banks, the
//! `op*` mutators, `Address`/`SeqNum`):
//!
//!   - the [`VisitStat`] map and `target`/`branch_target`/`find_rel_target`/
//!     `fallthru_op`/`new_address`/`update_target` lookups — **THE op-creation
//!     and SeqNum-allocation order of the decompiler** (the `addrlist` stack walk
//!     in `fallthru`/`set_fallthru_bound`, the `xref_control_flow` classification,
//!     and the `maxtime`/`delete_remaining_ops` relative-branch trimming) is
//!     transcribed exactly;
//!   - `artificial_halt`, `reinterpreted`, `handle_out_of_bounds`,
//!     `find_unprocessed`, `dedup_unprocessed`, `fillin_branch_stubs`;
//!   - the block-building trio `collect_edges`/`split_basic`/`connect_basic` and
//!     the `generate_blocks` shell.
//!
//! ## Cross-wave boundary: the [`FlowEnvironment`] trait (W2 wired, W4/W6 deferred)
//!
//! `FlowInfo` in C++ reaches its owning `Architecture` (`glb`) for several
//! subsystems that are **not** part of the W3 IR: the SLEIGH `Translate`
//! (`glb->translate->oneInstruction`, W2 — *available* as the kuna-sleigh
//! [`Translate`](kuna_sleigh::translate::Translate) trait), the W6 op-code →
//! `TypeOp` table (`glb->inst[opc]`, needed so `opSetOpcode(op, OpCode)` resolves
//! the behavioral-class flags `is_branch()`/`is_code_ref()`/`code()` read), the
//! user-op table (`glb->userops`, the CALLOTHER-injected check), the p-code
//! injection library (`glb->pcodeinjectlib`), and the per-function `Override`
//! hooks (`data.getOverride()`).  None of those live on the W3 `Architecture`
//! skeleton ([`crate::context::ArchContext`]).
//!
//! Rather than half-wire them, this module declares a **local boundary trait**
//! [`FlowEnvironment`] carrying exactly the slice `FlowInfo` needs: the
//! `Translate` for `oneInstruction`, an op-code→`TypeOp` resolver (the W6 table),
//! the flow-override lookup (W4 `Override`), the CALLOTHER-injected predicate
//! (W4 user-ops), and the V850/SPARC kuna anchor predicates.  The W3-portable
//! algorithms drive `FlowInfo` against this trait, so they compile and are
//! testable against a real [`Translate`] instance now; W4 supplies the concrete
//! `Architecture`-backed impl by wiring the trait, without touching the ported
//! algorithm bodies.
//!
//! ## Deferred surfaces (`// STUB(W4)` / `// STUB(W6)`) — losses
//!
//! The op-building emitter (C++ `PcodeEmitFd::dump`) needs `newVarnodeOut`
//! (→ `opSetOutput` → the `(vbank,obank)` split-borrow accessor that only the
//! `funcdata` owner can add) and `newCodeRef` (a `funcdata_varnode` factory not
//! yet ported); both are boundary-noted.  The call-site machinery (`FuncCallSpecs`,
//! `setupCallSpecs`/`setupCallindSpecs`/`checkForFlowModification`/`queryCall`),
//! jump-table recovery (`JumpTable`, `recoverJumpTables`/`truncateIndirectJump`/
//! `checkMultistageJumptables`), p-code injection (`injectPcode`/`doInjection`/
//! `injectUserOp`/`inlineSubFunction`/the inline-clone family), `Override` hooks,
//! and the `warning`/`warningHeader`/`removeUnreachableBlocks` reporting are all
//! W4 subsystems — their methods are present as faithful skeletons that drive the
//! W3-portable parts and return a precise [`KunaError`] / `// STUB(W4)` note at
//! the subsystem boundary.  Recorded in the structured `losses`.
//!
//! ## GH-8817 V850 anchor (`flow.cc:278`)
//!
//! The kuna `xref_control_flow` anchor edit (reclassify a V850 `jmp [reg]` CALLIND
//! to BRANCHIND for switch recovery) is transcribed; the `option
//! v850indirectbranch` read is the `// STUB(W4): ArchOption v850indirectbranch`
//! default-false predicate on [`FlowEnvironment`] (and the SPARC struct-return
//! `// STUB` anchor of `flow.cc:326` likewise).

use kuna_base::address::{Address, SeqNum};
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::{int4, uint4, uintb, uintm};
use kuna_num::opcodes::OpCode;
use kuna_sleigh::translate::{PcodeEmit, Translate};
use std::collections::{BTreeMap, BTreeSet};

mod open_dispatch;
pub(crate) mod kuna_carmelloops;
pub(crate) mod kuna_latemarks;

use crate::funcdata::Funcdata;
use crate::jumptable::RecoveryMode;
use crate::op::pcodeop_flags;
use crate::context::{BlockId, OpId, TypeOp};

/// Boolean options for flow following (C++ anonymous `enum` in `class FlowInfo`,
/// `flow.hh:60-74`).  Verbatim transcription of the bit values.
pub mod flow_flags {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint4;

    /// Ignore/truncate flow into addresses out of the specified range
    pub const ignore_outofbounds: uint4 = 1;
    /// Treat unimplemented instructions as a NOP (no operation)
    pub const ignore_unimplemented: uint4 = 2;
    /// Throw an exception for flow into addresses out of the specified range
    pub const error_outofbounds: uint4 = 4;
    /// Throw an exception for flow into unimplemented instructions
    pub const error_unimplemented: uint4 = 8;
    /// Throw an exception for flow into previously encountered data at a different \e cut
    pub const error_reinterpreted: uint4 = 0x10;
    /// Throw an exception if too many instructions are encountered
    pub const error_toomanyinstructions: uint4 = 0x20;
    /// Indicate we have encountered unimplemented instructions
    pub const unimplemented_present: uint4 = 0x40;
    /// Indicate we have encountered flow into unaccessible data
    pub const baddata_present: uint4 = 0x80;
    /// Indicate we have encountered flow out of the specified range
    pub const outofbounds_present: uint4 = 0x100;
    /// Indicate we have encountered reinterpreted data
    pub const reinterpreted_present: uint4 = 0x200;
    /// Indicate the maximum instruction threshold was reached
    pub const toomanyinstructions_present: uint4 = 0x400;
    /// (kuna) Indicate flow reached a branch target with no mapped bytes
    pub const unmappedtarget_present: uint4 = 0x800;
    /// Indicate a CALL was converted to a BRANCH and some code may be unreachable
    pub const possible_unreachable: uint4 = 0x1000;
    /// Indicate flow is being generated to in-line (a function)
    pub const flow_forinline: uint4 = 0x2000;
    /// Indicate that any jump table recovery should record the table structure
    pub const record_jumploads: uint4 = 0x4000;
}

/// The kuna flow-override modes (C++ `Override::NONE`/... , `override.hh`).
///
/// STUB(W4): the per-function `Override` subsystem (`override.{hh,cc}`) is W4;
/// only the `NONE` sentinel is reached by `process_instruction`'s override branch,
/// so the W3-portable shell carries the `NONE` discriminant and the
/// [`FlowEnvironment::flow_override`] hook reports it.
#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowOverride {
    /// No override (C++ `Override::NONE`).
    NONE,
}

/// Which kind of injection [`FlowInfo::do_injection`] is weaving in (C++
/// `doInjection` resolves the payload differently for the two callers, but the
/// weave-in tail is shared).
#[derive(Debug, Clone, Copy)]
enum InjectSource {
    /// A CALLOTHER user-op injection — payload resolved via the user-op table
    /// (C++ `FlowInfo::injectUserOp`, `fc == 0`).  Carries the user-op index.
    UserOp(uintb),
    /// A CALL/CALLIND call-fixup injection — payload resolved by the call spec's
    /// parked inject id (C++ `FlowInfo::injectSubFunction`, `fc != 0`).  Carries
    /// the inject id.
    CallFixup(int4),
}

/// \brief A helper describing the number of bytes in a machine instruction and
/// the starting p-code op (C++ `struct FlowInfo::VisitStat`, `flow.hh:77`).
#[derive(Debug, Clone)]
pub struct VisitStat {
    /// Sequence number of first PcodeOp in the instruction (or INVALID if no
    /// p-code) (C++ `seqnum`).
    pub seqnum: SeqNum,
    /// Number of bytes in the instruction (C++ `size`).
    pub size: int4,
}

/// (kuna) Second stagings one flow spends on re-entered dispatch tables. Each
/// finds one more target with a partial decompile of the function so far, so
/// a longer chain keeps what it has and says so.
const KUNA_MAX_REENTRY_STAGES: usize = 128;

/// Operations one flow may replay proving that indexed bypasses read the
/// recovered rows of their tables.
const KUNA_BYPASS_REPLAY_BUDGET: usize = 1 << 22;

/// The flow's instruction-boundary map (C++ `FlowInfo::visited`).  A type alias
/// so the jump-table recovery's partial-clone seeding signatures stay readable.
/// (`Address` is logically immutable as a key — its interior is a memoized space
/// lookup, never mutated through a `&` key — so the `clippy::mutable_key_type`
/// lints on the public signatures using it are `#[allow]`ed.)
pub type VisitedMap = BTreeMap<Address, VisitStat>;

/// The reduced "jumptable" action-pipeline runner the recovery chain calls per
/// partial clone (it builds the partial's blocks + runs the action set).  Type
/// alias to keep the recovery signatures from tripping `clippy::type_complexity`.
pub type JtPipelineFn<'a> = dyn FnMut(&mut Funcdata, &VisitedMap) -> KunaResult<()> + 'a;

/// The W4/W6 subsystem slice [`FlowInfo`] reaches through its owning
/// `Architecture` (C++ `glb`) and per-function `Override`.
///
/// This is a **local boundary** (the serial-chain porter's right): it abstracts
/// exactly the non-W3-IR surface the flow algorithms touch, so they compile and
/// are testable against a real [`Translate`] now.  W4 supplies the concrete
/// `Architecture`/`Override`-backed implementor; the algorithm bodies in this
/// module never change.
pub trait FlowEnvironment {
    /// Preserve target-specific address semantics before changing a raw transfer.
    fn prepare_flow_override(&self, _data: &mut Funcdata, _site: &Address, _kind: uint4) -> KunaResult<()> {
        Ok(())
    }
    /// A flow-lifetime snapshot of the live map, available only for eligible images.
    fn mapped_flow_image(&self) -> Option<&dyn kuna_sleigh::loadimage::ImageBytes> {
        None
    }
    /// The SLEIGH translator (C++ `glb->translate`).  W2 — *available*.
    ///
    /// `one_instruction(emit, baseaddr)` lifts one machine instruction's raw
    /// p-code, returning the instruction length in bytes.
    fn translate(&self) -> &dyn Translate;

    /// The raw p-code of the function at `entry`, at most `instructions` long and
    /// apart from the function being followed. Its computed jumps are left open.
    fn callee_flow(&self, _entry: &Address, _instructions: u32) -> Option<FlowInfo<'_, Self>>
    where
        Self: Sized,
    {
        None
    }

    /// TASKING C for Carmel: does the function at `_entry` leave the hardware loops alone?
    fn keeps_loops(&self, _entry: &Address) -> bool {
        false
    }

    fn arm_decode_mode(&self, _addr: &Address) -> Option<super::kuna_armflowcontext::ArmDecodeMode> {
        None
    }

    fn preserve_arm_decode_mode(
        &self, _addr: &Address,
        _mode: super::kuna_armflowcontext::ArmDecodeMode, _entry: bool,
    ) {}

    /// Resolve an [`OpCode`] to its behavioral-class [`TypeOp`]
    /// (C++ `glb->inst[opc]`).  // STUB(W6)
    ///
    /// The returned `TypeOp` must carry the op-code's property-flag word
    /// (`pcodeop_flags::branch`/`call`/`coderef`/`marker`/…) so that, after
    /// `opSetOpcode`, the op's `is_branch()`/`is_call()`/`is_code_ref()`/`code()`
    /// queries the flow classifier reads return the C++ values.  The W3 test impl
    /// builds these from a static table; W6 returns the interned singleton.
    fn resolve_typeop(&self, opc: OpCode) -> TypeOp;

    /// Get the flow-override mode registered for `addr` (C++
    /// `data.getOverride().getFlowOverride(addr)`).  // STUB(W4)
    ///
    /// The W3 shell always reports [`FlowOverride::NONE`].
    fn flow_override(&self, _addr: &Address) -> FlowOverride {
        FlowOverride::NONE
    }

    /// Does the function have any registered flow-override instructions (C++
    /// `data.getOverride().hasFlowOverride()`).  // STUB(W4)
    fn has_flow_override(&self) -> bool {
        false
    }

    /// (kuna) Does `addr` have at least one byte backed by the load image?
    ///
    /// Consulted by [`FlowInfo::new_address`] before a branch target is queued
    /// for decode: an address the image cannot supply bytes for is a dead end,
    /// not an instruction.  The default reports `true`, so an environment with
    /// no load image (the W3 test shells) keeps the unconditional queueing the
    /// walk has always done.
    fn code_bytes_mapped(&self, _addr: &Address) -> bool {
        true
    }

    /// Is the CALLOTHER `op` a user-op marked as \e injected (C++
    /// `glb->userops.getOp(in0)->getType() == UserPcodeOp::injected`).
    ///
    /// The default reports `false` (the W3 shell has no user-op table); the
    /// engine-backed [`ArchFlowEnv`](crate::decompile_drive) queries
    /// `glb->userops.getOp(index)->getType()`.  When true, the CALLOTHER is
    /// queued onto `injectlist` and replaced by its callother-fixup p-code in
    /// `inject_pcode` (e.g. the MIPS `setISAMode` no-op that, once injected as a
    /// dead COPY, is dead-code-eliminated).
    fn is_injected_userop(&self, _userop_index: uintb) -> bool {
        false
    }

    /// Does the decoded language implement Octeon's conditional exception return here?
    fn octeon_saved_pcs(&self, _site: &Address) -> Option<[kuna_base::space::VarnodeStorage; 2]> {
        None
    }

    /// Size of a decodable Octeon continuation prefix through its first transfer,
    /// including the delay slot when the transfer has one.
    fn octeon_resume_span(&self, _entry: &Address) -> Option<u32> { None }

    /// The ISA-mode marker does not change general-register values.
    fn is_isa_mode_switch(&self, _userop_index: uintb) -> bool {
        false
    }

    /// A target-specific classifier will handle this return after the graph is built.
    fn defers_return_classification(&self, _data: &Funcdata, _op: OpId) -> bool {
        false
    }

    /// Emit the callother-fixup p-code for the \e injected user-op `userop_index`
    /// into `emit`, resolving its parameters against `context` (C++
    /// `FlowInfo::injectUserOp` → `payload->inject(icontext,emitter)` via the
    /// SLEIGH inject engine).
    ///
    /// The default errs (the W3 shell has no inject library / compiled template);
    /// the engine-backed env looks up the user-op's `InjectedUserOp` payload, its
    /// compiled `ConstructTpl`, and drives `SleighInjectEngine::emit_payload`.
    fn inject_userop(
        &self,
        _userop_index: uintb,
        _context: &mut crate::pcodeinject::InjectContext,
        _emit: &mut dyn kuna_sleigh::translate::PcodeEmit,
    ) -> KunaResult<()> {
        Err(KunaError::lowlevel("inject_userop: no inject engine in this FlowEnvironment"))
    }

    /// Is the \e injected user-op `userop_index`'s callother-fixup payload marked
    /// \e incidental-copy (C++ `payload->isIncidentalCopy()`)?  When true,
    /// `doInjection` marks the injected COPYs incidental so deadcode/expression
    /// folding can dissolve them (the MIPS `setISAMode` fixup sets it).  The W3
    /// shell reports `false`.
    fn is_incidental_copy_userop(&self, _userop_index: uintb) -> bool {
        false
    }

    /// Emit a \e call-fixup injection payload (resolved by raw inject id) into
    /// `emit` (C++ `FlowInfo::injectSubFunction` → `payload->inject(icontext,
    /// emitter)` via the SLEIGH inject engine).  Unlike [`inject_userop`] the
    /// payload is named by `inject_id` directly (`fc->getInjectId()`, parked by
    /// `IfcFixupApply`), not via the user-op table.  The default errs (no inject
    /// engine in the W3 shell); the engine-backed env drives
    /// `SleighInjectEngine::emit_payload` over the library payload + compiled tpl.
    fn inject_call_fixup_payload(
        &self,
        _inject_id: int4,
        _context: &mut crate::pcodeinject::InjectContext,
        _emit: &mut dyn kuna_sleigh::translate::PcodeEmit,
    ) -> KunaResult<()> {
        Err(KunaError::lowlevel(
            "inject_call_fixup_payload: no inject engine in this FlowEnvironment",
        ))
    }

    /// Is the call-fixup payload `inject_id`'s body marked \e incidental-copy
    /// (C++ `payload->isIncidentalCopy()`)?  The W3 shell reports `false`.
    fn is_incidental_copy_payload(&self, _inject_id: int4) -> bool {
        false
    }

    /// The \e param-shift of the call-fixup payload `inject_id` (C++
    /// `payload->getParamShift()`): the number of parameters shifted in the
    /// original call, propagated to the injected call's callspec.  The W3 shell
    /// reports `0`.
    fn call_fixup_param_shift(&self, _inject_id: int4) -> int4 {
        0
    }

    /// The display name of the call-fixup `inject_id` (C++
    /// `glb->pcodeinjectlib->getCallFixupName(injectid)`), used in the
    /// `warningHeader` after a sub-function injection.  The W3 shell reports an
    /// empty name.
    fn call_fixup_name(&self, _inject_id: int4) -> String {
        String::new()
    }

    /// Build a locked override [`FuncProto`](crate::fspec::FuncProto) from the
    /// parsed [`PrototypePieces`](crate::fspec::PrototypePieces) of an `override
    /// prototype <addr> <decl>` (C++ `IfcProtooverride`'s `new FuncProto;
    /// setInternal(pieces.model, void); setPieces(pieces)`).  Used by
    /// `build_call_specs` to apply the override onto the matching call spec
    /// (`Override::applyPrototype` → `fspecs.copy(*proto)`).  The W3 shell has no
    /// type factory / model registry and reports `None`.
    fn build_override_proto(
        &self,
        _pieces: &crate::fspec::PrototypePieces,
    ) -> KunaResult<Option<crate::fspec::FuncProto>> {
        Ok(None)
    }

    /// A PC-capture transfer to an interior the loader assigned to this function.
    fn is_ppc_pc_capture(&self, _fd: &Funcdata, _op: OpId) -> bool { false }

    /// (kuna) Is the call at `site` of `dest` only a read of the PC?
    fn pc_read(&self, _site: &Address, _dest: &Address) -> crate::kuna_pcread::PcRead {
        crate::kuna_pcread::PcRead::No
    }

    /// (kuna) GH-8817: is `op` a V850 `jmp [reg]` CALLIND to reclassify as
    /// BRANCHIND? (C++ `kunaIsV850IndirectJmp`).
    ///
    /// // STUB(W4): ArchOption v850indirectbranch — gated on `option
    /// v850indirectbranch on|off`, default \b false (upstream byte-identical).
    fn is_v850_indirect_jmp(&self, _fd: &Funcdata, _op: OpId) -> bool {
        false
    }

    /// Return the trap producer for a SPARC struct-return marker branch when enabled.
    fn sparc_struct_ret_trap_producer(&self, _fd: &Funcdata, _op: OpId) -> Option<OpId> {
        None
    }

    /// (kuna `fastfailnoreturn`) Is `op` the CALLIND half of a Windows `int 0x29`
    /// (`__fastfail`), which never returns?  See
    /// [`kuna_fastfailnoreturn`](crate::kuna_fastfailnoreturn).  The default shell
    /// reports `false` (upstream behavior: the interrupt is an ordinary modelled
    /// call, so the cspec's `extrapop` raises the stack pointer by 8 at every site).
    fn is_fastfail_callind(&self, _fd: &Funcdata, _op: OpId) -> bool {
        false
    }

    /// (kuna #1288) Is `op` the CALLIND half of an interrupt that ends an MS-DOS
    /// program (`INT 20h`, `INT 27h`, `INT 21h` with AH 00h/31h/4Ch)?  Flow ends
    /// there as after a call to a no-return function.  The default shell reports
    /// `false`.
    fn is_dos_exit_callind(&self, _fd: &Funcdata, _op: OpId) -> bool {
        false
    }

    /// (kuna `msvcsig`) The import slot the CALLIND `op` calls through, when that
    /// slot carries a locked MSVC prototype, so the call is direct from the flow
    /// on. See [`kuna_msvcimportcall`](crate::kuna_msvcimportcall). The default
    /// shell reports `None` (upstream behavior: `ActionDeindirect` resolves it
    /// later and the function restarts).
    fn msvc_import_slot(&self, _fd: &Funcdata, _op: OpId) -> Option<Address> {
        None
    }

    /// (kuna `elfgotimports`) The import slot the CALLIND `op` calls through, when
    /// the FunctionSymbol there is no-return, so the call is direct from the flow
    /// on. See [`kuna_msvcimportcall`](crate::kuna_msvcimportcall). The default
    /// shell reports `None`.
    fn noreturn_import_slot(&self, _fd: &Funcdata, _op: OpId) -> Option<Address> {
        None
    }

    /// Complete set of taken targets supplied for this machine instruction.
    fn stated_jump_targets(&self, _site: &Address) -> Option<&crate::jumptable::StatedJump> {
        None
    }

    /// The jumps and returns of the function at `entry` that take an address it
    /// pushed, `cases` being its recovered jump tables. What finding them takes
    /// comes off `budget`. See [`kuna_pushedjump`](crate::kuna_pushedjump).
    fn pushed_jumps(
        &self,
        _entry: &Address,
        _cases: &crate::kuna_pushedjump::Cases,
        _budget: &mut usize,
    ) -> crate::kuna_pushedjump::PushedJumps {
        Default::default()
    }

    /// The address after the `finally` block of the function at `entry` that the
    /// jump or return at `jump`, which [`Self::pushed_jumps`] says nothing of,
    /// leaves.
    fn leaves_block(&self, _entry: &Address, _jump: &Address) -> Option<uintb> {
        None
    }

    /// (kuna `--assert callee`) Did the caller state where the indirect jump at
    /// `site` goes? See [`kuna_calleeoverride`](crate::kuna_calleeoverride).
    fn stated_callee_site(&self, _fd: &Funcdata, _site: &Address) -> bool {
        false
    }

    /// (kuna `msvcsig`) Does `entry` carry a locked MSVC prototype? Such a callee's
    /// copied prototype gets the stack adjustment its parameter list implies, as
    /// `ActionDefaultParams` gives a declared callee it seeds itself
    /// (`calleeprotostack`). The default shell reports `false`.
    fn msvc_locked_entry(&self, _entry: &Address) -> bool {
        false
    }

    /// (kuna `int3pad`) Is `op` the CALLIND half of a decoded `int3`, and if so
    /// how long is the pad and does the flow end there?  See
    /// [`kuna_int3pad`](crate::kuna_int3pad).  The default shell reports `None`
    /// (upstream behavior: the pad prints as an indirect call through the `swi`
    /// userop and nothing says control ran into it).
    fn int3_pad_site(
        &self,
        _fd: &Funcdata,
        _op: OpId,
    ) -> Option<crate::kuna_int3pad::Int3PadSite> {
        None
    }

    /// (kuna) Is `op` the BRANCHIND half of an AArch64 `brk` whose immediate a
    /// compiler emits for a trap that does not return?  Matched, it becomes a
    /// no-return halt.  See [`kuna_brktrap`](crate::kuna_brktrap).
    fn brk_trap(&self, _fd: &Funcdata, _op: OpId) -> Option<crate::kuna_brktrap::BrkTrap> {
        None
    }

    /// (kuna) Is `op` the BRANCHIND half of an x86 undefined instruction
    /// (`ud2`, `ud1`, `ud0`) that ends the flow?  Matched, it becomes a
    /// no-return halt.  See [`kuna_udtrap`](crate::kuna_udtrap).
    fn is_ud_trap(&self, _fd: &Funcdata, _op: OpId) -> bool {
        false
    }

    /// (kuna) Is `op` the BRANCHIND half of a trap a Linux kernel `__bug_table`
    /// entry names? Matched, the trap's CALLOTHER and the entry are returned and
    /// the site prints as `BUG()` or `__WARN(file,line)`. See
    /// [`kuna_kernelbug`](crate::kuna_kernelbug).
    fn kernel_bug_site(
        &self,
        _fd: &Funcdata,
        _op: OpId,
    ) -> Option<(OpId, crate::kuna_kernelbug::KernelBugSite)> {
        None
    }

    /// (kuna) Is `dest` an import stub: a known function entry whose first
    /// instruction, after an optional `endbr`, jumps through a slot at a fixed
    /// address?  Flow recovers a conditional jump to one as a tail call even in
    /// a function with no declared extent. See
    /// [`kuna_is_import_stub`](crate::kuna_tailcalljump::kuna_is_import_stub).
    fn is_import_stub(&self, _dest: &Address) -> bool {
        false
    }

    /// (kuna) Is the direct BRANCH or bounded CBRANCH `op`, or an unbounded
    /// CBRANCH to an import stub, whose target is `dest`, an `-O2` tail call to
    /// another known function's entry (and so should be recovered as a `CALL` +
    /// `RETURN` rather than flow-followed into the callee)?  See
    /// [`kuna_tailcalljump`](crate::kuna_tailcalljump).
    ///
    /// // STUB(W4): ArchOption tailcalljump — gated on `option tailcalljump
    /// on|off`, default \b false (default-pipeline byte-identical).
    fn is_tail_call_branch(
        &self,
        _fd: &Funcdata,
        _op: OpId,
        _dest: &Address,
    ) -> bool {
        false
    }

    /// (kuna `tailcalljump`) Same question as
    /// [`is_tail_call_branch`](FlowEnvironment::is_tail_call_branch) for a
    /// `CPUI_BRANCHIND` whose recovered jump table has the single destination
    /// `dest`, which may lie outside the declared extent.  See
    /// [`kuna_is_tail_call_table`](crate::kuna_tailcalljump::kuna_is_tail_call_table).
    fn is_tail_call_table(
        &self,
        _fd: &Funcdata,
        _op: OpId,
        _dest: &Address,
        _dest_outside_extent: bool,
    ) -> bool {
        false
    }

    /// (kuna `tailcallframe`) Same question as
    /// [`is_tail_call_branch`](FlowEnvironment::is_tail_call_branch) for a `dest`
    /// the symbol table does NOT know: does the run of instructions ending at
    /// `op` tear down exactly the frame the entry block built, so the jump is a
    /// tail call into a callee no discovery oracle reached?  See
    /// [`kuna_tailcallframe`](crate::kuna_tailcallframe).  The default shell
    /// reports `false`.
    fn is_frame_teardown_tail_call(&self, _fd: &Funcdata, _op: OpId, _dest: &Address) -> bool {
        false
    }

    /// Resolve a direct-call entry address to its callee symbol (C++
    /// `FlowInfo::queryCall` → `Scope::queryFunction(entryaddr)`,
    /// `flow.cc:674`): return the callee's display name (so the call renders
    /// `name(args)` not the address) when the symbol table knows a function at
    /// that address.  `None` for an unknown callee (the generic `func_<addr>` /
    /// `sub_<addr>` name applies at print time).
    ///
    /// The W4 `Scope::queryFunction` returns a `Funcdata *` carrying the callee's
    /// own `FuncProto`; the proto is filled in at `ActionDefaultParams` time
    /// (`queryCall`'s `copyFlowEffects` postpone), so only the name is needed
    /// here.  The default returns no name (no symbol table in the W3 shell).
    fn query_call(&self, _entry: &Address) -> Option<String> {
        None
    }

    /// The name a direct call to `entry` prints when no function is known there
    /// but a processor-spec `<default_symbols>` label outside the default code
    /// space is (eBPF's helper ids in the `syscall` space): the label names the
    /// callee, as a Ghidra function created at a labelled address does. Only a
    /// name: the label makes `entry` no function boundary, so `query_call` stays
    /// `None` for it.
    fn query_call_label(&self, _entry: &Address) -> Option<String> {
        None
    }

    /// (kuna `pltlocal`) The function the PLT stub at a direct-call `entry` is
    /// bound to by the image's own relocations, which the call spec is built at.
    /// The default shell has no loader and reports `None`. See
    /// [`crate::p4_calls::kuna_pltlocal`].
    fn query_call_definition(&self, _entry: &Address) -> Option<Address> {
        None
    }

    /// The function a PLT stub at `entry` jumps to, whatever the stub declares.
    /// See [`crate::p4_calls::kuna_pltlocal::bound_definition`].
    fn query_stub_definition(&self, _entry: &Address) -> Option<Address> {
        None
    }

    /// The model the register inputs of the function at the direct-call `entry`
    /// select. See [`crate::p4_calls::kuna_calleereginputs`].
    fn query_call_register_model(&self, _entry: &Address) -> Option<std::rc::Rc<crate::fspec::ProtoModel>> {
        None
    }

    /// How many of EAX, ECX and EDX the function at the direct-call `entry`
    /// reads before writing them. See [`crate::p4_calls::kuna_calleereginputs`].
    fn query_call_arg_registers(&self, _entry: &Address) -> u8 {
        0
    }

    /// The extrapop the returns of the function at the direct-call `entry`
    /// state. See [`crate::p4_calls::kuna_calleepurge`].
    fn query_call_extra_pop(&self, _entry: &Address) -> Option<int4> {
        None
    }

    /// The extrapop every return of the function at the direct-call `entry`
    /// takes, when its walk followed every path. See
    /// [`crate::p4_calls::kuna_calleepurge::callee_return_pop`].
    fn query_call_return_immediate_pop(&self, _entry: &Address) -> Option<int4> {
        None
    }

    /// The extrapop every return of the function at the direct-call `entry`
    /// takes, whether or not `option retpop` hands it to the solver; read only
    /// where the callee is declared. See
    /// [`crate::p4_calls::kuna_calleepurge::PopEvidence::of_declared`].
    fn query_declared_return_immediate_pop(&self, _entry: &Address) -> Option<int4> {
        None
    }

    /// The stack bytes the caller removes right after the direct call of `entry` at
    /// `call_at`. See [`crate::p4_calls::kuna_calleepurge`].
    fn query_call_cleanup(&self, _entry: &Address, _call_at: &Address) -> u32 {
        0
    }

    /// The addresses of the pops that remove the arguments of the direct call of `entry`
    /// at `call_at`. See [`crate::p4_calls::kuna_delphiregister`].
    fn query_call_argument_pops(&self, _entry: &Address, _call_at: &Address) -> std::ops::Range<uintb> {
        0..0
    }

    /// The stack bytes the caller removes right after the indirect call at
    /// `call_at`. See [`crate::p4_calls::kuna_calleereginputs`].
    fn query_callind_cleanup(&self, _call_at: &Address) -> u32 {
        0
    }

    /// The stack-argument bytes the function at the direct-call `entry` can
    /// take at the call at `call_at`. See [`crate::p4_calls::kuna_calleestackargs`].
    fn query_call_stack_arg_bytes(
        &self,
        _entry: &Address,
        _call_at: &Address,
    ) -> Option<crate::p4_calls::kuna_calleepurge::StackArgs> {
        None
    }

    /// The stack bytes the function at the direct-call `entry` pops, or the
    /// caller removes after the call at `call_at`, when it states no stack
    /// extent. See [`crate::p4_calls::kuna_calleestackargs`].
    fn query_call_stack_window(&self, _entry: &Address, _call_at: &Address) -> Option<u32> {
        None
    }

    /// The stack bytes the reached returns of the function at the direct-call
    /// `entry` pop above the return address, when it states no stack extent.
    /// See [`crate::p4_calls::kuna_calleestackargs`].
    fn query_call_return_pop(&self, _entry: &Address) -> Option<u32> {
        None
    }

    /// The register the x86 stack probe at the direct-call `entry` takes its size in.
    /// See [`crate::kuna_stackprobecall`].
    fn query_call_stack_probe_size(&self, _entry: &Address) -> Option<kuna_num::pcoderaw::VarnodeData> {
        None
    }

    /// Does the function at the direct-call `entry` move its caller's stack
    /// pointer (`_chkstk`, `__SEH_prolog4`)? See
    /// [`crate::p4_calls::kuna_calleestackargs`].
    fn query_call_moves_stack(&self, _entry: &Address) -> bool {
        false
    }

    /// In Ghidra mode, does the function at the direct-call `entry` reach a
    /// return after pushing an address in its own code? See
    /// [`crate::p4_calls::kuna_hostpop`].
    fn query_call_continues(&self, _entry: &Address) -> bool {
        false
    }

    /// Does the function at the direct-call `entry` address have its prototype
    /// marked \e noreturn? (C++ `FlowInfo::queryCall` →
    /// `fspecs.copyFlowEffects(otherfunc->getFuncProto())` →
    /// `FuncCallSpecs::isNoReturn()`).
    ///
    /// `option noreturn <name>` (`OptionNoReturn`) sets this flag on the named
    /// FunctionSymbol's prototype; `checkForFlowModification` plants an
    /// `artificialHalt(noreturn)` after the call op when it is true, so flow does
    /// not run off the end of the function into unmapped bytes.  The W3 shell has
    /// no symbol table and reports `false`.
    fn query_call_no_return(&self, _entry: &Address) -> bool {
        false
    }

    /// Does analysis prove this particular call has no fall-through?
    fn terminal_call_site(&self, _site: &Address) -> bool {
        false
    }

    /// (kuna `noreturn_known`) Is this one direct call to `entry`, the instruction
    /// at `call` falling through to `fallthrough`, no-return although the callee
    /// is not? See
    /// [`is_proxy_no_return_at`](crate::p4_calls::kuna_calleenoreturn::is_proxy_no_return_at).
    /// The default shell reports `false`.
    fn query_call_no_return_at(&self, _entry: &Address, _call: &Address, _fallthrough: &Address) -> bool {
        false
    }

    /// (kuna `funcboundflow`) Is the fall-through bound at a known function entry
    /// enabled (`option funcboundflow`, `Architecture::funcbound_flow`)?  When on,
    /// `process_instruction` truncates a fall-through that reaches the entry of
    /// another known function (via [`query_call`](FlowEnvironment::query_call))
    /// instead of decoding the next function's body into this one.  The default
    /// shell reports `false` (no bounding, upstream behavior).  See
    /// [`kuna_funcboundflow`](crate::kuna_funcboundflow).
    fn funcbound_flow_enabled(&self) -> bool {
        false
    }

    /// (kuna `funcboundflow`) Does the complete instruction at a distinct known
    /// function entry describe an unconditional `CPUI_RETURN`?
    ///
    /// A true answer lets the current flow admit exactly that instruction as a
    /// shared epilogue.  No broader "terminal" class is accepted here: a direct
    /// or computed branch and a conditional return can lead into more code,
    /// while an unconditional `RETURN` has no successor for this flow to
    /// consume.  Environments without a safe raw one-instruction probe
    /// conservatively report false and retain the bound.
    fn funcbound_entry_is_unconditional_return(&self, _entry: &Address) -> bool {
        false
    }

    /// Only flat PPC32 images carry the distinction between an inferred
    /// entry and one the caller asserted for the shared-loop check.
    fn raw_ppc32(&self) -> Option<&crate::kuna_funcboundflow::RawPpc32> {
        None
    }

    /// (kuna `funcboundflow`) How far past the fall-through `next` the
    /// function's literal pool starts, from the extents the analysis tier
    /// proved ([`kuna_pool_pad`](crate::kuna_funcboundflow::kuna_pool_pad));
    /// `None` when none starts within the padding allowance. The default shell
    /// reports `None`, so no call's fall-through is bounded at a pool.
    fn funcbound_pool_pad(&self, _next: &Address) -> Option<u64> {
        None
    }

    /// (kuna `funcboundflow`) Do the `len` bytes at `addr` decode as instructions
    /// that do nothing — the alignment padding a compiler can leave between a
    /// call and the literal pool after it
    /// ([`kuna_is_padding_run`](crate::kuna_funcboundflow::kuna_is_padding_run))?
    /// The default shell reports `false`, keeping the fall-through.
    fn funcbound_padding_run(&self, _addr: &Address, _len: int4) -> bool {
        false
    }

    /// (kuna `overlapbranch`) Is the overlapping-branch truncation enabled
    /// (`option overlapbranch`, `Architecture::overlap_branch`)?  When on,
    /// `process_instruction` truncates a conditional branch's fall-through
    /// instruction when the branch's own target lies strictly inside that
    /// instruction's encoding (the anti-disassembly junk-byte idiom), instead of
    /// letting the fall-through decode swallow the target and desynchronise the
    /// stream.  The default shell reports `false` (upstream behavior).  See
    /// [`kuna_overlapbranch`](crate::kuna_overlapbranch).
    fn overlap_branch_enabled(&self) -> bool {
        false
    }

    /// (kuna `decodehalt`) Does an artificial halt planted because the decode
    /// failed report itself?  When on, `handle_decode_error` buffers upstream's
    /// truncation warning and header warning at the failure, which the P9
    /// printer renders beside the `halt_baddata()` / `halt_unimplemented()`
    /// statement.  The live environment always reports; the default shell
    /// reports `false` (the silent `return;`).  See
    /// [`kuna_decodehalt`](crate::kuna_decodehalt).
    fn decode_halt_reports(&self) -> bool {
        false
    }

    /// Optional target-specific advice after a bad-instruction decode.
    fn decode_failure_hint(&self, _addr: &Address) -> Option<String> {
        None
    }

    /// (kuna `calltrampoline`) Is the direct-call target `dest` a fragment that
    /// discards the pushed return address and jumps back into the instruction
    /// stream, so the `CALL` should be flowed through as a branch rather than
    /// decoding a fall-through at the return address?  See
    /// [`kuna_calltrampoline`](crate::kuna_calltrampoline).  The default shell
    /// reports `false` (upstream behavior: every `CALL` falls through).
    fn is_return_discarding_trampoline(&self, _dest: &Address) -> bool {
        false
    }

    /// (kuna `callpopret`) Is the direct-call target `dest` a fragment that pops
    /// the pushed return address off the stack and `ret`s through the word above
    /// it — returning to the caller's own caller, so control never reaches the
    /// return address?  See [`kuna_callpopret`](crate::kuna_callpopret).  The
    /// default shell reports `false` (upstream behavior: every `CALL` falls
    /// through).
    fn pops_return_address(&self, _dest: &Address) -> bool {
        false
    }

    /// Is the function at the direct-call `entry` address marked \e inline? (C++
    /// `FlowInfo::queryCall` → `fspecs.copyFlowEffects(otherfunc->getFuncProto())`
    /// → `FuncProto::isInline()`).
    ///
    /// `option inline <name>` (`OptionInline`) sets this flag on the named
    /// FunctionSymbol's prototype; `checkForFlowModification` pushes the CALL op
    /// onto `injectlist` when it is true, so `injectPcode` clones the callee's
    /// body into this flow at the call site.  The W3 shell reports `false`.
    fn query_call_inline(&self, _entry: &Address) -> bool {
        false
    }

    /// The \e injection id registered for the function at the direct-call `entry`
    /// address, or `-1` for none (C++ `FuncProto::getInjectId()` after
    /// `copyFlowEffects`).
    ///
    /// `IfcFixupApply` parks an inject id on the symbol; a non-negative id routes
    /// `injectPcode` through `injectSubFunction` (payload injection) rather than
    /// `inlineSubFunction` (whole-body clone).  The W3 shell reports `-1`.
    fn query_call_inject_id(&self, _entry: &Address) -> int4 {
        -1
    }

    /// Build a fresh [`Funcdata`] for the inline-callee at `entry`, ready for a
    /// nested flow follow (C++ `Funcdata::inlineFlow` constructs
    /// `FlowInfo inlineflow(*inlinefd,...)` over the queried callee `Funcdata`
    /// after `clearAnalysis(inlinefd)`).
    ///
    /// Returns `Ok(None)` when there is no callee symbol at `entry` (the C++
    /// `fc->getFuncdata() == 0` short-circuit in `inlineSubFunction`).  The W3
    /// shell has no symbol table / architecture and reports `None`.
    fn build_inline_funcdata(&self, _entry: &Address) -> KunaResult<Option<Funcdata>> {
        Ok(None)
    }
}

/// Allocate a process-unique \e fspec handle (the offset of the \e fspec
/// annotation address).  In C++ the offset is the raw `FuncCallSpecs *`, a unique
/// process pointer; here a monotonic counter plays the same role, registered in
/// the fspec-space side table ([`FuncCallSpecs::register_in_fspec_space`]).  The
/// handle is never used as a `qlst` index (call specs are looked up by op), so a
/// simple ever-increasing id is sufficient and stable across `sortCallSpecs`.
pub(crate) fn next_fspec_handle() -> kuna_base::types::uintb {
    use std::sync::atomic::{AtomicU64, Ordering};
    // Start above 0 so the handle is never confused with a null offset; the high
    // bit is left clear so the value is a valid (small) address offset.
    static NEXT: AtomicU64 = AtomicU64::new(0x10000);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// \brief A class for generating the control-flow structure for a single
/// function (C++ `class FlowInfo`, `flow.hh:58`).
///
/// The C++ holds `Funcdata &data` plus references to its internal containers
/// (`obank`/`bblocks`/`qlst`) and an owned `PcodeEmitFd emitter`.  Here the
/// single owned [`Funcdata`] *is* those containers (ADR 0001), and the emitter is
/// the local [`FlowEmit`] built per-instruction; the architecture/override slice
/// is the borrowed [`FlowEnvironment`] (`E`).
///
/// The C++ `qlst` (the discovered `FuncCallSpecs` list) is W4; here it is carried
/// as a placeholder count so the `hasInject`/call-site cadence is preserved
/// without the W4 type.
pub struct FlowInfo<'a, E: FlowEnvironment> {
    /// The function being flow-followed (C++ `Funcdata &data`; owns `obank`,
    /// `bblocks`, `qlst`).
    pub data: Funcdata,
    /// The architecture/override boundary slice (C++ `glb` + `data.getOverride()`).
    env: &'a E,
    /// Addresses which are permanently unprocessed (C++ `unprocessed`).
    unprocessed: Vec<Address>,
    /// (kuna) The subset of [`Self::unprocessed`] that flow reached by leaving the
    /// declared extent, i.e. every address [`Self::handle_out_of_bounds`] warned
    /// about.  [`Self::fillin_branch_stubs`] registers these in [`Self::visited`]
    /// so a branch to one resolves to its stub instead of aborting the function.
    outofbounds: std::collections::BTreeSet<Address>,
    /// (kuna `funcboundflow`) Foreign function entries that stopped a
    /// fall-through walk. An unprocessed target at or beyond one of these
    /// same-space cutoffs was deliberately clipped just like an out-of-range
    /// target; an address before the cutoff remains a genuine missing-op error.
    funcbound_cutoffs: std::collections::BTreeSet<Address>,
    /// (kuna `funcboundflow`) Is the literal-pool bound live: the gate is on and
    /// the code space is byte-addressed (a pool word's address is a byte
    /// address, as the fall-through's is).
    pool_bound: bool,
    /// Addresses to which there is flow — the work stack (C++ `addrlist`).
    addrlist: Vec<Address>,
    arm_context: bool,
    /// List of BRANCHIND ops (preparing for jump table recovery) (C++ `tablelist`).
    tablelist: Vec<OpId>,
    /// List of p-code ops that need injection (C++ `injectlist`).
    injectlist: Vec<OpId>,
    /// Map of machine instructions visited so far (C++ `visited`).
    visited: BTreeMap<Address, VisitStat>,
    /// Source p-code op of basic-block edges (C++ `block_edge1`).
    block_edge1: Vec<OpId>,
    /// Destination p-code op of basic-block edges (C++ `block_edge2`).
    block_edge2: Vec<OpId>,
    /// Number of instructions flowed through (C++ `insn_count`).
    insn_count: uint4,
    /// Maximum number of instructions (C++ `insn_max`).
    insn_max: uint4,
    /// Start of range in which we are allowed to flow (C++ `baddr`).
    baddr: Address,
    /// End of range in which we are allowed to flow (C++ `eaddr`).
    eaddr: Address,
    /// Start of actual function range (C++ `minaddr`).
    minaddr: Address,
    /// End of actual function range (C++ `maxaddr`).
    maxaddr: Address,
    /// Does the function have registered flow override instructions
    /// (C++ `flowoverride_present`).
    flowoverride_present: bool,
    /// Whether loader-proven stub transfers (`kuna_stubtailcall`) apply to this run.
    loader_transfers_present: bool,
    /// Exact instruction addresses where a `BRANCH` override applied during
    /// this flow follow, or a pushed address is the one target
    /// ([`Self::take_pushed_jump`]).
    applied_branch_overrides: std::collections::BTreeSet<Address>,
    /// A shared loop admitted by fall-through must retain its back edge
    /// even though its entry stays in the function inventory.
    shared_loops: std::collections::BTreeSet<Address>,
    lr_branches: Option<&'a crate::kuna_ppc32lrflow::BranchPlans>,
    /// Only present on Carmel. The raw loop proof may pass these trap checks.
    pub(crate) carmel_stops: Option<super::kuna_returnbranch::kuna_carmeleffects::Stops>,
    /// [`FlowEnvironment::pushed_jumps`] of this function, asked at its first
    /// computed jump or return, and again after more jump tables are recovered.
    pushed_jumps: Option<crate::kuna_pushedjump::PushedJumps>,
    /// What is left for the walks behind [`Self::pushed_jumps`]. At 0 the last
    /// answer stands, and later sites go by the handler after them.
    pushed_budget: usize,
    /// The computed jumps given a table of pushed addresses that more flow may
    /// add to ([`Self::requeue_pushed_jumps`]).
    open_pushed_jumps: Vec<OpId>,
    /// Boolean options for flow following (C++ `flags`).
    flags: uint4,
    /// Number of discovered call sites (C++ `qlst.size()`).
    ///
    /// STUB(W4): the `FuncCallSpecs` objects themselves are W4; the count tracks
    /// the call-site cadence so the injection/`paramshift` bookkeeping order is
    /// preserved.
    qlst_count: usize,
    /// Entry address of the first function in the in-lining chain (C++
    /// `Funcdata *inline_head`, `flow.hh:102`).
    ///
    /// The C++ stores the head `Funcdata *`; here only its entry address is needed
    /// (the head is reached solely to emit `warning`/`warningHeader`, which the
    /// merged tree buffers on the per-function `Funcdata`).  `None` until the top
    /// level of inlining sets it.
    inline_head: Option<Address>,
    /// Active set of entry addresses for functions currently being in-lined (C++
    /// `set<Address> *inline_recursion`, pointing at `inline_base`; `flow.hh:103`).
    ///
    /// The C++ uses a pointer into `inline_base` (or a parent flow's set, copied
    /// by `forwardRecursion`); the merged tree owns the set inline.  An address in
    /// the set means that function is on the current in-lining stack — a CALL to it
    /// cannot be inlined again (the cycle break that prints "Could not inline
    /// here").
    inline_recursion: std::collections::BTreeSet<Address>,
    /// (kuna) The callees of fast calls this flow is nested in, outermost first.
    fast_callees: Vec<Address>,
    /// An outlined block can be called twice. Its addresses are identical in
    /// both copies, but each branch must stay within its own copy.
    inline_targets: BTreeMap<OpId, OpId>,
    inline_fallthroughs: BTreeMap<OpId, OpId>,
    /// (kuna `overlapbranch`) The `(fall-through address, branch target)` pair
    /// recorded when the instruction just processed was a conditional branch with
    /// a forward target.  Consumed by the very next
    /// [`process_instruction`](FlowInfo::process_instruction), which truncates the
    /// fall-through when the branch target turns out to lie strictly inside it.
    /// See [`kuna_overlapbranch`](crate::kuna_overlapbranch).
    overlap_watch: Option<(Address, Address)>,
    /// (kuna `overlapbranch`) Direct target of the CBRANCH seen while
    /// xref-classifying the current instruction, staged for `overlap_watch`.
    overlap_cbranch_target: Option<Address>,
    /// Entry address of the call-fixup whose body is currently being woven in
    /// (C++ `setupCallSpecs(op, fc)`'s non-NULL `fc` argument — the call site
    /// being injected).  While a [`do_injection`](Self::do_injection) for a
    /// call-fixup is xref-classifying its emitted ops, a nested CALL/CALLIND to
    /// the SAME entry must `cancel_inject_id` so the injection does not recurse.
    /// `None` outside a call-fixup injection (the user-op path passes NULL `fc`).
    injecting_entry: Option<Address>,
}

/// Apply explicit-flow and declared-extent precedence before consulting either
/// inferred tail-call rule. The closures keep both classifiers lazy: an applied
/// `BRANCH` fact or an in-extent target prevents them from running at all.
pub(crate) fn select_inferred_tail_call<J, F>(
    branch_override_applied: bool,
    dest_inside_declared_extent: bool,
    tailcalljump: J,
    tailcallframe: F,
) -> Option<&'static str>
where
    J: FnOnce() -> bool,
    F: FnOnce() -> bool,
{
    if branch_override_applied || dest_inside_declared_extent {
        return None;
    }
    if tailcalljump() {
        return Some("tailcalljump");
    }
    if tailcallframe() {
        return Some("tailcallframe");
    }
    None
}

impl<'a, E: FlowEnvironment> FlowInfo<'a, E> {
    /// Prepare for tracing flow for a new function (C++ `FlowInfo::FlowInfo`,
    /// `flow.cc:28`).
    ///
    /// The C++ initializes `baddr`/`eaddr` to the full range of the entry-point
    /// space, `minaddr`/`maxaddr` to the entry address, `insn_max` to `~0`, and
    /// reads `flowoverride_present` from the override.
    pub fn new(data: Funcdata, env: &'a E) -> FlowInfo<'a, E> {
        let entry = data.get_address().clone();
        let space = entry.get_space().expect("FlowInfo: entry has no space").clone();
        let baddr = Address::new(space.clone(), 0);
        let byte_addressed = space.get_word_size() == 1;
        let eaddr = Address::new(space, !0u64);
        // The per-function Override lives on the Funcdata (`localoverride`); the
        // env-routed `has_flow_override` is the W2-era boundary default (always false)
        // and is OR'd in only for back-compat with envs that still carry it.
        let flowoverride_present = data.get_override().has_flow_override() || env.has_flow_override();
        let loader_transfers_present = crate::kuna_stubtailcall::active(data.get_arch());
        FlowInfo {
            data,
            env,
            unprocessed: Vec::new(),
            outofbounds: std::collections::BTreeSet::new(),
            funcbound_cutoffs: std::collections::BTreeSet::new(),
            pool_bound: env.funcbound_flow_enabled() && byte_addressed,
            addrlist: Vec::new(),
            arm_context: env.arm_decode_mode(&entry).is_some(),
            tablelist: Vec::new(),
            injectlist: Vec::new(),
            visited: BTreeMap::new(),
            block_edge1: Vec::new(),
            block_edge2: Vec::new(),
            insn_count: 0,
            insn_max: !0u32,
            baddr,
            eaddr,
            minaddr: entry.clone(),
            maxaddr: entry,
            flowoverride_present,
            loader_transfers_present,
            applied_branch_overrides: std::collections::BTreeSet::new(),
            shared_loops: std::collections::BTreeSet::new(),
            lr_branches: None,
            carmel_stops: None,
            pushed_jumps: None,
            pushed_budget: crate::kuna_pushedjump::FLOW_BUDGET,
            open_pushed_jumps: Vec::new(),
            flags: 0,
            qlst_count: 0,
            inline_head: None,
            inline_recursion: std::collections::BTreeSet::new(),
            fast_callees: Vec::new(),
            inline_targets: BTreeMap::new(),
            inline_fallthroughs: BTreeMap::new(),
            overlap_watch: None,
            overlap_cbranch_target: None,
            injecting_entry: None,
        }
    }

    /// Pull in-lining recursion information from a parent flow (C++
    /// `FlowInfo::forwardRecursion`, `flow.cc:1045`): when preparing p-code for an
    /// in-lined function, the nested generation needs to know which functions are
    /// already on the in-lining stack so it does not re-inline a cycle.
    fn forward_recursion(&mut self, op2: &FlowInfo<'a, E>) {
        self.inline_recursion = op2.inline_recursion.clone();
        self.inline_head = op2.inline_head.clone();
        self.fast_callees = op2.fast_callees.clone();
    }

    /// (kuna) Whether the callee of a fast call is a block to inline: see
    /// [`crate::kuna_fastcall`]. Its flow is followed once to find out, because the
    /// inliner has no way back from a callee it cannot finish.
    fn inlines_fast_callee(&self, entry: &Address) -> bool {
        if self.fast_callees.len() >= crate::kuna_fastcall::MAX_DEPTH
            || self.fast_callees.contains(entry)
            || entry == self.data.get_address()
            || self.data.get_arch().query_callee_proto(entry).is_some()
        {
            return false;
        }
        let Ok(Some(callee)) = self.env.build_inline_funcdata(entry) else { return false };
        let Some(space) = entry.get_space().cloned() else { return false };
        let mut flow = FlowInfo::new(callee, self.env);
        flow.set_range(Address::new(space.clone(), 0), Address::new(space, !0u64));
        flow.set_flags(
            flow_flags::error_outofbounds
                | flow_flags::error_unimplemented
                | flow_flags::error_reinterpreted
                | flow_flags::flow_forinline,
        );
        flow.forward_recursion(self);
        flow.fast_callees.push(entry.clone());
        flow.generate_ops().is_ok() && !flow.has_bad_data() && crate::kuna_fastcall::returns_fast(&flow.data)
    }


    // -----------------------------------------------------------------------
    // option setters (C++ inline)
    // -----------------------------------------------------------------------

    /// Construct a FlowInfo over a partial-clone Funcdata, seeding the cloned
    /// flow's `visited` map (C++ `FlowInfo::FlowInfo(...,const FlowInfo *op2)`,
    /// `flow.cc:54`): the partial reuses the source flow's `visited` so its
    /// `generateBlocks` (fillinBranchStubs / fallthru-edge resolution) sees the
    /// same instruction boundaries.
    #[allow(clippy::mutable_key_type)]
    pub fn new_seeded(
        data: Funcdata,
        env: &'a E,
        visited: VisitedMap,
    ) -> FlowInfo<'a, E> {
        let mut flow = FlowInfo::new(data, env);
        flow.visited = visited;
        flow
    }

    /// Establish the flow bounds (C++ `setRange`, `flow.hh:144`).
    pub fn set_range(&mut self, b: Address, e: Address) {
        self.baddr = b;
        self.eaddr = e;
    }

    pub(crate) fn set_lr_branches(&mut self, plans: Option<&'a crate::kuna_ppc32lrflow::BranchPlans>) {
        self.lr_branches = plans;
    }
    /// Set the maximum number of instructions (C++ `setMaximumInstructions`).
    pub fn set_maximum_instructions(&mut self, max: uint4) {
        self.insn_max = max;
    }
    /// Enable a specific option (C++ `setFlags`).
    pub fn set_flags(&mut self, val: uint4) {
        self.flags |= val;
    }
    /// Disable a specific option (C++ `clearFlags`).
    pub fn clear_flags(&mut self, val: uint4) {
        self.flags &= !val;
    }

    // -----------------------------------------------------------------------
    // flag queries (C++ inline)
    // -----------------------------------------------------------------------

    /// Are there possible unreachable ops (C++ `hasPossibleUnreachable`).
    fn has_possible_unreachable(&self) -> bool {
        (self.flags & flow_flags::possible_unreachable) != 0
    }
    /// Mark that there may be unreachable ops (C++ `setPossibleUnreachable`).
    ///
    /// STUB(W4): the sole W3-portable caller is [`inline_sub_function`](Self::inline_sub_function),
    /// itself a W4 skeleton (no W3 caller yet); kept as the faithful private helper
    /// the W4 inline wave drives.
    #[allow(dead_code)]
    fn set_possible_unreachable(&mut self) {
        self.flags |= flow_flags::possible_unreachable;
    }
    /// Has the given instruction (address) been seen in flow (C++ `seenInstruction`).
    fn seen_instruction(&self, addr: &Address) -> bool {
        self.visited.contains_key(addr)
    }
    /// Does \b this flow have injections (C++ `hasInject`).
    pub fn has_inject(&self) -> bool {
        !self.injectlist.is_empty()
    }
    /// Does \b this flow have unimplemented instructions (C++ `hasUnimplemented`).
    pub fn has_unimplemented(&self) -> bool {
        (self.flags & flow_flags::unimplemented_present) != 0
    }
    /// Does \b this flow reach inaccessible data (C++ `hasBadData`).
    pub fn has_bad_data(&self) -> bool {
        (self.flags & flow_flags::baddata_present) != 0
    }
    /// Does \b this flow out of bound (C++ `hasOutOfBounds`).
    pub fn has_out_of_bounds(&self) -> bool {
        (self.flags & flow_flags::outofbounds_present) != 0
    }
    /// Does \b this flow reinterpret bytes (C++ `hasReinterpreted`).
    pub fn has_reinterpreted(&self) -> bool {
        (self.flags & flow_flags::reinterpreted_present) != 0
    }
    /// (kuna) Did \b this flow reach a branch target with no mapped bytes.
    pub fn has_unmapped_target(&self) -> bool {
        (self.flags & flow_flags::unmappedtarget_present) != 0
    }
    /// Does \b this flow have too many instructions (C++ `hasTooManyInstructions`).
    pub fn has_too_many_instructions(&self) -> bool {
        (self.flags & flow_flags::toomanyinstructions_present) != 0
    }
    /// Is \b this flow to be in-lined (C++ `isFlowForInline`).
    pub fn is_flow_for_inline(&self) -> bool {
        (self.flags & flow_flags::flow_forinline) != 0
    }
    /// Should jump table structure be recorded (C++ `doesJumpRecord`).
    pub fn does_jump_record(&self) -> bool {
        (self.flags & flow_flags::record_jumploads) != 0
    }
    /// Get the number of bytes covered by the flow (C++ `getSize`).
    pub fn get_size(&self) -> int4 {
        // (int4)(maxaddr.getOffset() - minaddr.getOffset())
        self.maxaddr.get_offset().wrapping_sub(self.minaddr.get_offset()) as int4
    }

    /// Clear any discovered flow properties (C++ `clearProperties`, `flow.cc:80`).
    fn clear_properties(&mut self) {
        self.flags &= !(flow_flags::unimplemented_present
            | flow_flags::baddata_present
            | flow_flags::outofbounds_present);
        self.insn_count = 0;
    }

    // -----------------------------------------------------------------------
    // target / branch-target lookups (pure W3-IR; THE flow walk)
    // -----------------------------------------------------------------------

    /// Find the fall-thru p-code op for the given op (C++ `fallthruOp`,
    /// `flow.cc:90`).
    ///
    /// For efficiency this assumes `op` can actually fall-thru.  Returns `None`
    /// if there is no possible p-code op.
    fn fallthru_op(&self, op: OpId) -> Option<OpId> {
        if let Some(&target) = self.inline_fallthroughs.get(&op) {
            return Some(target);
        }
        if let Some(retop) = self.dead_next(op) {
            // same instruction
            if !self.data.obank().get(retop).expect("fallthru_op: stale op").is_instruction_start() {
                return Some(retop);
            }
        }
        // Find address of instruction containing this op.
        let opaddr = self.data.obank().get(op).expect("fallthru_op: stale op").get_addr().clone();
        let (first, size) = self.visited_last_le_owned(&opaddr)?;
        let endaddr = &first + size as i64;
        if endaddr <= opaddr {
            return None;
        }
        self.target(&endaddr).ok()
    }

    /// Return the first p-code op for the instruction at the given address (C++
    /// `target`, `flow.cc:117`).
    ///
    /// If the instruction generated no p-code, fall-thru to the next instruction.
    /// If no op is ultimately found, returns an error (the C++ `LowlevelError`).
    pub fn target(&self, addr: &Address) -> KunaResult<OpId> {
        let mut cur = addr.clone();
        while let Some(stat) = self.visited.get(&cur) {
            if !stat.seqnum.get_addr().is_invalid() {
                if let Some(retop) = self.data.obank().find_op(&stat.seqnum) {
                    return Ok(retop);
                }
                break;
            }
            // Visit fall thru address in case of no-op:
            cur = &cur + stat.size as i64;
        }
        Err(KunaError::lowlevel(Self::target_error_message(addr)))
    }

    /// Snapshot the `visited` map for a post-FlowInfo `target` lookup
    /// (`switchOverJumpTables` runs after the FlowInfo's `data` is moved out).
    #[allow(clippy::mutable_key_type)]
    pub fn target_index_snapshot(&self) -> VisitedMap {
        self.visited.clone()
    }

    fn target_error_message(addr: &Address) -> String {
        let mut msg = String::from("Could not find op at target address: (");
        if let Some(sp) = addr.get_space() {
            msg.push_str(sp.get_name());
        }
        msg.push(',');
        let mut raw = String::new();
        let _ = addr.print_raw(&mut raw);
        msg.push_str(&raw);
        msg.push(')');
        msg
    }

    /// Generate the target PcodeOp for a relative branch (C++ `findRelTarget`,
    /// `flow.cc:151`).
    ///
    /// Returns `Ok(Some(op))` for a properly-internal branch, `Ok(None)` with the
    /// fall-thru address passed back in `res` when the relative branch is really to
    /// the next instruction, and `Err` otherwise (C++ `LowlevelError`).
    fn find_rel_target(&self, op: OpId, res: &mut Address, end: Option<uintm>) -> KunaResult<Option<OpId>> {
        let o = self.data.obank().get(op).expect("find_rel_target: stale op");
        let in0 = o.get_in(0).expect("findRelTarget: BRANCH null in0 (C++ UB)");
        let addr =
            self.data.vbank().get(in0).expect("find_rel_target: stale vn").get_addr().clone();
        let id: uintm = o.get_time().wrapping_add(addr.get_offset() as uintm);
        let opaddr = o.get_addr().clone();
        // A halt inserted earlier in this walk can already own the time just
        // past the decoded instruction. Only original ops are local labels.
        if end.is_some_and(|limit| id > limit) {
            return Err(Self::bad_relative_branch(&opaddr));
        }
        if Some(id) != end {
            let seq = SeqNum::new(opaddr.clone(), id);
            if let Some(target) = self.data.obank().find_op(&seq) {
                return Ok(Some(target));
            }
        }
        if Some(id) == end || self.data.obank().find_op(&SeqNum::new(opaddr.clone(), id.wrapping_sub(1))).is_some() {
            *res = self.relative_continuation(&opaddr)?;
            return Ok(None);
        }
        Err(Self::bad_relative_branch(&opaddr))
    }

    fn relative_continuation(&self, site: &Address) -> KunaResult<Address> {
        if let Some((first, size)) = self.visited_last_le_owned(site) {
            let next = &first + i64::from(size);
            if site < &next {
                return Ok(next);
            }
        }
        Err(Self::bad_relative_branch(site))
    }

    fn bad_relative_branch(opaddr: &Address) -> KunaError {
        let mut msg = String::from("Bad relative branch at instruction : (");
        if let Some(sp) = opaddr.get_space() {
            msg.push_str(sp.get_name());
        }
        msg.push(',');
        let mut raw = String::new();
        let _ = opaddr.print_raw(&mut raw);
        msg.push_str(&raw);
        msg.push(')');
        KunaError::lowlevel(msg)
    }

    /// Return the p-code op a BRANCH/CBRANCH refers to (C++ `branchTarget`,
    /// `flow.cc:189`).
    pub fn branch_target(&self, op: OpId) -> KunaResult<OpId> {
        if let Some(&target) = self.inline_targets.get(&op) {
            return Ok(target);
        }
        let in0 = self
            .data
            .obank()
            .get(op)
            .expect("branch_target: stale op")
            .get_in(0)
            .expect("branchTarget: null in0 (C++ UB)");
        let addr =
            self.data.vbank().get(in0).expect("branch_target: stale vn").get_addr().clone();
        if addr.is_constant() {
            // relative sequence number.  `Address res;` — default/invalid; the C++
            // only reads it back on the `Ok(None)` path, which always writes it
            // first (inside the `op->getAddr() < res` guard).
            let mut res = Address::default();
            if let Some(retop) = self.find_rel_target(op, &mut res, None)? {
                return Ok(retop);
            }
            return self.target(&res);
        }
        self.target(&addr) // normal address target
    }

    /// Replace any reference to the op being inlined with the first op of the
    /// inlined sequence (C++ `updateTarget`, `flow.cc:206`).
    ///
    /// Public in C++ (`flow.hh:150`): used by `doInjection` (W4) to repoint the
    /// target map after an inlined op replaces a call.
    pub fn update_target(&mut self, old_op: OpId, new_op: OpId) {
        let oldaddr =
            self.data.obank().get(old_op).expect("update_target: stale old").get_addr().clone();
        let oldseq =
            self.data.obank().get(old_op).expect("update_target").get_seq_num().clone();
        let newseq =
            self.data.obank().get(new_op).expect("update_target: stale new").get_seq_num().clone();
        if let Some(stat) = self.visited.get_mut(&oldaddr) {
            if stat.seqnum == oldseq {
                stat.seqnum = newseq;
            }
        }
    }

    /// Register a new (non fall-thru) flow target (C++ `newAddress`, `flow.cc:221`).
    fn new_address(&mut self, from: OpId, to: &Address) -> KunaResult<()> {
        if to < &self.baddr || &self.eaddr < to {
            let fromaddr =
                self.data.obank().get(from).expect("new_address: stale from").get_addr().clone();
            self.handle_out_of_bounds(&fromaddr, to)?;
            self.unprocessed.push(to.clone());
            self.outofbounds.insert(to.clone());
            return Ok(());
        }
        if self.seen_instruction(to) {
            let op = self.target(to)?;
            self.op_mark_start_basic(op);
            return Ok(());
        }
        // (kuna, RE-need `discovered-mapped-function-mislabeled`) The target has
        // no bytes in the image, so queueing it decodes nothing: the walk pops it
        // and `load_fill` raises out of the whole flow follow, losing a function
        // whose own bytes disassemble cleanly.  End the path instead, exactly as a
        // target outside a declared extent ends it.
        let mapped = self.env.mapped_flow_image().map_or_else(
            || self.env.code_bytes_mapped(to),
            |image| crate::kuna_mappedflowboundary::mapped_start(image, to),
        );
        if !mapped {
            let fromaddr =
                self.data.obank().get(from).expect("new_address: stale from").get_addr().clone();
            self.handle_unmapped_target(&fromaddr, to);
            self.unprocessed.push(to.clone());
            self.outofbounds.insert(to.clone());
            return Ok(());
        }
        self.addrlist.push(to.clone());
        Ok(())
    }

    // -----------------------------------------------------------------------
    // op flag marks (C++ Funcdata::opMarkStart* — trivial setFlag, ported here)
    // -----------------------------------------------------------------------

    /// Mark the given op as the start of a basic block (C++
    /// `Funcdata::opMarkStartBasic` → `op->setFlag(PcodeOp::startbasic)`).
    fn op_mark_start_basic(&mut self, op: OpId) {
        self.data
            .obank_mut()
            .get_mut(op)
            .expect("op_mark_start_basic: stale op")
            .set_flag(pcodeop_flags::startbasic);
    }

    /// Mark the given op as the first op of its instruction (C++
    /// `Funcdata::opMarkStartInstruction` → `op->setFlag(PcodeOp::startmark)`).
    fn op_mark_start_instruction(&mut self, op: OpId) {
        self.data
            .obank_mut()
            .get_mut(op)
            .expect("op_mark_start_instruction: stale op")
            .set_flag(pcodeop_flags::startmark);
    }

    // -----------------------------------------------------------------------
    // visited-map helpers (the std::map<Address,VisitStat> idioms)
    // -----------------------------------------------------------------------

    /// `visited.upper_bound(addr); if (!=begin) --iter; return *iter` — the last
    /// visited entry with key `<= addr`.  Returns an owned `(key, size)` to avoid
    /// holding a borrow across the surrounding `&self` reads.
    fn visited_last_le_owned(&self, addr: &Address) -> Option<(Address, int4)> {
        self.visited.range(..=addr.clone()).next_back().map(|(k, v)| (k.clone(), v.size))
    }

    /// The successor of `op` in the global \e dead list (C++ `++op->getInsertIter()`
    /// while the op is dead), or `None` at the end.
    fn dead_next(&self, op: OpId) -> Option<OpId> {
        self.data.obank().dead_next(op)
    }

    // -----------------------------------------------------------------------
    // out-of-bounds / reinterpreted reporting
    // -----------------------------------------------------------------------

    /// Generate warning or throw for out-of-bounds flow (C++ `handleOutOfBounds`,
    /// `flow.cc:537`).
    ///
    /// STUB(W4): the `data.warning`/`warningHeader` reporting is the W4 comment
    /// store; the W3 shell sets the discovery flag and returns the error in the
    /// `error_outofbounds` case (faithful), suppressing only the warning text.
    fn handle_out_of_bounds(&mut self, fromaddr: &Address, toaddr: &Address) -> KunaResult<()> {
        if (self.flags & flow_flags::ignore_outofbounds) == 0 {
            let msg = Self::out_of_bounds_message(fromaddr, toaddr);
            if (self.flags & flow_flags::error_outofbounds) == 0 {
                // (kuna) The C++ `data.warning`/`data.warningHeader` calls, no
                // longer stubbed: the range is the whole entry-point space unless
                // a caller declares a function extent, so this fires only under a
                // declared boundary — and a declared end that cuts real flow must
                // say so rather than silently truncating the body.
                self.data.warning(&msg, toaddr);
                if !self.has_out_of_bounds() {
                    self.flags |= flow_flags::outofbounds_present;
                    self.data.warning_header("Function flows out of bounds");
                }
            } else {
                return Err(KunaError::lowlevel(msg));
            }
        }
        Ok(())
    }

    /// (kuna) Report flow into an address the load image cannot supply bytes for.
    ///
    /// Unlike [`Self::handle_out_of_bounds`] this has no error/ignore mode: an
    /// unmapped address is a fact about the image, not a declared-range policy,
    /// and there is nothing to decode there under any setting.
    fn handle_unmapped_target(&mut self, fromaddr: &Address, toaddr: &Address) {
        let mut msg = String::from("Function flow reaches unmapped memory: ");
        msg.push(fromaddr.get_shortcut());
        let mut raw = String::new();
        let _ = fromaddr.print_raw(&mut raw);
        msg.push_str(&raw);
        msg.push_str(" flows to ");
        msg.push(toaddr.get_shortcut());
        let mut raw2 = String::new();
        let _ = toaddr.print_raw(&mut raw2);
        msg.push_str(&raw2);
        self.note_unmapped_flow(&msg, toaddr);
    }

    /// (kuna) Warn at `addr`, and once per function in the header, that flow reached unmapped memory.
    fn note_unmapped_flow(&mut self, msg: &str, addr: &Address) {
        self.data.warning(msg, addr);
        if !self.has_unmapped_target() {
            self.flags |= flow_flags::unmappedtarget_present;
            self.data.warning_header("Function flows into unmapped memory");
        }
    }

    /// (kuna `mappedflowboundary`) Did this checked decode fail on an instruction that flow
    /// reached on a mapped byte but whose encoding runs past the mapped run? That is proved
    /// from the image, whatever error the decode raised first. The flow's own entry has no
    /// decoded path to retain, and an in-lined callee's missing halt would be cloned into a
    /// normal return, so both keep the error.
    fn kuna_truncated_mapped_instruction(&self, curaddr: &Address) -> bool {
        !self.is_flow_for_inline()
            && curaddr != self.data.get_address()
            && self.env.mapped_flow_image().is_some_and(|image| {
                crate::kuna_mappedflowboundary::truncated_instruction(
                    image,
                    self.env.translate(),
                    curaddr,
                )
            })
    }

    /// Build the C++ out-of-bounds error/warning string (`flow.cc:541-547`).
    fn out_of_bounds_message(fromaddr: &Address, toaddr: &Address) -> String {
        let mut msg = String::from("Function flow out of bounds: ");
        msg.push(fromaddr.get_shortcut());
        let mut raw = String::new();
        let _ = fromaddr.print_raw(&mut raw);
        msg.push_str(&raw);
        msg.push_str(" flows to ");
        msg.push(toaddr.get_shortcut());
        let mut raw2 = String::new();
        let _ = toaddr.print_raw(&mut raw2);
        msg.push_str(&raw2);
        msg
    }

    /// Generate warning/exception for a \e reinterpreted address (C++
    /// `reinterpreted`, `flow.cc:624`).
    ///
    /// STUB(W4): warning store; the `error_reinterpreted` exception is faithful.
    fn reinterpreted(&mut self, addr: &Address) -> KunaResult<()> {
        let addr2 = match self.visited_last_le_owned(addr) {
            Some((k, _)) => k,
            None => return Ok(()), // Should never happen
        };
        let mut s = String::from("Instruction at (");
        if let Some(sp) = addr.get_space() {
            s.push_str(sp.get_name());
        }
        s.push(',');
        let mut raw = String::new();
        let _ = addr.print_raw(&mut raw);
        s.push_str(&raw);
        s.push_str(") overlaps instruction at (");
        if let Some(sp) = addr2.get_space() {
            s.push_str(sp.get_name());
        }
        s.push(',');
        let mut raw2 = String::new();
        let _ = addr2.print_raw(&mut raw2);
        s.push_str(&raw2);
        s.push(')');
        s.push('\n');
        if (self.flags & flow_flags::error_reinterpreted) != 0 {
            return Err(KunaError::lowlevel(s));
        }
        if (self.flags & flow_flags::reinterpreted_present) == 0 {
            self.flags |= flow_flags::reinterpreted_present;
            // data.warningHeader(s);  -- STUB(W4)
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // artificial halt
    // -----------------------------------------------------------------------

    /// Create an artificial halt p-code op (C++ `artificialHalt`, `flow.cc:610`).
    ///
    /// A special form of RETURN op annotated with the desired \e type.
    fn artificial_halt(&mut self, addr: &Address, flag: uint4) -> KunaResult<OpId> {
        let haltop = self.data.new_op(1, addr.clone());
        let retop = self.env.resolve_typeop(OpCode::CPUI_RETURN);
        self.data.op_set_opcode(haltop, retop);
        let c = self.data.new_constant(4, 1);
        self.data.op_set_input(haltop, c, 0)?;
        if flag != 0 {
            self.data.op_mark_halt(haltop, flag)?;
        }
        Ok(haltop)
    }

    // -----------------------------------------------------------------------
    // per-instruction processing (THE op-creation order)
    // -----------------------------------------------------------------------

    /// Delete any remaining ops at the end of the instruction (because they have
    /// been predetermined to be dead) (C++ `deleteRemainingOps`, `flow.cc:242`).
    ///
    /// The C++ walks the raw dead list from `oiter` to the end, `opDestroyRaw`-ing
    /// each.  `start` here is the first op (in dead-list order) to delete; the
    /// dead-list slice from `start` to the end is the C++ `[oiter, endDead())`.
    ///
    /// STUB(W3-funcdata): `opDestroyRaw` needs `destroyVarnode` (funcdata_varnode);
    /// the `funcdata_op` wave's `op_destroy_raw` returns the boundary error.  The set
    /// of ops to delete is computed faithfully; the destruction is deferred and
    /// recorded as a loss.  Returns the list of ops the C++ would have destroyed.
    fn delete_remaining_ops(&mut self, start: Option<OpId>) -> KunaResult<()> {
        let start = match start {
            Some(s) => s,
            None => return Ok(()), // oiter == endDead(): nothing to delete
        };
        // Collect [start .. endDead()) by walking the dead list forward from
        // `start`.  A `start` that is no longer on the list deletes nothing (the
        // bank's dead-list navigation reports non-membership as `None`).
        let mut victims: Vec<OpId> = Vec::new();
        let mut cur =
            if self.data.obank().on_dead_list(start) { Some(start) } else { None };
        while let Some(op) = cur {
            victims.push(op);
            cur = self.data.obank().dead_next(op);
        }
        for op in victims {
            //   -- STUB(W3-funcdata): op_destroy_raw needs destroyVarnode; the
            //      funcdata_op wave defers it.  Propagate the boundary error so the
            //      missing surface is explicit (faithful: the C++ destroys here).
            self.data.op_destroy_raw(op)?;
        }
        Ok(())
    }

    /// Follow a CALL whose return continuation is not code as a BRANCH to `dest`.
    fn follow_call_as_branch(
        &mut self,
        curop: OpId,
        dest: &Address,
        maxtime: uintm,
        cursor: &mut Option<OpId>,
        startbasic: &mut bool,
    ) -> KunaResult<()> {
        self.data.op_set_opcode_code(curop, OpCode::CPUI_BRANCH);
        self.new_address(curop, dest)?;
        if self.data.obank().get(curop).expect("call-transfer: stale call op").get_time() >= maxtime {
            self.delete_remaining_ops(*cursor)?;
            *cursor = None;
        }
        *startbasic = true;
        Ok(())
    }

    /// Resolve a branch past the instruction before an expansion can reuse
    /// its target time or a no-return call can discard the last original op.
    fn xref_relative(
        &mut self, op: OpId, end: uintm, maxtime: &mut uintm, isfallthru: &mut bool,
    ) -> KunaResult<()> {
        let mut next = Address::default();
        if let Some(dest) = self.find_rel_target(op, &mut next, Some(end))? {
            self.op_mark_start_basic(dest);
            *maxtime = (*maxtime).max(self.data.obank().get(dest).unwrap().get_time());
        } else {
            self.set_direct_target(op, &next)?;
            *isfallthru = true;
        }
        Ok(())
    }

    /// Analyze control-flow within p-code for a single instruction (C++
    /// `xrefControlFlow`, `flow.cc:266`).
    ///
    /// Walks the raw p-code from `oiter` (the first op of the instruction, given by
    /// `start`) to the end of the dead list, looking for control-flow ops and
    /// adding annotations (startbasic, new addresses, table/inject lists).
    /// `startbasic` persists across calls; `isfallthru` is passed back.  Returns
    /// the last processed op (or `None` if there were no ops).
    ///
    /// The op-creation/classification order here is **observable** (it drives the
    /// SeqNum allocation and the basic-block start marks). `end` is the first
    /// free time at the end of translation, before any local rewrites.
    ///
    /// STUB(W4): `setupCallSpecs`/`setupCallindSpecs` (the CALL/CALLIND cases) need
    /// `FuncCallSpecs` (W4); those branches call the W4 skeletons, which return the
    /// boundary note.  The CALLOTHER-injected check uses the [`FlowEnvironment`]
    /// predicate.  The `fc` injection-context parameter is the W4 `FuncCallSpecs *`.
    fn xref_control_flow(
        &mut self,
        start: Option<OpId>,
        end: uintm,
        startbasic: &mut bool,
        isfallthru: &mut bool,
    ) -> KunaResult<Option<OpId>> {
        let mut op: Option<OpId> = None;
        *isfallthru = false;
        let mut maxtime: uintm = 0; // Deepest internal relative branch
        // Build the op walk: the dead-list slice [start, endDead()).  The C++
        // mutates the list (deleteRemainingOps splices the tail) while iterating;
        // we re-derive the live cursor by tracking which ops are still dead.
        let mut cursor = start;
        while let Some(curop) = cursor {
            let previous = op.replace(curop);
            // Advance the cursor before the body may delete the tail.
            cursor = self.dead_next(curop);
            if *startbasic {
                self.op_mark_start_basic(curop);
                *startbasic = false;
            }
            // (kuna) GH-8817: reclassify V850 jmp [reg] CALLIND -> BRANCHIND.
            if self.env.is_v850_indirect_jmp(&self.data, curop) {
                let branchind = self.env.resolve_typeop(OpCode::CPUI_BRANCHIND);
                self.data.op_set_opcode(curop, branchind);
            }
            self.take_pushed_jump(curop)?;
            match self.computed_return(curop) {
                Some(crate::kuna_returnbranch::ReturnTarget::Computed) => {
                    let branchind = self.env.resolve_typeop(OpCode::CPUI_BRANCHIND);
                    self.data.op_set_opcode(curop, branchind);
                }
                Some(crate::kuna_returnbranch::ReturnTarget::SavedPcs(values)) if cursor.is_none() =>
                {
                    self.follow_saved_pcs(curop, values)?;
                    *isfallthru = false;
                    *startbasic = true;
                    return Ok(self.data.obank().dead_back());
                }
                _ => {}
            }
            match self.data.obank().get(curop).expect("xref_control_flow: stale op").code() {
                OpCode::CPUI_CBRANCH => {
                    let destaddr = self.branch_in0_addr(curop);
                    if destaddr.is_constant() {
                        self.xref_relative(curop, end, &mut maxtime, isfallthru)?;
                    } else if cursor.is_none()
                        && (self.data.get_size() > 0 || self.env.is_import_stub(&destaddr))
                        && self.tail_call_kind(curop, previous, &destaddr) == Some("tailcalljump")
                    {
                        self.recover_conditional_tail_call(curop, &destaddr)?;
                        *isfallthru = true;
                        break;
                    } else {
                        // (kuna overlapbranch) stage the machine-level conditional
                        // target for the fall-through overlap check.
                        self.overlap_cbranch_target = Some(destaddr.clone());
                        self.new_address(curop, &destaddr)?; // generate branch address
                    }
                    *startbasic = true;
                }
                OpCode::CPUI_BRANCH => {
                    let destaddr = self.branch_in0_addr(curop);
                    if destaddr.is_constant() {
                        self.xref_relative(curop, end, &mut maxtime, isfallthru)?;
                        if self.data.obank().get(curop).expect("xref").get_time() >= maxtime {
                            self.delete_remaining_ops(cursor)?;
                            cursor = None;
                        }
                        *startbasic = true;
                    } else if let Some(tailkind) = self.tail_call_kind(curop, previous, &destaddr) {
                        // (kuna) tee-O2 tail-jump: a direct `jmp` to another known
                        // function's entry is a tail call, instead of
                        // new_address()-following the jump INTO the callee (which
                        // would inline a PLT thunk and mis-render it as a
                        // `(*dat_...)(...)` indirect call).
                        self.recover_tail_call(curop, &destaddr, tailkind)?;
                        // Re-derive the successor AFTER the halt insertion so the
                        // next iteration picks up the planted RETURN (the CPUI_CALL
                        // arm's `cursor = dead_next(curop)` idiom).
                        cursor = self.dead_next(curop);
                        *startbasic = true;
                    } else {
                        self.new_address(curop, &destaddr)?;
                        if self.data.obank().get(curop).expect("xref").get_time() >= maxtime {
                            self.delete_remaining_ops(cursor)?;
                            cursor = None;
                        }
                        *startbasic = true;
                    }
                }
                OpCode::CPUI_BRANCHIND => {
                    // (kuna) GH-6882: SPARC struct-return `unimp` after a call.
                    if let Some(producer) = self.env.sparc_struct_ret_trap_producer(&self.data, curop) {
                        crate::kuna_sparcstructret::neutralize_trap_producer(&mut self.data, producer)?;
                        self.data.op_destroy_raw(curop)?;
                        op = None;
                        *isfallthru = true;
                        break;
                    }
                    if let Some((callother, site)) = self.env.kernel_bug_site(&self.data, curop) {
                        let addr =
                            self.data.obank().get(curop).expect("kernelbug: stale op").get_addr().clone();
                        crate::kuna_kernelbug::rewrite(&mut self.data, curop, callother, &site)?;
                        self.data.op_destroy_raw(curop)?;
                        if site.warning {
                            op = Some(callother);
                            continue;
                        }
                        let halt = self.artificial_halt(&addr, pcodeop_flags::noreturn)?;
                        self.data.op_dead_insert_after(halt, callother);
                        cursor = Some(halt);
                        continue;
                    }
                    if let Some(trap) = self.env.brk_trap(&self.data, curop) {
                        if let Some(code) = &trap.code {
                            crate::kuna_brktrap::read_code(&mut self.data, trap.callother, code)?;
                        }
                        let addr =
                            self.data.obank().get(curop).expect("brktrap: stale op").get_addr().clone();
                        let halt = self.artificial_halt(&addr, pcodeop_flags::noreturn)?;
                        self.data.op_dead_insert_after(halt, curop);
                        self.data.op_destroy_raw(curop)?;
                        cursor = Some(halt);
                        continue;
                    }
                    if self.env.is_ud_trap(&self.data, curop) {
                        let addr =
                            self.data.obank().get(curop).expect("udtrap: stale op").get_addr().clone();
                        let halt = self.artificial_halt(&addr, pcodeop_flags::noreturn)?;
                        self.data.op_dead_insert_after(halt, curop);
                        self.data.op_destroy_raw(curop)?;
                        cursor = Some(halt);
                        continue;
                    }
                    self.tablelist.push(curop); // Put off trying to recover the table
                    if self.data.obank().get(curop).expect("xref").get_time() >= maxtime {
                        self.delete_remaining_ops(cursor)?;
                        cursor = None;
                    }
                    *startbasic = true;
                }
                OpCode::CPUI_RETURN => {
                    // A halt after a call and other inserted ops are newer
                    // than every label. Compare the next original op instead.
                    let next = std::iter::successors(cursor, |&id| self.dead_next(id))
                        .map(|id| self.data.obank().get(id).unwrap().get_time())
                        .find(|&time| time < end);
                    if next.is_none_or(|time| time > maxtime) {
                        self.delete_remaining_ops(cursor)?;
                        cursor = None;
                    }
                    *startbasic = true;
                }
                OpCode::CPUI_CALL => {
                    let destaddr = self.branch_in0_addr(curop);
                    let popret = !destaddr.is_constant()
                        && self.env.pops_return_address(&destaddr);
                    let site = self.data.obank().get(curop).expect("xref_control_flow: stale call op").get_addr().clone();
                    let pc_read = self.env.pc_read(&site, &destaddr);
                    if self.env.is_ppc_pc_capture(&self.data, curop) || pc_read.is_data() {
                        if let Some(note) = pc_read.note() {
                            self.data.warning(note, &site);
                        }
                        self.follow_call_as_branch(curop, &destaddr, maxtime, &mut cursor, startbasic)?;
                    } else if !destaddr.is_constant()
                        && (popret || self.env.is_return_discarding_trampoline(&destaddr))
                    {
                        // (kuna calltrampoline / callpopret) The callee throws
                        // the return address away -- jumping back into the
                        // stream, or `ret`ing through the word above it -- so
                        // control never reaches the return address and the
                        // fall-through decode there is junk.  Rewrite CALL ->
                        // BRANCH and follow the target, the same rewrite
                        // `override_flow(BRANCH)` applies by hand -- but here,
                        // and not via the CPUI_BRANCH arm, because that arm
                        // would hand the branch straight to `tail_call_kind`,
                        // which claims it (the fragment is a known function
                        // entry precisely because it is a CALL target) and ends
                        // the caller at a synthetic tail call.
                        let mut destbuf = String::new();
                        let _ = destaddr.print_raw(&mut destbuf);
                        let kind = if popret { "callpopret" } else { "calltrampoline" };
                        self.data.warning(
                            &format!(
                                "{kind}: {destbuf} discards the return address -- \
following this call as a branch"
                            ),
                            &site,
                        );
                        self.follow_call_as_branch(curop, &destaddr, maxtime, &mut cursor, startbasic)?;
                    } else if self.setup_call_specs(curop)? {
                        // The C++ `--oiter` backs up to the op *after* the call —
                        // the noreturn halt `checkForFlowModification` just inserted
                        // via `opDeadInsertAfter` — so the next iteration picks up
                        // the halt (NOT re-reads the call).  Re-derive the successor
                        // of `curop` AFTER the insertion.
                        cursor = self.dead_next(curop);
                    }
                }
                OpCode::CPUI_CALLIND => {
                    if self.setup_callind_specs(curop)? {
                        cursor = self.dead_next(curop);
                    }
                }
                OpCode::CPUI_CALLOTHER => {
                    let in0 = self
                        .data
                        .obank()
                        .get(curop)
                        .expect("xref")
                        .get_in(0)
                        .expect("CALLOTHER null in0 (C++ UB)");
                    let index = self.data.vbank().get(in0).expect("xref: stale vn").get_offset();
                    if self.env.is_injected_userop(index) {
                        self.injectlist.push(curop);
                    }
                }
                _ => {}
            }
        }
        if *isfallthru {
            // Explicit relative branch to end of instruction: next starts a block.
            *startbasic = true;
        } else {
            // Calculate fallthru by looking at the last op.
            match op {
                None => *isfallthru = true, // No ops at all means a fallthru
                Some(lastop) => {
                    match self.data.obank().get(lastop).expect("xref: stale lastop").code() {
                        OpCode::CPUI_BRANCH
                        | OpCode::CPUI_BRANCHIND
                        | OpCode::CPUI_RETURN => {} // branch: no fallthru
                        _ => *isfallthru = true,    // otherwise a fallthru
                    }
                }
            }
        }
        Ok(op)
    }

    /// The Address held by a branch op's first input (its code reference).
    fn branch_in0_addr(&self, op: OpId) -> Address {
        let in0 = self
            .data
            .obank()
            .get(op)
            .expect("branch_in0_addr: stale op")
            .get_in(0)
            .expect("branch in0 is null (C++ UB)");
        self.data.vbank().get(in0).expect("branch_in0_addr: stale vn").get_addr().clone()
    }

    /// (kuna) Rewrite the jump `op` to `destaddr` as a tail call: a CALL with a
    /// full call spec (so the callee resolves by name and its return value flows
    /// out) followed by an artificial RETURN, unless the callee is no-return and
    /// its halt is already planted.  The mirror of the CPUI_CALL arm and
    /// `truncate_indirect_jump`.  The `{tailkind}: recovered tail call` warning at
    /// the site makes the introduced call attributable.
    fn recover_tail_call(
        &mut self,
        op: OpId,
        destaddr: &Address,
        tailkind: &str,
    ) -> KunaResult<()> {
        self.data.op_set_opcode_code(op, OpCode::CPUI_CALL);
        let site =
            self.data.obank().get(op).expect("tail-call: stale call op").get_addr().clone();
        let mut destbuf = String::new();
        let _ = destaddr.print_raw(&mut destbuf);
        self.data.warning(
            &format!("{tailkind}: recovered tail call -> introduced call to {destbuf}"),
            &site,
        );
        if !self.setup_call_specs(op)? {
            let truncop = self.artificial_halt(&site, 0)?;
            self.data.op_dead_insert_after(truncop, op);
        }
        Ok(())
    }

    /// Keep the false edge at the next instruction and call only on the taken
    /// edge. Only the branch to the synthetic taken block is relative.
    fn recover_conditional_tail_call(&mut self, branch: OpId, dest: &Address) -> KunaResult<()> {
        let (skip, taken, call) =
            crate::kuna_tailcalljump::conditional_tail_branches(&mut self.data, branch, dest)?;
        self.recover_tail_call(call, dest, "tailcalljump")?;
        let site = self.data.obank().get(branch).expect("conditional tail: stale branch").get_addr();
        let next = self.relative_continuation(site)?;
        self.set_direct_target(skip, &next)?;
        self.op_mark_start_basic(skip);
        self.op_mark_start_basic(taken);
        Ok(())
    }

    /// (kuna `tailcalljump`) The destination of the computed jump `op` when its
    /// recovered table `jt_idx` names exactly one address and the environment
    /// accepts that address as a tail-call target.
    fn tail_call_table_dest(&self, op: OpId, jt_idx: usize) -> Option<Address> {
        let dest = crate::kuna_tailcalljump::kuna_sole_table_destination(
            self.data.get_jump_table(jt_idx as int4),
        )?;
        self.tail_call_dest(op, dest)
    }

    /// (kuna `gottailcall`) The definition a PLT stub's computed jump `op`
    /// reaches, taken as a tail call before any table is read.
    ///
    /// The loader binds the stub to a function the image defines when the slot
    /// the decoded stub jumps through carries a dynamic relocation naming that
    /// function (`kuna_pltlocal`). The dynamic linker fills the slot with it
    /// either at load (`-z now`), where recovery would read the same one-entry
    /// table from the read-only slot, or on the first call (`-z lazy`), where the
    /// slot is writable and leads to the lazy resolver until then: the resolver
    /// binds it and jumps on with the stub's arguments untouched.
    /// Recovery reads no table from a writable slot, so a lazy stub printed as a
    /// jump through it, `unsigned int export_it_plt(void) { v1 = (*dat_35e8)();
    /// ... }`: a stub that takes nothing, where it forwards everything to the
    /// definition. A call through the stub is already a call to the definition
    /// (`query_call_definition`), lazily bound or not; this takes the stub's own
    /// jump the same way, also where the stub declares a prototype, as every
    /// stub of a library with debug info does (`query_stub_definition`). Of the checks a table's sole destination gets, only a
    /// declared extent covering the definition and `tailcalljump`'s table option
    /// can refuse it here: gottailcall accepts a stub's own definition outright.
    /// What the tail call passes and returns is settled later, when
    /// `ActionDefaultParams` gives it the definition's prototype or refuses the
    /// function (`kuna_gottailcall::bound_tail_pieces`).
    fn bound_stub_dest(&self, op: OpId) -> Option<Address> {
        let jump = self.data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_BRANCHIND);
        let dest = jump.then(|| self.env.query_stub_definition(self.data.get_address())).flatten()?;
        self.tail_call_dest(op, dest)
    }

    /// (kuna `tailcalljump`) `dest` when the computed jump `op` to it is a tail
    /// call: outside the function's declared extent, and taken by the
    /// environment's tail-call test.
    fn tail_call_dest(&self, op: OpId, dest: Address) -> Option<Address> {
        if self.is_inside_declared_extent(&dest) {
            return None;
        }
        let outside = dest < self.baddr || self.eaddr < dest;
        self.env.is_tail_call_table(&self.data, op, &dest, outside).then_some(dest)
    }

    /// (kuna `tailcalljump`) Turn the computed jump `op` into a tail call to its
    /// sole table destination `dest`: the input becomes a code reference to
    /// `dest`, exactly as upstream `RuleSwitchSingle` rewrites a one-destination
    /// switch, and the resulting direct jump takes the direct tail-call rewrite.
    /// The register that carried the address is recorded on the call spec so it
    /// is not recovered as an argument.
    fn recover_table_tail_call(&mut self, op: OpId, dest: &Address) -> KunaResult<()> {
        let carrier = self.jump_target_carrier(op);
        self.set_direct_target(op, dest)?;
        self.recover_tail_call(op, dest, "tailcalljump")?;
        if let Some(idx) = self.data.get_call_specs_index(op) {
            // (kuna `passthrough`) Its target is read at run time: a GOT slot's
            // `jmp *f@GOTPCREL(%rip)`, AArch64's `br x16`.
            self.data.get_call_specs_mut(idx).set_through_slot();
            if let Some(storage) = carrier {
                self.data.get_call_specs_mut(idx).set_jump_target_storage(storage);
            }
        }
        Ok(())
    }

    /// Make `dest` the target of the computed transfer `op`, whose opcode the
    /// caller changes to a direct one.
    fn set_direct_target(&mut self, op: OpId, dest: &Address) -> KunaResult<()> {
        let oldin = self.data.obank().get(op).and_then(|o| o.get_in(0));
        let coderef = self.data.new_code_ref(dest);
        self.data.op_set_input(op, coderef, 0)?;
        if let Some(vn) = oldin {
            let free = self
                .data
                .vbank()
                .get(vn)
                .is_some_and(|v| !v.is_written() && v.has_no_descend());
            if free {
                self.data.delete_varnode(vn)?;
            }
        }
        Ok(())
    }

    /// The addresses the computed jump or return `op` takes that this function
    /// pushed, and whether it takes no other: `None` when it takes none. Another
    /// function's entry is left out. A site the caller stated something about is
    /// the caller's.
    fn pushed_targets(&mut self, op: OpId) -> Option<(Vec<Address>, bool)> {
        let transfer = self.data.obank().get(op)?;
        if !matches!(transfer.code(), OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN) || transfer.get_halt_type() != 0 {
            return None;
        }
        let site = transfer.get_addr().clone();
        if self.data.shares_transfer_address(op)
            || self.data.get_override().get_flow_override(&site) != crate::overrides::flow_type::NONE
            || self.env.stated_jump_targets(&site).is_some()
            || self.env.stated_callee_site(&self.data, &site)
        {
            return None;
        }
        let (env, entry) = (self.env, self.data.get_address());
        let (tables, budget) = (self.data.jumpvec_slice(), &mut self.pushed_budget);
        let jumps = self.pushed_jumps.get_or_insert_with(|| {
            let cases = |table: &crate::jumptable::JumpTable| {
                let to = table.address_table().iter().map(|case| case.get_offset()).collect();
                (table.get_op_address().get_offset(), to)
            };
            env.pushed_jumps(entry, &tables.iter().map(cases).collect(), budget)
        });
        let (known, mut proven) = match jumps.get(&site.get_offset()) {
            Some(to) => (to.known.clone(), to.proven),
            None => (BTreeSet::from([env.leaves_block(entry, &site)?]), false),
        };
        let space = site.get_space()?;
        let mut targets: Vec<Address> =
            known.into_iter().map(|at| Address::new(std::rc::Rc::clone(space), at)).collect();
        let all = targets.len();
        targets.retain(|at| env.query_call(at).is_none());
        proven &= targets.len() == all;
        Some((targets, proven))
    }

    /// Follow the transfer `op` to an address this function pushed as what it
    /// is, a jump inside the function: direct when that is proven to be its one
    /// target, and else a computed jump, which [`Self::recover_jump_tables`] gives
    /// the targets known. With none known it stays what it is.
    fn take_pushed_jump(&mut self, op: OpId) -> KunaResult<()> {
        let Some((targets, proven)) = self.pushed_targets(op).filter(|(targets, _)| !targets.is_empty()) else {
            return Ok(());
        };
        self.data.kuna_set_goes_on_at_push();
        if let ([target], true) = (targets.as_slice(), proven) {
            self.set_direct_target(op, target)?;
            self.data.op_set_opcode_code(op, OpCode::CPUI_BRANCH);
            let site = self.data.obank().get(op).expect("pushed jump: stale op").get_addr().clone();
            self.applied_branch_overrides.insert(site);
        } else {
            self.data.op_set_opcode_code(op, OpCode::CPUI_BRANCHIND);
        }
        Ok(())
    }

    /// Queue again each jump whose table of pushed addresses lacks one that the
    /// flow followed since brings it.
    fn requeue_pushed_jumps(&mut self) {
        for op in self.open_pushed_jumps.clone() {
            let Some(idx) = self.data.find_jump_table_index(op) else { continue };
            let Some((targets, _)) = self.pushed_targets(op) else { continue };
            let table = self.data.get_jump_table(idx as int4).address_table();
            if targets.iter().any(|to| !table.contains(to)) {
                self.tablelist.push(op);
            }
        }
    }

    /// Say of each jump whose known pushed addresses are not proven to be its only
    /// ones that they are assumed, and make one that has a single one direct. No
    /// more flow is to come. Say too that the search for them ended early.
    fn settle_pushed_jumps(&mut self) -> KunaResult<()> {
        for op in std::mem::take(&mut self.open_pushed_jumps) {
            let Some(idx) = self.data.find_jump_table_index(op) else { continue };
            let targets = self.data.get_jump_table(idx as int4).address_table().to_vec();
            let site = self.data.obank().get(op).expect("pushed jump: stale op").get_addr().clone();
            let text = match targets.as_slice() {
                [] => continue,
                [target] => {
                    self.data.remove_jump_table(idx);
                    self.set_direct_target(op, target)?;
                    self.data.op_set_opcode_code(op, OpCode::CPUI_BRANCH);
                    format!("Jump taken to go on at 0x{:x}, the address pushed for it", target.get_offset())
                }
                _ => format!("Jump taken to go on at one of the {} addresses found pushed for it", targets.len()),
            };
            self.data.warning(&text, &site);
        }
        if self.pushed_budget == 0 {
            self.data.warning_header(
                "Too much code to find every jump to a pushed address: code after one may be missing",
            );
        }
        Ok(())
    }

    /// (kuna `tailcalljump`) The register a computed jump `op` reads its target
    /// from (`bx r1`, `mov pc,ip`), traced back through the COPY and mask ops of
    /// the jump's own instruction to a register that instruction does not write;
    /// `None` when the target is computed from no single register
    /// (`ldr pc,[pc,#-4]`).
    fn jump_target_carrier(&self, op: OpId) -> Option<(Address, int4)> {
        let (obank, vbank) = (self.data.obank(), self.data.vbank());
        let seq = obank.get(op)?.get_seq_num().clone();
        let earlier: Vec<OpId> =
            obank.iter_at(seq.get_addr()).filter(|(s, _)| **s < seq).map(|(_, id)| id).collect();
        let mut want = vbank.get(obank.get(op)?.get_in(0)?)?;
        let mut limit = earlier.len();
        loop {
            let pos = earlier[..limit].iter().rposition(|&id| {
                obank
                    .get(id)
                    .and_then(|o| o.get_out())
                    .and_then(|out| vbank.get(out))
                    .is_some_and(|out| out.get_addr() == want.get_addr())
            });
            let Some(pos) = pos else {
                return crate::p4_calls::kuna_calleearitybody::is_register(want.get_addr())
                    .then(|| (want.get_addr().clone(), want.get_size()));
            };
            let def = obank.get(earlier[pos])?;
            if !matches!(def.code(), OpCode::CPUI_COPY | OpCode::CPUI_INT_AND) {
                return None;
            }
            let mut inputs = (0..def.num_input())
                .filter_map(|i| def.get_in(i))
                .filter_map(|vn| vbank.get(vn))
                .filter(|v| !v.is_constant());
            want = inputs.next()?;
            if inputs.next().is_some() {
                return None;
            }
            limit = pos;
        }
    }

    /// Which tail-jump rule, if either, claims this direct machine branch?
    ///
    /// An unconditional branch immediately after a call at the same instruction
    /// address can encode its explicit resume point. A conditional branch still
    /// makes a separate control-flow decision after the call.
    ///
    /// A target inside the current function's declared extent is
    /// intraprocedural, so neither inference rule is consulted there. Else,
    /// [`kuna_tailcalljump`](crate::kuna_tailcalljump) is asked first, so a
    /// branch to a known function entry keeps the existing decision and the
    /// existing `tailcalljump:` warning text; [`kuna_tailcallframe`](
    /// crate::kuna_tailcallframe) then gets the targets the symbol table does not
    /// know.  The returned name is the option that fired, so the introduced call
    /// is attributable to the rule that introduced it.
    fn tail_call_kind(&self, op: OpId, previous: Option<OpId>, dest: &Address) -> Option<&'static str> {
        let branch = self.data.obank().get(op).expect("tail_call_kind: stale op");
        let site = branch.get_addr();
        if site == dest && self.shared_loops.contains(site) {
            return None;
        }
        if branch.code() == OpCode::CPUI_BRANCH
            && previous.and_then(|p| self.data.obank().get(p)).is_some_and(|p| {
                p.get_addr() == site && matches!(p.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)
            })
        {
            return None;
        }
        select_inferred_tail_call(
            self.applied_branch_overrides.contains(site),
            self.is_inside_declared_extent(dest),
            || self.env.is_tail_call_branch(&self.data, op, dest),
            || self.env.is_frame_teardown_tail_call(&self.data, op, dest),
        )
    }

    /// Is the RETURN `op` a computed jump? A stated PPC32 link-register jump
    /// already has its complete target set; other deferred LR returns keep the
    /// path-sensitive proof for later.
    fn computed_return(&self, op: OpId) -> Option<crate::kuna_returnbranch::ReturnTarget> {
        if self.env.defers_return_classification(&self.data, op) {
            let ret = self.data.obank().get(op).expect("deferred return");
            return self.env.stated_jump_targets(ret.get_addr()).map(|_| crate::kuna_returnbranch::ReturnTarget::Computed);
        }
        crate::kuna_returnbranch::return_target(
            &self.data, op, &self.visited, |index| self.env.is_isa_mode_switch(index),
            |site| self.env.octeon_saved_pcs(site),
        ).map(|candidate| {
            if matches!(candidate, crate::kuna_returnbranch::ReturnTarget::SavedPcs(_))
                && self.data.obank().get(op).is_some_and(|ret| self.env.stated_jump_targets(ret.get_addr()).is_some())
            {
                crate::kuna_returnbranch::ReturnTarget::Computed
            } else {
                candidate
            }
        })
    }

    /// Is `addr` part of this function's caller-declared extent?  `get_size()`
    /// is nonzero only when `function bounds` / `--define-function START-END`
    /// supplied an explicit size; the `baddr`/`eaddr` pair is the same range the
    /// flow follower enforces (inclusive at the end).
    fn is_inside_declared_extent(&self, addr: &Address) -> bool {
        self.data.get_size() > 0 && self.baddr <= *addr && *addr <= self.eaddr
    }

    /// Generate p-code for a single machine instruction and process discovered
    /// flow information (C++ `processInstruction`, `flow.cc:401`).
    ///
    /// Returns `true` if the processed instruction has a fall-thru flow.
    ///
    /// STUB(W4)/STUB(W3-funcdata): the actual op-building emitter
    /// ([`FlowEmit`]) defers `newVarnodeOut`/`newCodeRef`; when a decoded
    /// instruction needs either, this method surfaces the precise missing-surface
    /// error (the op shells are still created).  The `oneInstruction` decode, the
    /// `visited`/`minaddr`/`maxaddr` bookkeeping, the `opMarkStartInstruction`
    /// mark, and the `xrefControlFlow` classification are faithful.  The decode
    /// error policies (unimplemented/baddata/too-many) are transcribed.
    pub fn process_instruction(
        &mut self,
        curaddr: &Address,
        startbasic: &mut bool,
    ) -> KunaResult<bool> {
        let mut isfallthru = true;
        let mut step: int4;
        // (kuna overlapbranch) the pair staged by the previous instruction; valid
        // for exactly this call and cleared whether or not it fires.
        let overlap_watch = self.overlap_watch.take();

        if self.insn_count >= self.insn_max {
            if (self.flags & flow_flags::error_toomanyinstructions) != 0 {
                return Err(KunaError::lowlevel("Flow exceeded maximum allowable instructions"));
            }
            // (kuna) Truncate and STOP.  The C++ plants the halt and then decodes
            // `curaddr` anyway, so the next address is queued and the next call
            // truncates again: the "truncation" still walks every reachable
            // instruction, which on an obfuscated function of millions of them is
            // an out-of-memory abort rather than a truncated body.  Halting here
            // caps the decode at `insn_max` instructions plus one halt per address
            // still queued.  The halt is registered in `visited` as the
            // instruction at `curaddr` so a branch arriving here later resolves to
            // it (`target`) instead of raising "Could not find op at target
            // address", and starts a basic block so an incoming edge has one to
            // land on (the `funcboundflow` truncation learned the same lesson).
            let halt = self.artificial_halt(curaddr, pcodeop_flags::badinstruction)?;
            self.op_mark_start_basic(halt);
            self.op_mark_start_instruction(halt);
            let seq =
                self.data.obank().get(halt).expect("truncate: stale halt").get_seq_num().clone();
            self.visited.insert(curaddr.clone(), VisitStat { seqnum: seq, size: 1 });
            // Once per function, not once per cut: every address still queued
            // truncates here too, and on a function this size that is thousands of
            // them.  The header names the knob, because an agent reading a
            // truncated body has to be able to ask for more of it without going
            // looking for the option.
            if !self.has_too_many_instructions() {
                self.flags |= flow_flags::toomanyinstructions_present;
                self.data.warning_header(&format!(
                    "Exceeded the {} instruction budget: some flow is truncated \
(raise it with `--option maxinstruction N`, or make the overrun fatal again with \
`--option errortoomanyinstructions on`)",
                    self.insn_max
                ));
                self.data.warning("Too many instructions -- truncating flow here", curaddr);
            }
            return Ok(false);
        }
        self.insn_count += 1;

        // Track whether the dead list was empty, and the marker op before decode
        // (the C++ caches `--endDead()` so it can find the first new op afterward).
        let emptyflag = self.data.obank().empty();
        let marker: Option<OpId> = if emptyflag { None } else { self.dead_tail() };

        // (the per-function Override lives on the Funcdata; `localoverride`).
        let explicit: uint4 = if self.flowoverride_present {
            self.data.get_override().get_flow_override(curaddr)
        } else {
            crate::overrides::flow_type::NONE
        };
        let flowoverride = if self.loader_transfers_present {
            crate::kuna_stubtailcall::flow_override(self.data.get_arch(), curaddr, explicit)
        } else {
            explicit
        };

        let mode = self.arm_context.then(|| self.env.arm_decode_mode(curaddr)).flatten();
        if curaddr == self.data.get_address() {
            if let Some(mode) = mode { self.env.preserve_arm_decode_mode(curaddr, mode, true); }
        }
        let mut emit = FlowEmit::new(&mut self.data, self.env);
        let decoded = match self.env.mapped_flow_image() {
            Some(image) => self.env.translate().one_instruction_checked(&mut emit, curaddr, image),
            None => self.env.translate().one_instruction(&mut emit, curaddr),
        };
        match decoded {
            Ok(s) => {
                let emit_err = emit.error;
                step = s;
                if let Some(err) = emit_err {
                    // A `new*` factory threw mid-`dump` (the C++ exception unwinds
                    // out of `oneInstruction`).  The `PcodeEmit::dump` trait method
                    // is infallible, so the error was captured; re-raise it here, at
                    // the same point the C++ exception would propagate.
                    return Err(err);
                }
                if let Some(mode) = mode {
                    self.env.preserve_arm_decode_mode(curaddr, mode, false);
                }
            }
            Err(err) => {
                let overlap_step = if matches!(err, KunaError::DataUnavail { .. }) {
                    self.env.mapped_flow_image().and_then(|image| {
                        crate::kuna_mappedflowboundary::unmapped_overlap_step(
                            image,
                            self.env.translate(),
                            self.env.overlap_branch_enabled(),
                            curaddr,
                            &overlap_watch,
                        )
                    })
                } else {
                    None
                };
                step = match overlap_step {
                    Some(step) => step,
                    None if self.kuna_truncated_mapped_instruction(curaddr) => {
                        self.artificial_halt(curaddr, pcodeop_flags::missing)?;
                        let msg = crate::kuna_mappedflowboundary::truncated_warning(curaddr);
                        self.note_unmapped_flow(&msg, curaddr);
                        1
                    }
                    None => self.handle_decode_error(curaddr, err)?,
                };
            }
        }

        // (kuna overlapbranch) The previous instruction was a conditional branch
        // whose own target lands strictly inside the instruction just decoded --
        // the fall-through decode has swallowed the branch target (the x86
        // anti-disassembly junk-lead-byte idiom).  The explicitly encoded target
        // wins: drop the ops this decode emitted and end the fall-through edge
        // with a halt at its own address, so the target is decoded on its own
        // boundary by the pending addrlist entry.  Nothing already committed to
        // is moved -- the loser is the instruction currently being decoded.
        let overlap_offsets = overlap_watch.as_ref().and_then(|(fallthru, target)| {
            let same_space = target.get_space().map(|sp| sp.get_index())
                == curaddr.get_space().map(|sp| sp.get_index());
            if fallthru == curaddr && same_space {
                Some((fallthru.get_offset(), target.get_offset()))
            } else {
                None
            }
        });
        if crate::kuna_overlapbranch::kuna_overlaps_pending_branch(
            self.env.overlap_branch_enabled(),
            curaddr.get_offset(),
            step,
            overlap_offsets,
        ) && !self.kuna_overlap_reconverges(curaddr, step, &overlap_watch)
        {
            let bogus = if emptyflag {
                self.dead_head()
            } else {
                marker.and_then(|m| self.dead_next(m))
            };
            self.delete_remaining_ops(bogus)?;
            self.artificial_halt(curaddr, pcodeop_flags::badinstruction)?;
            let mut target = String::new();
            if let Some((_, t)) = overlap_watch.as_ref() {
                let _ = t.print_raw(&mut target);
            }
            self.data.warning(
                &format!(
                    "overlapbranch: this instruction overlaps the branch target at {target}; \
truncating the fall-through here"
                ),
                curaddr,
            );
            step = 1;
        }

        self.note_late_marks();
        let end_time = self.data.obank().get_uniq_id();
        // (Insert with an INVALID seqnum; the first-op seqnum is filled in below.)
        self.visited.insert(
            curaddr.clone(),
            VisitStat { seqnum: invalid_seqnum(), size: step },
        );

        // Update min/max address.
        if curaddr < &self.minaddr {
            self.minaddr = curaddr.clone();
        }
        let endaddr = curaddr + step as i64;
        if self.maxaddr < endaddr {
            self.maxaddr = endaddr.clone();
        }

        if !self.data.get_arch().nullable_relocations.is_empty() {
            let first = if emptyflag { self.dead_head() } else { marker.and_then(|op| self.dead_next(op)) };
            let mut ops = Vec::new();
            let mut cursor = first;
            while let Some(op) = cursor { ops.push(op); cursor = self.dead_next(op); }
            crate::kuna_nullable_reloc::materialize(&mut self.data, curaddr, step, &ops);
        }

        if flowoverride != crate::overrides::flow_type::NONE {
            self.env.prepare_flow_override(&mut self.data, curaddr, flowoverride)?;
        }

        // oiter points at first new op: beginDead() if was empty, else ++marker.
        let first_new: Option<OpId> = if emptyflag {
            self.dead_head()
        } else {
            marker.and_then(|m| self.dead_next(m))
        };

        self.overlap_cbranch_target = None; // (kuna overlapbranch) per-instruction
        let mut ends_in_call = false;
        if let Some(firstop) = first_new {
            // (kuna retpushedhalf) The push/pop stack-maintenance shape is only
            // visible here: copy propagation later collapses the store and the
            // load into a bare register-to-register COPY.
            let mut insn_ops = vec![firstop];
            while let Some(next) = self.dead_next(*insn_ops.last().expect("non-empty")) {
                insn_ops.push(next);
            }
            crate::kuna_x86gotslot::mark_plain_immediate(&mut self.data, curaddr, step as usize, &insn_ops);
            crate::kuna_retpushedhalf::observe_instruction(&mut self.data, &insn_ops);
            if crate::kuna_retpushedhalf::pushes_value(&self.data, &insn_ops) {
                let fallthrough = (curaddr + step as i64).get_offset();
                self.data.kuna_pushed_registers_mut().note_push_fallthrough(fallthrough);
            }
            if flowoverride == crate::overrides::flow_type::NONE {
                super::kuna_atomicxadd::observe(&mut self.data, &insn_ops);
            }
            ends_in_call = self.pool_bound && self.ends_in_unconditional_call(&insn_ops);
            let seq = self.data.obank().get(firstop).expect("process: stale firstop").get_seq_num().clone();
            if let Some(stat) = self.visited.get_mut(curaddr) {
                stat.seqnum = seq;
            }
            self.op_mark_start_instruction(firstop);
            if flowoverride != crate::overrides::flow_type::NONE {
                // (kuna) A refused override is a rejected caller assertion, not a
                // dead function.  `override_flow` refuses before it mutates
                // anything, so what follows is the IR this run would have produced
                // with no override at all -- decompile it, and let the front-end
                // report the refusal (`Funcdata::note_rejected_flow_override`).
                // Aborting instead deleted the whole body and, on the text CLI,
                // reported success for it.
                match self.data.override_flow(curaddr, flowoverride) {
                    Ok(()) if flowoverride == crate::overrides::flow_type::BRANCH => {
                        self.applied_branch_overrides.insert(curaddr.clone());
                    }
                    Ok(()) => {}
                    Err(e) => {
                        let reason = e.explain().to_string();
                        self.data.note_rejected_flow_override(
                            curaddr.clone(),
                            flowoverride,
                            &reason,
                        );
                    }
                }
            }
            self.xref_control_flow(Some(firstop), end_time, startbasic, &mut isfallthru)?;
        }

        if isfallthru {
            let next = curaddr + step as i64;
            // (kuna overlapbranch) arm the overlap check for the fall-through this
            // instruction is about to push: only a forward conditional target can
            // be swallowed by the fall-through's own encoding.
            self.overlap_watch = match self.overlap_cbranch_target.take() {
                Some(t) if t > next => Some((next.clone(), t)),
                _ => None,
            };
            if self.is_funcbound_fallthru(&next) && !self.admit_shared_loop(curaddr, &next) {
                // (kuna funcboundflow) Fall-through has reached the entry of the
                // next function. The preceding call may be no-return, but
                // the boundary alone cannot prove that. Plant an artificial RETURN and
                // stop, instead of decoding the next function's body into this
                // one (the cross-function merge bug).  Mirrors the noreturn-call
                // halt in `check_for_flow_modification`; the halt is appended
                // after the current instruction's ops by `artificial_halt`.
                // It starts a basic block because `collect_edges` emits a
                // fall-through edge for a CBRANCH regardless, and without a
                // boundary that edge is a self-loop on the branch's own block.  It
                // is NOT marked an instruction start: `fallthru_op` can only reach
                // it as a same-instruction op, the next address being undecoded.
                // The boundary address still maps to that halt. This gives a
                // processed p-code-free chain a valid endpoint when it walks to
                // `next`, without claiming the foreign entry was decoded or
                // weakening errors for any address before the proven cutoff.
                let halt = self.artificial_halt(curaddr, pcodeop_flags::noreturn)?;
                self.op_mark_start_basic(halt);
                let seq = self
                    .data
                    .obank()
                    .get(halt)
                    .expect("funcboundflow: stale halt")
                    .get_seq_num()
                    .clone();
                // Discovery can have visited the boundary through another path
                // and recorded a p-code-free instruction there. Replace only
                // that invalid sentinel (or a vacant entry); never hide a real
                // decoded op at the foreign entry.
                let needs_halt = self
                    .visited
                    .get(&next)
                    .map(|stat| stat.seqnum.get_addr().is_invalid())
                    .unwrap_or(true);
                if needs_halt {
                    self.visited.insert(next.clone(), VisitStat { seqnum: seq, size: 1 });
                }
                self.funcbound_cutoffs.insert(next);
                self.data.warning(
                    "funcboundflow: fall-through reached the next function entry; truncating flow here",
                    curaddr,
                );
                isfallthru = false;
            } else if ends_in_call && self.is_pool_fallthru(&next) {
                // (kuna funcboundflow) The call's fall-through is the function's
                // own literal pool, so the call does not return. The halt stays
                // in the call's block, as a known no-return callee's does, and
                // `next` out of `visited`: only this fall-through reaches a pool
                // word.
                self.artificial_halt(curaddr, pcodeop_flags::noreturn)?;
                self.data.warning(
                    "funcboundflow: the call's fall-through is this function's literal pool; truncating flow here",
                    curaddr,
                );
                isfallthru = false;
            } else if self.baddr <= next
                && next <= self.eaddr
                && !self.is_flow_for_inline()
                && self.env.mapped_flow_image().is_some_and(|image| {
                    !crate::kuna_mappedflowboundary::mapped_start(image, &next)
                })
            {
                self.handle_unmapped_target(curaddr, &next);
                self.register_missing_halt(&next)?;
                self.outofbounds.insert(next);
                isfallthru = false;
            } else {
                self.addrlist.push(next);
            }
        }
        Ok(isfallthru)
    }

    /// (kuna `overlapbranch`) Do the fall-through decode at `curaddr` and the
    /// branch target's own decode end at the same address?  True means they are
    /// the same instruction with leading bytes skipped — glibc's conditional-`LOCK`
    /// idiom, where both streams are real — and the truncation must not fire.
    /// See [`kuna_overlapbranch::kuna_streams_reconverge`](crate::kuna_overlapbranch).
    ///
    /// Runs only once the cheap strict-interior test has already matched, which it
    /// never does in ordinary code, so the extra decode costs nothing in practice.
    fn kuna_overlap_reconverges(
        &self,
        curaddr: &Address,
        step: int4,
        watch: &Option<(Address, Address)>,
    ) -> bool {
        let target = match watch {
            Some((_, t)) => t,
            None => return true,
        };
        let len = self.env.translate().instruction_length(target).ok();
        crate::kuna_overlapbranch::kuna_streams_reconverge(
            curaddr.get_offset(),
            step,
            target.get_offset(),
            len,
        )
    }

    /// (kuna `funcboundflow`) Is the last op of one instruction's `ops` a
    /// `CALL`/`CALLIND` that no `CBRANCH` makes conditional?
    fn ends_in_unconditional_call(&self, ops: &[OpId]) -> bool {
        let mut last = None;
        let mut conditional = false;
        for &op in ops {
            let Some(o) = self.data.obank().get(op) else { continue };
            last = Some(o.code());
            conditional |= o.code() == OpCode::CPUI_CBRANCH;
        }
        !conditional && matches!(last, Some(OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
    }

    /// (kuna `funcboundflow`) Is the fall-through to `next` the start of this
    /// function's literal pool, allowing for the compiler's alignment padding?
    /// See
    /// [`kuna_should_bound_at_pool`](crate::kuna_funcboundflow::kuna_should_bound_at_pool).
    fn is_pool_fallthru(&self, next: &Address) -> bool {
        let pad = self.env.funcbound_pool_pad(next);
        crate::kuna_funcboundflow::kuna_should_bound_at_pool(
            pad,
            pad.is_some_and(|pad| pad == 0 || self.env.funcbound_padding_run(next, pad as int4)),
        )
    }

    fn admit_shared_loop(&mut self, site: &Address, next: &Address) -> bool {
        let Some(raw) = self.env.raw_ppc32() else { return false };
        if self.flowoverride_present || self.data.get_size() > 0 {
            return false;
        }
        let Some(op) = self.dead_tail() else { return false };
        let Some(call) = self.data.obank().get(op) else { return false };
        if call.get_addr() != site || call.code() != OpCode::CPUI_CALL || self.data.num_calls() == 0 {
            return false;
        }
        // setup_call_specs appends the current call. Never search the
        // caller's earlier calls or infer a destination from a symbol name.
        let spec = self.data.get_call_specs(self.data.num_calls() - 1);
        if spec.get_op() != op
            || !raw.returns_to_loop(&self.data, site, next, spec.get_entry_address())
        {
            return false;
        }
        self.shared_loops.insert(next.clone());
        true
    }

    /// (kuna `funcboundflow`) Should a fall-through to `next` be truncated because
    /// it is the entry of another known function (so the walk has run off the end
    /// of the current function)?  Gated by `option funcboundflow`
    /// (`funcbound_flow_enabled`); when on, resolves `next` against the symbol
    /// table via [`query_call`](FlowEnvironment::query_call), excludes the
    /// current function's own entry, and keeps entries inside an explicit
    /// function extent in the same flow. A foreign entry whose instruction is a
    /// real `RETURN` is admitted; processing that one instruction terminates the
    /// walk naturally and cannot consume anything beyond it. See
    /// [`kuna_funcboundflow`].
    fn is_funcbound_fallthru(&self, next: &Address) -> bool {
        // Fast-path the default-off gate: no symbol-table lookup per instruction.
        if !self.env.funcbound_flow_enabled() {
            return false;
        }
        // A caller-declared extent is authoritative and this common in-range
        // case needs no symbol-table lookup or one-instruction probe.
        if self.is_inside_declared_extent(next) {
            return false;
        }
        let next_is_known_function = self.env.query_call(next).is_some();
        let next_is_self = next == self.data.get_address();
        // Probe only the rare candidate that the old rule would have bounded.
        // A decode failure (or an environment without the probe) returns false
        // and therefore preserves the conservative boundary.
        let next_is_unconditional_return = next_is_known_function
            && !next_is_self
            && self.env.funcbound_entry_is_unconditional_return(next);
        crate::kuna_funcboundflow::kuna_should_bound_at_entry(
            true,
            next_is_known_function,
            next_is_self,
            next_is_unconditional_return,
        )
    }

    /// Apply the decode-error policy for an `oneInstruction` failure (C++
    /// `processInstruction`'s `catch` ladder, `flow.cc:441-475`).
    ///
    /// Returns the instruction `step` to record.  The unimplemented/baddata
    /// branches and the ignore/error/truncate policy bits are transcribed.
    fn handle_decode_error(&mut self, curaddr: &Address, err: KunaError) -> KunaResult<int4> {
        match &err {
            KunaError::Unimpl { instruction_length, .. } => {
                let reports = self.env.decode_halt_reports();
                if (self.flags & flow_flags::ignore_unimplemented) != 0 {
                    let step = *instruction_length;
                    if !self.has_unimplemented() {
                        self.flags |= flow_flags::unimplemented_present;
                        if reports {
                            self.data.warning_header(
                                crate::kuna_decodehalt::UNIMPLEMENTED_IGNORED_HEADER,
                            );
                        }
                    }
                    Ok(step)
                } else if (self.flags & flow_flags::error_unimplemented) != 0 {
                    Err(err) // rethrow
                } else {
                    // Add infinite loop instruction (pretend size 1).
                    self.artificial_halt(curaddr, pcodeop_flags::unimplemented)?;
                    if reports {
                        self.data
                            .warning(crate::kuna_decodehalt::UNIMPLEMENTED_WARNING, curaddr);
                    }
                    if !self.has_unimplemented() {
                        self.flags |= flow_flags::unimplemented_present;
                        if reports {
                            self.data
                                .warning_header(crate::kuna_decodehalt::UNIMPLEMENTED_HEADER);
                        }
                    }
                    Ok(1)
                }
            }
            KunaError::BadData { .. } => {
                if (self.flags & flow_flags::error_unimplemented) != 0 {
                    Err(err) // rethrow
                } else {
                    self.artificial_halt(curaddr, pcodeop_flags::badinstruction)?;
                    let reports = self.env.decode_halt_reports();
                    if reports {
                        self.data
                            .warning(crate::kuna_decodehalt::BAD_INSTRUCTION_WARNING, curaddr);
                        if let Some(hint) = self.env.decode_failure_hint(curaddr) {
                            self.data.warning(&hint, curaddr);
                        }
                    }
                    if !self.has_bad_data() {
                        self.flags |= flow_flags::baddata_present;
                        if reports {
                            self.data
                                .warning_header(crate::kuna_decodehalt::BAD_INSTRUCTION_HEADER);
                        }
                    }
                    Ok(1)
                }
            }
            // The C++ only catches UnimplError/BadDataError here; any other error
            // (LowlevelError, ...) propagates out of processInstruction.
            _ => Err(err),
        }
    }

    /// First / last op of the global dead list (helpers for the marker idiom).
    fn dead_head(&self) -> Option<OpId> {
        self.data.obank().dead_front()
    }
    fn dead_tail(&self) -> Option<OpId> {
        self.data.obank().dead_back()
    }

    // -----------------------------------------------------------------------
    // fall-thru walk (the addrlist stack discipline)
    // -----------------------------------------------------------------------

    /// Figure out how far we can follow fall-thru instructions from the top of the
    /// `addrlist` stack before hitting something already seen (C++
    /// `setFallthruBound`, `flow.cc:507`).
    ///
    /// Passes back the first already-seen address in `bound`; returns `false` if
    /// the top address has already been visited (it is popped).
    fn set_fallthru_bound(&mut self, bound: &mut Address) -> KunaResult<bool> {
        let addr = self.addrlist.last().expect("set_fallthru_bound: empty addrlist").clone();
        // We compute the predecessor (last <= addr) and its successor.
        let le = self.visited_last_le_owned(&addr);
        if let Some((first, size)) = le {
            if addr == first {
                // Already visited this address: make sure it starts a basic block.
                let op = self.target(&addr)?;
                self.op_mark_start_basic(op);
                self.addrlist.pop();
                return Ok(false);
            }
            if addr < &first + size as i64 {
                self.reinterpreted(&addr)?;
            }
        }
        // ++iter: the first visited key strictly greater than addr.
        let next_key = self.visited.range((std::ops::Bound::Excluded(addr.clone()), std::ops::Bound::Unbounded)).next().map(|(k, _)| k.clone());
        match next_key {
            Some(k) => *bound = k,
            None => *bound = self.eaddr.clone(),
        }
        Ok(true)
    }

    /// Process the next sequence of instructions in fall-thru order (C++
    /// `fallthru`, `flow.cc:563`).
    fn fallthru(&mut self) -> KunaResult<()> {
        let mut bound = self.eaddr.clone();
        if !self.set_fallthru_bound(&mut bound)? {
            return Ok(());
        }
        let mut startbasic = true;
        loop {
            let curaddr = self.addrlist.pop().expect("fallthru: empty addrlist");
            let fallthruflag = self.process_instruction(&curaddr, &mut startbasic)?;
            if !fallthruflag {
                break;
            }
            if self.addrlist.is_empty() {
                break;
            }
            let backaddr = self.addrlist.last().expect("fallthru: addrlist back").clone();
            if bound <= backaddr {
                if bound == backaddr
                    && (bound != self.eaddr || self.seen_instruction(&backaddr))
                {
                    if startbasic {
                        let op = self.target(&backaddr)?;
                        self.op_mark_start_basic(op);
                    }
                    self.addrlist.pop();
                    break;
                }
                if bound == self.eaddr {
                    if backaddr <= self.eaddr {
                        // (kuna) `eaddr` is the last IN-BODY byte, so an
                        // instruction that STARTS on it is inside the range --
                        // `new_address` admits a branch to the very same address
                        // (`eaddr < to`).  Upstream can compare equal here only at
                        // the top of memory, because its `eaddr` is the space's
                        // highest address; under a declared extent it is every
                        // function's last instruction, and calling that one out of
                        // bounds dropped the closing `ret` of a CORRECTLY declared
                        // body.  Decode it — the fall-through past it is caught on
                        // the next lap, where `backaddr` really is above `eaddr`.
                        continue;
                    }
                    self.handle_out_of_bounds(&self.eaddr.clone(), &backaddr)?;
                    self.outofbounds.insert(backaddr.clone());
                    self.unprocessed.push(backaddr);
                    self.addrlist.pop();
                    return Ok(());
                }
                if !self.set_fallthru_bound(&mut bound)? {
                    return Ok(()); // Reset bound
                }
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // unprocessed-address cleanup (branch stubs)
    // -----------------------------------------------------------------------

    /// Add any remaining un-followed addresses to the `unprocessed` list (C++
    /// `findUnprocessed`, `flow.cc:852`).
    fn find_unprocessed(&mut self) -> KunaResult<()> {
        let addrs: Vec<Address> = self.addrlist.clone();
        for addr in addrs {
            if self.seen_instruction(&addr) {
                let op = self.target(&addr)?;
                self.op_mark_start_basic(op);
            } else {
                self.unprocessed.push(addr);
            }
        }
        Ok(())
    }

    /// Sort and deduplicate the `unprocessed` list (C++ `dedupUnprocessed`,
    /// `flow.cc:868`).
    fn dedup_unprocessed(&mut self) {
        if self.unprocessed.is_empty() {
            return;
        }
        self.unprocessed.sort();
        self.unprocessed.dedup();
    }

    /// Was `addr` deliberately excluded by a `funcboundflow` cutoff in the same
    /// address space?
    fn funcbound_clips(&self, addr: &Address) -> bool {
        let Some(space) = addr.get_space() else {
            return false;
        };
        self.funcbound_cutoffs.iter().any(|cutoff| {
            cutoff
                .get_space()
                .map(|candidate| candidate.get_index() == space.get_index())
                .unwrap_or(false)
                && cutoff.get_offset() <= addr.get_offset()
        })
    }

    /// Register a resolvable cutoff before queued paths can reach it through NOPs.
    /// Only an existing missing halt is shared; any other op at `addr` (a
    /// `funcboundflow` no-return halt, say) belongs to another edge and is replaced
    /// in `visited`, as upstream stub filling does.
    fn register_missing_halt(&mut self, addr: &Address) -> KunaResult<()> {
        if let Some(op) = self.visited.get(addr).and_then(|stat| {
            if stat.seqnum.get_addr().is_invalid() {
                None
            } else {
                self.data.obank().find_op(&stat.seqnum).filter(|&op| {
                    self.data
                        .obank()
                        .get(op)
                        .is_some_and(|op| op.get_halt_type() & pcodeop_flags::missing != 0)
                })
            }
        }) {
            self.op_mark_start_basic(op);
            return Ok(());
        }
        let op = self.artificial_halt(addr, pcodeop_flags::missing)?;
        self.op_mark_start_basic(op);
        self.op_mark_start_instruction(op);
        let seq = self
            .data
            .obank()
            .get(op)
            .expect("missing halt: stale op")
            .get_seq_num()
            .clone();
        self.visited.insert(addr.clone(), VisitStat { seqnum: seq, size: 1 });
        Ok(())
    }

    /// (kuna) Plant the RETURN a dispatch reaches when its target is the
    /// caller's return address, at an address no instruction is decoded from.
    /// `false` when an instruction is already decoded there: the caller-return
    /// destination cannot be represented and must be dropped.
    fn kuna_return_stub(&mut self, addr: &Address) -> KunaResult<bool> {
        if let Some(stat) = self.visited.get(addr) {
            let planted = self.data.obank().find_op(&stat.seqnum).and_then(|op| self.data.obank().get(op))
                .is_some_and(|op| op.code() == OpCode::CPUI_RETURN && op.get_in(0)
                    .and_then(|v| self.data.vbank().get(v)).is_some_and(|v| v.is_constant() && v.get_offset() == 0)
                    && stat.size == 1);
            return Ok(planted);
        }
        let op = self.data.new_op(1, addr.clone());
        let retop = self.env.resolve_typeop(OpCode::CPUI_RETURN);
        self.data.op_set_opcode(op, retop);
        let zero = self.data.new_constant(1, 0);
        self.data.op_set_input(op, zero, 0)?;
        self.op_mark_start_basic(op);
        self.op_mark_start_instruction(op);
        let seqnum = self.data.obank().get(op).expect("return stub").get_seq_num().clone();
        self.visited.insert(addr.clone(), VisitStat { seqnum, size: 1 });
        Ok(true)
    }

    /// Fill-in artificial HALT p-code for `unprocessed` addresses (C++
    /// `fillinBranchStubs`, `flow.cc:891`).
    fn fillin_branch_stubs(&mut self) -> KunaResult<()> {
        self.find_unprocessed()?;
        self.dedup_unprocessed();
        let addrs: Vec<Address> = self.unprocessed.clone();
        for addr in addrs {
            // (kuna) A caller-declared extent (`--define-function START-END`) is the
            // only thing that narrows the flow range, and a branch that leaves it
            // leaves an address the walk deliberately never decoded.  `collect_edges`
            // then asks `target` for the edge head and upstream throws "Could not
            // find op at target address", so declaring an extent that cuts any real
            // edge produced no C at all.  Register the stub as the instruction at
            // that address and the edge lands on it -- the clipped body plus the
            // `Function flows out of bounds` header the warning path already emits.
            // Restricted to a proven declared or discovered cutoff on purpose:
            // an unprocessed address before every cutoff means an op that should
            // exist does not, and resolving it to a halt would truncate a function
            // instead of reporting the defect.
            if self.outofbounds.contains(&addr) || self.funcbound_clips(&addr) {
                self.register_missing_halt(&addr)?;
            } else {
                let op = self.artificial_halt(&addr, pcodeop_flags::missing)?;
                self.op_mark_start_basic(op);
                self.op_mark_start_instruction(op);
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // block building (collectEdges / splitBasic / connectBasic)
    // -----------------------------------------------------------------------

    /// Collect edges between basic blocks as PcodeOp→PcodeOp pairs (C++
    /// `collectEdges`, `flow.cc:908`).
    ///
    /// Edges are generated for fall-thru to a block-start op or for an explicit
    /// branch.  The `mark` discipline for de-duplicating BRANCHIND table edges is
    /// transcribed (the C++ `setMark`/`clearMark` over `block_edge` tails).
    ///
    /// STUB(W4): `data.findJumpTable(op)` (the BRANCHIND case) needs the W4
    /// `JumpTable`; the W3 shell treats every BRANCHIND as having no table (the
    /// "partial flow analysis: assume no branches out" C++ path), which is exactly
    /// the C++ behavior when `findJumpTable` returns null.
    fn collect_edges(&mut self) -> KunaResult<()> {
        if self.data.bblocks_get_size() != 0 {
            return Err(KunaError::lowlevel("Basic blocks already calculated\n"));
        }
        let order: Vec<OpId> = self.data.obank().iter_dead().collect();
        for (idx, &op) in order.iter().enumerate() {
            let nextstart = match order.get(idx + 1) {
                None => true,
                Some(&next) => {
                    self.data.obank().get(next).expect("collect_edges: stale next").is_block_start()
                }
            };
            match self.data.obank().get(op).expect("collect_edges: stale op").code() {
                OpCode::CPUI_BRANCH => {
                    let targ = self.branch_target(op)?;
                    self.block_edge1.push(op);
                    self.block_edge2.push(targ);
                }
                OpCode::CPUI_BRANCHIND => {
                    //   no JumpTable -> assume no out-branches (partial flow).
                    if let Some(jt_idx) = self.data.find_jump_table_index(op) {
                        let num = self.data.get_jump_table(jt_idx as int4).num_entries();
                        // (kuna, angr `test_decompiling_optimized_memcpy`,
                        // `option unrolledguard`) Inside a jump-table-recovery
                        // partial clone, a case target may belong to an
                        // already-recovered SIBLING table whose case body was
                        // never decoded into this partial's `visited` (it is
                        // decoded into the parent flow only after the recovery
                        // pass returns).  Upstream never reaches this because it
                        // builds one shared partial and runs collectEdges once
                        // while sibling tables are still empty; kuna rebuilds a
                        // fresh partial per table, re-cloning recovered siblings.
                        // When the gate is on, skip an unresolvable case-target
                        // edge instead of throwing -- the same "assume no branches
                        // out" shape the `findJumpTable==0` partial path uses.
                        let tolerate_missing = self.data.get_arch().unrolled_guard
                            && (self.data.flags()
                                & crate::funcdata::funcdata_flags::jumptablerecovery_on)
                                != 0;
                        // Edge per recovered case target, deduped by the C++
                        // `setMark`/`clearMark` discipline over the target ops.
                        let edge_start = self.block_edge1.len();
                        let mut skipped = 0u32;
                        for i in 0..num {
                            let addr =
                                self.data.get_jump_table(jt_idx as int4).get_address_by_index(i);
                            let targ = if tolerate_missing {
                                match self.target(&addr) {
                                    Ok(t) => t,
                                    Err(_) => {
                                        // (kuna) Sibling table body not decoded in
                                        // this partial -- skip the edge.
                                        skipped += 1;
                                        continue;
                                    }
                                }
                            } else {
                                self.target(&addr)?
                            };
                            if self.data.obank().get(targ).expect("collect_edges: targ").is_mark() {
                                continue; // Already a link between these blocks
                            }
                            self.data.obank_mut().get_mut(targ).unwrap().set_mark();
                            self.block_edge1.push(op);
                            self.block_edge2.push(targ);
                        }
                        // Clean up our marks (C++ walks back over the edges just
                        // pushed for this op).
                        for k in edge_start..self.block_edge2.len() {
                            let targ = self.block_edge2[k];
                            self.data.obank_mut().get_mut(targ).unwrap().clear_mark();
                        }
                        if skipped != 0 {
                            // (kuna, `option unrolledguard`) Log the recovery
                            // (standing requirement: "log when it recovers the
                            // table").  Only reached with the gate on, so it never
                            // pollutes the default datatest run.
                            let oaddr = self
                                .data
                                .obank()
                                .get(op)
                                .map(|o| o.get_addr().get_offset())
                                .unwrap_or(0);
                            eprintln!(
                                "[kuna unrolledguard] interleaved jump table at 0x{:x}: \
                                 skipped {} undecoded sibling-table case-target edge(s) in \
                                 the partial-flow rebuild (table recovers instead of \
                                 truncating to a computed call)",
                                oaddr, skipped,
                            );
                        }
                    }
                }
                OpCode::CPUI_RETURN => {}
                OpCode::CPUI_CBRANCH => {
                    // fallthru edge then branch-target edge.
                    if let Some(targ) = self.fallthru_op(op) {
                        self.block_edge1.push(op);
                        self.block_edge2.push(targ);
                    } else {
                        // The C++ pushes whatever fallthruOp returns (it asserts
                        // non-null for a CBRANCH that can fall thru); a missing
                        // fallthru is a malformed graph — surface it.
                        return Err(KunaError::lowlevel(
                            "collectEdges: CBRANCH has no fall-thru op",
                        ));
                    }
                    let targ = self.branch_target(op)?;
                    self.block_edge1.push(op);
                    self.block_edge2.push(targ);
                }
                _ => {
                    if nextstart {
                        // Put in fallthru edge if new basic block.
                        if let Some(targ) = self.fallthru_op(op) {
                            self.block_edge1.push(op);
                            self.block_edge2.push(targ);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Split raw p-code ops up into basic blocks (C++ `splitBasic`, `flow.cc:985`).
    ///
    /// PcodeOps are moved out of the dead list into their assigned
    /// `PcodeBlockBasic` (created at each `startbasic`-marked op), and the
    /// instruction address ranges are recorded.
    fn split_basic(&mut self) -> KunaResult<()> {
        let order: Vec<OpId> = self.data.obank().iter_dead().collect();
        let mut it = order.into_iter();
        let first = match it.next() {
            Some(o) => o,
            None => return Ok(()),
        };
        if !self.data.obank().get(first).expect("split_basic: stale first").is_block_start() {
            return Err(KunaError::lowlevel("First op not marked as entry point"));
        }
        let root = self.bblocks_root();
        let mut cur = self.data.bblocks_mut().new_block_basic(root);
        self.data.op_insert(first, cur, None); // insert at end of cur
        self.data.bblocks_mut().set_start_block(root, cur);
        let mut start = self.data.obank().get(first).expect("split_basic").get_addr().clone();
        let mut stop = start.clone();
        for op in it {
            if self.data.obank().get(op).expect("split_basic: stale op").is_block_start() {
                self.data.set_basic_block_range(cur, &start, &stop);
                cur = self.data.bblocks_mut().new_block_basic(root); // next block
                start = self.data.obank().get(op).expect("split_basic").get_seq_num().get_addr().clone();
                stop = start.clone();
            } else {
                let next_addr =
                    self.data.obank().get(op).expect("split_basic").get_addr().clone();
                if stop < next_addr {
                    stop = next_addr;
                }
            }
            self.data.op_insert(op, cur, None);
        }
        self.data.set_basic_block_range(cur, &start, &stop);
        Ok(())
    }

    /// Generate edges between basic blocks (C++ `connectBasic`, `flow.cc:1023`).
    fn connect_basic(&mut self) {
        let n = self.block_edge1.len();
        for i in 0..n {
            let op = self.block_edge1[i];
            let targ_op = self.block_edge2[i];
            let bs = self.data.obank().get(op).expect("connect_basic: stale op").get_parent().expect("connect_basic: op has no parent");
            let targ_bs = self.data.obank().get(targ_op).expect("connect_basic: stale targ").get_parent().expect("connect_basic: targ has no parent");
            self.data.bblocks_mut().add_edge(bs, targ_bs);
        }
    }

    /// The root graph node of `bblocks`.
    fn bblocks_root(&self) -> BlockId {
        self.data.bblocks_ref().root.expect("FlowInfo: bblocks root not constructed")
    }

    // -----------------------------------------------------------------------
    // top-level driving (generateOps / generateBlocks)
    // -----------------------------------------------------------------------

    /// Generate raw control-flow from the function's base address (C++
    /// `generateOps`, `flow.cc:789`).
    ///
    /// The fall-thru-recovery loop runs fully; the jump-table recovery loop
    /// (`recoverJumpTables` + `newAddress` re-fill) is driven via
    /// [`generate_ops_with_jumptables`](Self::generate_ops_with_jumptables) when a
    /// jump-table pipeline runner is available (the `build_and_follow_flow`
    /// caller, which owns `&mut Architecture` for the "jumptable" action set).
    /// `injectPcode`/`checkContainedCall`/`checkMultistageJumptables` remain
    /// `// STUB(W4)`.
    pub fn generate_ops(&mut self) -> KunaResult<()> {
        self.clear_properties();
        self.addrlist.push(self.data.get_address().clone());
        while !self.addrlist.is_empty() {
            // Recovering as much as possible except jumptables.
            self.fallthru()?;
        }
        if self.has_inject() {
            self.inject_pcode()?;
        }
        // The jump-table recovery loop is driven from
        // `generate_ops_with_jumptables` (needs the action-pipeline runner).  Any
        // BRANCHIND left in `tablelist` is handled there; without a runner the
        // BRANCHIND has no out-branches (faithful partial flow), matching the C++
        // `findJumpTable==0` path in `collectEdges`.
        Ok(())
    }

    /// Drive the jump-table recovery loop after the fall-thru phase (C++
    /// `generateOps`'s `do { while(!tablelist.empty()) recoverJumpTables ... }`
    /// loop, `flow.cc:799-823`).
    ///
    /// `run_pipeline` runs the "jumptable" action set on a partial Funcdata (the
    /// caller binds it to the real [`Architecture`]'s action root).  For each
    /// recovered table, `newAddress` re-fills as much flow as possible.
    ///
    /// STUB(W4): `checkContainedCall` (the PIC outer loop) needs FuncCallSpecs;
    /// `checkMultistageJumptables` re-queues a table a multistage hint marks.
    ///
    /// The outer `do/while` drains `injectlist` on every round (`flow.cc:819`), so a
    /// registered `<callotherfixup>` is applied to table-discovered flow exactly as it
    /// is to fall-thru flow; a round that injects may itself queue new indirect
    /// branches, hence the loop.
    pub fn generate_ops_with_jumptables(
        &mut self,
        run_pipeline: &mut JtPipelineFn<'_>,
    ) -> KunaResult<()> {
        self.generate_ops()?;
        let reentry = self.data.get_arch().const_select_jump.admits_reentry();
        let mut provisional = std::collections::BTreeSet::new();
        let mut followed = std::collections::HashSet::new();
        let mut stages = 0usize;
        let mut pending_retry = std::collections::BTreeSet::new();
        let mut unresolved = BTreeSet::new();
        let mut load_bypasses = BTreeMap::new();
        let mut open_indexed = BTreeSet::new();
        let mut guarded_indexed = BTreeSet::new();
        let mut word_guarded = None;
        let mut bypass_budget = KUNA_BYPASS_REPLAY_BUDGET;
        loop {
            loop {
                if self.tablelist.is_empty() {
                    self.requeue_pushed_jumps();
                }
                if self.tablelist.is_empty() {
                    break;
                }
                let new_tables = self.recover_jump_tables(run_pipeline, &mut unresolved)?;
                self.tablelist.clear();
                if self.pushed_budget > 0 {
                    self.pushed_jumps = None;
                }
                let mark = self.data.obank().get_uniq_id();
                let mut new_edges = Vec::new();
                for jt_idx in new_tables {
                    let indop = match self.data.get_jump_table(jt_idx as int4).get_indirect_op() {
                        Some(op) => op,
                        None => continue,
                    };
                    if let Some(stub) = self.data.get_jump_table(jt_idx as int4).kuna_return_default().cloned() {
                        if !self.kuna_return_stub(&stub)? {
                            self.data.get_jump_table_mut(jt_idx as int4).kuna_drop_return_default();
                            unresolved.insert(indop);
                            let address = self.data.obank().get(indop).expect("dispatch op").get_addr().clone();
                            self.data.warning("Indirect jump caller return overlaps decoded code", &address);
                        }
                    }
                    let num = self.data.get_jump_table(jt_idx as int4).num_entries();
                    let table = self.data.get_jump_table(jt_idx as int4);
                    if self.data.get_arch().ppc64_switch {
                        if let Some(blocks) = table.kuna_ppc64_guard_blocks() {
                            word_guarded = Some((indop, blocks));
                        }
                    }
                    let loaded = (num > 0 && table.kuna_reads_table_entries() && !table.is_override())
                        .then(|| self.table_load_suffix(indop)).flatten();
                    for i in 0..num {
                        let addr = self.data.get_jump_table(jt_idx as int4).get_address_by_index(i);
                        let first = followed.insert((
                            indop,
                            addr.get_space().map(|s| s.get_index()),
                            addr.get_offset(),
                        ));
                        if first || !self.data.get_jump_table(jt_idx as int4).kuna_is_reentered() {
                            if first && self.seen_instruction(&addr)
                                && self.data.get_jump_table(jt_idx as int4).kuna_return_default() != Some(&addr) {
                                if let Ok(to) = self.target(&addr) { new_edges.push((indop, to)); }
                            }
                            self.new_address(indop, &addr)?;
                        }
                    }
                    while !self.addrlist.is_empty() {
                        self.fallthru()?;
                    }
                    let table = self.data.get_jump_table(jt_idx as int4);
                    if num > 0 && (num == 1 || loaded.is_some() || table.kuna_target_encoding().is_some())
                        && !table.is_override()
                        && table.address_table().iter().all(|addr| !self.outofbounds.contains(addr))
                    {
                        if num == 1 || (loaded.is_none() && !table.kuna_reads_table_entries()) {
                            provisional.insert(indop);
                        }
                        for (entry, through_load) in loaded.into_iter().flatten() {
                            load_bypasses.insert(entry, (indop, through_load));
                        }
                    }
                }
                if !provisional.is_empty() || !load_bypasses.is_empty() || word_guarded.is_some() {
                    new_edges.extend(crate::kuna_indirectreturn::reentry_edges(
                        &self.data, mark, |to| self.target(to).ok(), |op| self.fallthru_op(op)));
                }
                // The PPC64 argument assumption applies only to the two
                // entry blocks. A newly decoded edge into either can bring
                // a different register value, even via the compare itself.
                if let Some((jump, blocks)) = &word_guarded {
                    if new_edges.iter().any(|&(_, to)| {
                        self.data.obank().get(to).is_some_and(|op| blocks.in_range(op.get_addr(), 1))
                    }) {
                        open_indexed.insert(*jump);
                    }
                }
                let dispatches: std::collections::BTreeSet<OpId> = provisional.iter().copied()
                    .filter(|&op| self.data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_BRANCHIND)
                        && self.data.find_jump_table_index(op).is_some())
                    .collect();
                let mut relevant = if new_edges.is_empty() || dispatches.is_empty() {
                    Default::default()
                } else {
                    crate::kuna_indirectreturn::reaching_edges(&self.data, &dispatches, &new_edges,
                        |to| self.target(to).ok(), |op| self.fallthru_op(op))
                };
                for (op, edges) in relevant.iter_mut() {
                    edges.retain(|edge| load_bypasses.get(&edge.1).is_none_or(|&(owner, _)| owner != *op));
                }
                let mut through_load: BTreeMap<OpId, Vec<(OpId, OpId)>> = BTreeMap::new();
                for &edge in &new_edges {
                    if let Some(&(op, loads_target)) = load_bypasses.get(&edge.1) {
                        if loads_target {
                            through_load.entry(op).or_default().push(edge);
                        } else {
                            relevant.entry(op).or_default().push(edge);
                        }
                    }
                }
                // Following one switch can reveal a guarded predecessor of a
                // sibling. A path through the load re-enters this table only
                // when its source is reachable from one of this table's cases.
                let mut budget = crate::kuna_indirectreturn::REACH_BUDGET;
                for (op, mut edges) in through_load {
                    let sources = edges.iter().map(|edge| edge.0).collect();
                    if let Some(reached) = crate::kuna_indirectreturn::reached(
                        &self.data, op, &sources, &mut budget, &|to| self.target(to).ok(),
                        &|id| self.fallthru_op(id))
                    {
                        edges.retain(|edge| reached.contains(&edge.0));
                    }
                    relevant.entry(op).or_default().extend(edges);
                }
                for (op, edges) in relevant {
                    let Some(idx) = self.data.find_jump_table_index(op) else { continue };
                    let address = self.data.obank().get(op).unwrap().get_addr().clone();
                    let mut exact = true;
                    let mut added = false;
                    for (from, to) in edges {
                        let indexed = load_bypasses.get(&to).is_some_and(|&(owner, _)| owner == op);
                        if !indexed && self.data.obank().get(to).unwrap().get_addr() != &address {
                            exact = false;
                            continue;
                        }
                        if indexed && from == op {
                            continue;
                        }
                        let value = crate::kuna_returnbranch::target_on_edge(
                            &self.data, from, op, indexed.then_some(to), |index| self.env.is_isa_mode_switch(index));
                        if indexed {
                            let through = load_bypasses[&to].1;
                            match self.classify_bypass(from, to, op, idx, &mut bypass_budget) {
                                crate::kuna_returnbranch::Bypass::Rows => continue,
                                crate::kuna_returnbranch::Bypass::Unknown if through => continue,
                                _ => {}
                            }
                            if through && self.data.obank().get(from)
                                .is_some_and(|branch| branch.code() == OpCode::CPUI_CBRANCH)
                            {
                                guarded_indexed.insert(op);
                            } else {
                                open_indexed.insert(op);
                            }
                        }
                        if !reentry && !indexed {
                            let known = self.data.get_jump_table(idx as int4).address_table();
                            let align = self.data.get_arch().funcptr_align;
                            exact &= value.is_some_and(|v| known.iter().any(|a| {
                                let size = a.get_space().unwrap().get_word_size();
                                crate::kuna_constselectjump::target_offset(v, size, align) == a.get_offset()
                            }));
                            continue;
                        }
                        let result = value.and_then(|value| {
                            let space = address.get_space()?;
                            let word_size = space.get_word_size();
                            let align = self.data.get_arch().funcptr_align;
                            let byte = crate::kuna_constselectjump::target_offset(value, word_size, align);
                            let target = Address::new(space.clone(), byte);
                            if self.outofbounds.contains(&target)
                                || !self.data.get_arch().is_mapped_target(&target)
                            { return None; }
                            let limit = self.data.get_arch().max_jumptable_size as usize;
                            self.data.get_jump_table_mut(idx as int4)
                                .kuna_extend_flow_target(value, target, align, limit)
                        });
                        match result { Some(new) => added |= new, None => exact = false }
                    }
                    if !exact && !open_indexed.contains(&op) && !guarded_indexed.contains(&op) { pending_retry.insert(op); }
                    if added { self.tablelist.push(op); }
                }
                if self.tablelist.is_empty() {
                    for op in std::mem::take(&mut pending_retry) {
                        let Some(idx) = self.data.find_jump_table_index(op) else { continue };
                        if reentry && stages < KUNA_MAX_REENTRY_STAGES {
                            stages += 1;
                            self.data.get_jump_table_mut(idx as int4).kuna_retry_flow();
                            self.tablelist.push(op);
                        } else if unresolved.insert(op) && reentry {
                            let site = self.data.obank().get(op).unwrap().get_addr().clone();
                            self.data.warning("Indirect jump recovery limit reached", &site);
                        }
                    }
                }
            }
            // STUB(W4): checkContainedCall (PIC constructions) is not ported.
            self.check_multistage_jumptables()?;
            if self.has_inject() {
                self.inject_pcode()?;
            }
            if self.tablelist.is_empty() {
                break;
            }
        }
        guarded_indexed.retain(|op| !open_indexed.contains(op) && !unresolved.contains(op));
        if !guarded_indexed.is_empty() {
            let partial = self.data.jumptable_partial(&self.visited, run_pipeline);
            for op in guarded_indexed {
                let proved = partial.as_ref().is_some_and(|fd| {
                    let seq = self.data.obank().get(op).unwrap().get_seq_num();
                    let Some(jump) = fd.obank().find_op(seq) else { return false };
                    let Some(idx) = self.data.find_jump_table_index(op) else { return false };
                    self.data.get_jump_table(idx as int4).kuna_covers_guarded_dispatch(fd, jump)
                });
                if !proved { open_indexed.insert(op); }
            }
        }
        unresolved.extend(open_indexed);
        for op in unresolved {
            if let Some(idx) = self.data.find_jump_table_index(op) {
                self.open_dispatch(op, idx)?;
            }
        }
        self.settle_pushed_jumps()
    }

    /// Queue each jump-table that a multistage hint asks to recover again,
    /// now that flow has filled in more of the function (C++
    /// `FlowInfo::checkMultistageJumptables`, `flow.cc:1393`).
    fn check_multistage_jumptables(&mut self) -> KunaResult<()> {
        for i in 0..self.data.num_jump_tables() {
            let mut jt = std::mem::replace(
                self.data.get_jump_table_mut(i),
                crate::jumptable::JumpTable::new(Address::default()),
            );
            let res = jt.check_for_multistage(&self.data);
            let indop = jt.get_indirect_op();
            *self.data.get_jump_table_mut(i) = jt;
            if res? {
                if let Some(op) = indop {
                    self.tablelist.push(op);
                }
            }
        }
        Ok(())
    }

    /// Generate basic blocks from the raw control-flow (C++ `generateBlocks`,
    /// `flow.cc:826`).
    ///
    /// STUB(W4): `removeUnreachableBlocks` is the W4 structuring sweep; the new
    /// entry-block insertion when the start block has incoming edges, and the
    /// fillin/collect/split/connect pipeline, are faithful.
    pub fn generate_blocks(&mut self) -> KunaResult<()> {
        self.fillin_branch_stubs()?;
        self.collect_edges()?;
        self.split_basic()?; // Split ops up into basic blocks
        self.connect_basic(); // Generate edges between basic blocks
        if self.data.bblocks_get_size() != 0 {
            let startblock = self.data.bblocks_get_block(0);
            if self.data.bblocks_ref().block(startblock).size_in() != 0 {
                let root = self.bblocks_root();
                let newfront = self.data.bblocks_mut().new_block_basic(root);
                self.data.bblocks_mut().add_edge(newfront, startblock);
                self.data.bblocks_mut().set_start_block(root, newfront);
                let entry = self.data.get_address().clone();
                self.data.set_basic_block_range(newfront, &entry, &entry);
            }
        }
        if self.has_possible_unreachable() {
            // data.removeUnreachableBlocks(false, true);  -- STUB(W4): structuring.
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // W4 subsystem skeletons (FuncCallSpecs / JumpTable / injection)
    //
    // Each is a faithful skeleton: it carries the W3-portable bookkeeping and
    // returns a precise stub error / no-op at the W4 boundary.  Recorded as
    // losses.  The exact C++ bodies live in flow.cc and are reproduced in the
    // method docs so the W4 wave can fill them in against this surface.
    // -----------------------------------------------------------------------

    /// Set up the FuncCallSpecs for a new CALL site (C++ `setupCallSpecs`,
    /// `flow.cc:698`).  Returns `true` if the sub-function never returns.
    ///
    /// Builds a [`FuncCallSpecs`](crate::fspec::FuncCallSpecs) bound to the CALL op
    /// and its resolved entry address, pushes it onto the function's `qlst`,
    /// replaces the call op's in0 with an \e fspec annotation Varnode (so the
    /// printer recovers the callee name and the body machinery treats the rest of
    /// the inputs as parameters), and resolves the callee symbol via
    /// [`queryCall`](Self::query_call).
    ///
    /// STUB(W4): `Override::applyPrototype` and the no-return /
    /// `checkForFlowModification` flow-modification family are W4; the proto query
    /// returns only the callee name (the full proto copy lands at
    /// `ActionDefaultParams` time, exactly as the C++ `queryCall` postpone notes).
    fn setup_call_specs(&mut self, op: OpId) -> KunaResult<bool> {
        // C++ FuncCallSpecs(op) reads the entry address off op->getIn(0) for a
        // direct CALL (fspec.cc:4938-4945).
        let mut entry = self
            .data
            .obank()
            .get(op)
            .and_then(|o| o.get_in(0))
            .and_then(|vn| self.data.vbank().get(vn))
            .map(|v| v.get_addr().clone())
            .unwrap_or_default();
        // op->getIn(0) was already converted to an fspec pointer.  This happens
        // when we are cloning an op for inlining (inlineClone -> xrefInlinedBranch
        // -> setupCallSpecs): the cloned CALL still carries the *callee's* fspec
        // annotation in slot 0, not a raw code-ref.  C++ recovers the original
        // entry via `getFspecFromConst(entryaddress)->entryaddress`; here the fspec
        // offset is a process-unique handle into the side table, so unwrap it the
        // same way (fspec.cc:4940-4945).
        if entry
            .get_space()
            .map(|sp| sp.get_type() == kuna_base::space::spacetype::IPTR_FSPEC)
            .unwrap_or(false)
        {
            if let Some(info) = kuna_base::space::fspec_lookup(entry.get_offset()) {
                entry = info.entry;
            }
        }
        let numeric = self.data.obank().get(op).and_then(|o| o.get_in(0))
            .and_then(|vn| self.data.vbank().get(vn)).is_some_and(|v| v.is_synthetic_literal());
        if numeric {
            let target = self.data.new_constant(entry.get_addr_size() as i32, entry.get_offset());
            self.data.op_set_input(op, target, 0)?;
            self.data.op_set_opcode_code(op, OpCode::CPUI_CALLIND);
            return self.setup_callind_specs(op);
        }
        self.build_call_specs(op, entry.clone(), false)?;
        self.qlst_count += 1;
        // While weaving a call-fixup body, a nested direct CALL to the SAME
        // fixup entry must NOT re-inject (cycle break; C++ cancelInjectId).
        if self.injecting_entry.as_ref() == Some(&entry) {
            if let Some(idx) = self.data.get_call_specs_index(op) {
                self.data.get_call_specs_mut(idx).proto_mut().cancel_inject_id();
            }
        }
        self.check_for_flow_modification(op, &entry)
    }

    /// Examine and apply the call site's prototype/control-flow modifications
    /// (C++ `FlowInfo::checkForFlowModification`, `flow.cc:654`).
    ///
    /// If the call spec is marked \e inline, the CALL op is queued on `injectlist`
    /// (so `injectPcode` clones the callee body at the site).  If it is \e
    /// noreturn, an artificial halt (`PcodeOp::noreturn`) is planted in the dead
    /// list immediately after the call op — the per-instruction processor backs up
    /// one op and picks up the halt instead of following flow off the end — and (if
    /// not inline) a `"Subroutine does not return"` warning is buffered.  Returns
    /// `true` when the call never returns (the caller backs up one op).
    ///
    /// `op` is the CALL/CALLIND op and `entry` its resolved direct entry address
    /// (invalid for an indirect call); the inline/noreturn flow effects were
    /// already copied onto the fspec by [`build_call_specs`].
    fn check_for_flow_modification(&mut self, op: OpId, entry: &Address) -> KunaResult<bool> {
        if let Some(site) = self.data.obank().get(op).map(|o| o.get_addr()) {
            if self.env.terminal_call_site(site)
                && self.data.get_override().get_flow_override(site) == crate::overrides::flow_type::NONE
            {
                if let Some(idx) = self.data.get_call_specs_index(op) {
                    self.data.get_call_specs_mut(idx).proto_mut().set_no_return(true);
                }
            }
        }
        // The flow effects live on the just-built fspec; recover its flags.
        let (is_inline, is_no_return) = match self.data.get_call_specs_index(op) {
            Some(idx) => {
                let fc = self.data.get_call_specs(idx);
                (fc.proto().is_inline(), fc.proto().is_no_return())
            }
            None => (false, false),
        };
        if is_inline {
            self.injectlist.push(op);
        }
        // The noreturn flag is also reported straight from the symbol table for
        // envs that carry it only there (the W4-era `query_call_no_return` hook).
        let no_return = is_no_return
            || (!entry.is_invalid()
                && (self.env.query_call_no_return(entry) || self.call_site_no_return(op, entry)));
        if no_return {
            let addr = self
                .data
                .obank()
                .get(op)
                .expect("checkForFlowModification: stale call op")
                .get_addr()
                .clone();
            let haltop = self.artificial_halt(&addr, pcodeop_flags::noreturn)?;
            self.data.op_dead_insert_after(haltop, op);
            if !is_inline {
                let text = if self.data.ppc32_pic_calls.contains_key(&addr.get_offset()) {
                    crate::kuna_ppc32piccalls::WARNING
                } else { "Subroutine does not return" };
                self.data.warning(text, &addr);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// [`FlowEnvironment::query_call_no_return_at`] for the decoded instruction
    /// holding the call `op`.
    fn call_site_no_return(&self, op: OpId, entry: &Address) -> bool {
        let Some(call) = self.data.obank().get(op).map(|o| o.get_addr().clone()) else {
            return false;
        };
        let Some(stat) = self.visited.get(&call) else {
            return false;
        };
        let fallthrough = &call + i64::from(stat.size);
        self.env.query_call_no_return_at(entry, &call, &fallthrough)
    }

    /// Set up the FuncCallSpecs for a new CALLIND site (C++ `setupCallindSpecs`,
    /// `flow.cc:722`).  Returns `true` if the sub-function never returns.
    ///
    /// An indirect call leaves the entry address invalid (no direct callee); the
    /// fspec annotation is NOT installed (the C++ only swaps in the fspec input
    /// when an override turns the indirect call into a direct one).  The call op's
    /// in0 stays the indirect target Varnode, which the printer renders as the
    /// `(*funcptr)(...)` callee.
    fn setup_callind_specs(&mut self, op: OpId) -> KunaResult<bool> {
        // C++ `data.getOverride().applyIndirect(data,*res)` (flow.cc:729): an
        // indirect-call destination override (planted by `FuncCallSpecs::deindirect`
        // on the previous decompilation pass) redirects this CALLIND to a known
        // direct target.  Look it up by the op's address.
        let op_addr = self
            .data
            .obank()
            .get(op)
            .map(|o| o.get_addr().clone())
            .unwrap_or_default();
        let mut direct = self.data.get_override().find_indirect_override(&op_addr).cloned();
        if direct.is_none() {
            direct = self.env.msvc_import_slot(&self.data, op);
        }
        if direct.is_none() {
            direct = self.env.noreturn_import_slot(&self.data, op);
        }

        // C++ flow.cc:730-731: `if (fc != 0 && fc->getEntryAddress() ==
        // res->getEntryAddress()) res->setAddress(Address());` — while weaving a
        // call-fixup body, cancel an indirect override that would redirect this
        // CALLIND back to the SAME fixup entry (cycle break).
        if direct.is_some() && direct.as_ref() == self.injecting_entry.as_ref() {
            direct = None;
        }

        if let Some(entry) = direct {
            // res->getEntryAddress() is now valid -> change the indirect pcode call
            // into a normal pcode call and run the full direct call-spec build
            // (queryCall name + callee-proto copy + fspec annotation + CPUI_CALL),
            // exactly as flow.cc:735-739 does after `applyIndirect`/`applyPrototype`.
            self.data.op_set_opcode_code(op, OpCode::CPUI_CALL);
            self.build_call_specs(op, entry.clone(), false)?;
            // (kuna `passthrough`) Its target is read at run time.
            if let Some(idx) = self.data.get_call_specs_index(op) {
                self.data.get_call_specs_mut(idx).set_through_slot();
            }
            self.qlst_count += 1;
            return self.check_for_flow_modification(op, &entry);
        }

        self.build_call_specs(op, Address::default(), true)?;
        self.qlst_count += 1;
        // (kuna `fastfailnoreturn`) A Windows `int 0x29` lifts to `intloc =
        // swi(0x29); call [intloc]` — a call with no matching push, which the
        // cspec's `extrapop` then hands 8 bytes back for.  `__fastfail` never
        // returns, so mark the spec and plant the halt here; downstream that is
        // indistinguishable from a named no-return callee.  The warning the
        // no-return path buffers is deliberately not emitted: the divergence is
        // definitional, not a surprise, and a function can hold a dozen sites.
        if self.env.is_fastfail_callind(&self.data, op) {
            if let Some(idx) = self.data.get_call_specs_index(op) {
                self.data.get_call_specs_mut(idx).proto_mut().set_no_return(true);
            }
            let addr = self
                .data
                .obank()
                .get(op)
                .expect("fastfailnoreturn: stale call op")
                .get_addr()
                .clone();
            let haltop = self.artificial_halt(&addr, pcodeop_flags::noreturn)?;
            self.data.op_dead_insert_after(haltop, op);
            return Ok(true);
        }
        // (kuna #1288) An interrupt that ends an MS-DOS program is a no-return
        // call. The warning is kept: which service an `INT 21h` asks for is in
        // AH, which the C does not show.
        if self.env.is_dos_exit_callind(&self.data, op) {
            if let Some(idx) = self.data.get_call_specs_index(op) {
                self.data.get_call_specs_mut(idx).proto_mut().set_no_return(true);
            }
            return self.check_for_flow_modification(op, &Address::default());
        }
        // (kuna `int3pad`) The same lowering over vector 3 is a decoded `int3`:
        // control ran into a breakpoint byte, which the printer otherwise renders
        // as an ordinary call through a pointer.  Name it, and under `int3pad
        // halt` end the flow there as well.
        if let Some(site) = self.env.int3_pad_site(&self.data, op) {
            let addr = self
                .data
                .obank()
                .get(op)
                .expect("int3pad: stale call op")
                .get_addr()
                .clone();
            self.data.warning(&crate::kuna_int3pad::warning_text(site.run), &addr);
            if site.halt {
                if let Some(idx) = self.data.get_call_specs_index(op) {
                    self.data.get_call_specs_mut(idx).proto_mut().set_no_return(true);
                }
                let haltop = self.artificial_halt(&addr, pcodeop_flags::noreturn)?;
                self.data.op_dead_insert_after(haltop, op);
                return Ok(true);
            }
        }
        // C++ `return checkForFlowModification(*res)` (flow.cc:740).  An indirect
        // call has an invalid entry, so the inline/noreturn flow effects are only
        // present if an override turned it direct (handled above).
        self.check_for_flow_modification(op, &Address::default())
    }

    /// Shared body of [`setup_call_specs`]/[`setup_callind_specs`]: create the
    /// `FuncCallSpecs`, push it onto `qlst`, and (for a direct CALL) install the
    /// \e fspec annotation in0 + register the printed name.
    fn build_call_specs(&mut self, op: OpId, entry: Address, indirect: bool) -> KunaResult<()> {
        use crate::fspec::FuncCallSpecs;
        if crate::kuna_ppc32piccalls::bind(&mut self.data, op, &entry, indirect)? {
            return Ok(());
        }
        let callee = (!indirect && !entry.is_invalid())
            .then(|| self.env.query_call_definition(&entry))
            .flatten()
            .unwrap_or_else(|| entry.clone());
        let mut fc = FuncCallSpecs::new(op, callee.clone());
        if callee != entry {
            fc.set_plt_stub(entry.clone());
        }
        if !indirect && !callee.is_invalid() {
            fc.set_callee_reg_model(self.env.query_call_register_model(&callee));
            fc.set_callee_arg_registers(self.env.query_call_arg_registers(&callee));
            // (kuna) A return reached after a pushed continuation states no pop.
            let continues = self.env.query_call_continues(&callee);
            fc.set_callee_purge(self.env.query_call_extra_pop(&callee));
            fc.set_callee_return_immediate(self.env.query_call_return_immediate_pop(&callee).filter(|_| !continues));
            fc.set_declared_return_immediate(
                self.env.query_declared_return_immediate_pop(&callee).filter(|_| !continues),
            );
            let call_at = self.data.obank().get(op).map(|o| o.get_addr().clone());
            if let Some(call_at) = call_at {
                if crate::p4_calls::kuna_calleepurge::PopEvidence::of_call(&fc).extra_pop().is_some_and(|p| p > 4) {
                    fc.set_caller_cleanup(self.env.query_call_cleanup(&callee, &call_at));
                }
                fc.set_argument_pops(self.env.query_call_argument_pops(&callee, &call_at));
                let args = self.env.query_call_stack_arg_bytes(&callee, &call_at);
                fc.set_callee_stack_arg_bytes(args);
                if args.is_none() {
                    fc.set_callee_stack_window(self.env.query_call_stack_window(&callee, &call_at));
                    fc.set_callee_return_pop(self.env.query_call_return_pop(&callee));
                }
            }
            fc.set_callee_moves_stack(self.env.query_call_moves_stack(&callee));
            fc.set_callee_continues(continues);
        }
        if indirect {
            if let Some(call_at) = self.data.obank().get(op).map(|o| o.get_addr().clone()) {
                fc.set_callind_cleanup(self.env.query_callind_cleanup(&call_at));
            }
        }
        // C++ `data.getOverride().applyPrototype(data, *res)` (flow.cc:706 direct /
        // flow.cc:732 indirect, BEFORE `queryCall`): an `override prototype <addr>
        // <decl>` keyed by the call op's address copies its parsed prototype onto
        // this call spec (`fspecs.copy(*proto)`).  Applies to BOTH direct and
        // indirect calls.  Runs BEFORE the inject-id query so the queryCall-equiv
        // `copyFlowEffects` (inline/inject id, below) is NOT clobbered by the copy —
        // matching the C++ `applyPrototype` → `queryCall` order, which is what lets
        // an injected CALLIND carry BOTH the override args and the fixup injection.
        {
            let op_addr =
                self.data.obank().get(op).map(|o| o.get_addr().clone()).unwrap_or_default();
            let ov = self.data.get_override().find_proto_override(&op_addr);
            if let Some(proto) = ov.and_then(|ov| ov.prototype()) {
                fc.proto_mut().copy(proto);
            } else if let Some(pieces) = ov.and_then(|ov| ov.pieces()).cloned() {
                if let Some(proto) = self.env.build_override_proto(&pieces)? {
                    fc.proto_mut().copy(&proto);
                    if self.data.get_override().is_format_call(&op_addr) {
                        fc.set_format_arity(Some(pieces.intypes.len() as int4));
                    }
                }
            }
        }
        let fast = crate::kuna_fastcall::is_fast_call(&self.data, op);
        if fast {
            fc.set_fast_call();
        }
        // queryCall: resolve the direct callee symbol's name (W4 proto copy
        // postponed to ActionDefaultParams).
        if !indirect && !entry.is_invalid() {
            if let Some(name) =
                self.env.query_call(&entry).or_else(|| self.env.query_call_label(&entry))
            {
                let _ = fc.set_funcdata(callee.clone(), &name);
            }
            // C++ queryCall: fspecs.copyFlowEffects(otherfunc->getFuncProto()) —
            // copies the IS_INLINE / NO_RETURN flow effects from the callee proto.
            // Carry the inline flag and inject id so `checkForFlowModification`
            // (`fspecs.isInline()`) pushes the op to `injectlist` and `injectPcode`
            // can route to inject- vs inline-subfunction.  `option inline <name>`
            // (no inject id) sets is_inline only; `IfcFixupApply` sets the inject
            // id (which also implies inline, fspec.cc `setInjectId`).
            let mut inject_id = self.env.query_call_inject_id(&entry);
            if inject_id >= 0
                && self.env.query_call_stack_probe_size(&entry).is_some_and(|size| {
                    !crate::kuna_stackprobecall::size_is_constant(&self.data, op, &size)
                })
            {
                inject_id = -1;
            }
            let mut is_inline_call = false;
            if inject_id >= 0 {
                fc.proto_mut().set_inject_id(inject_id);
                is_inline_call = true;
            } else if self.env.query_call_inline(&entry) || (fast && self.inlines_fast_callee(&entry)) {
                fc.proto_mut().set_inline(true);
                is_inline_call = true;
            }
            // C++ `ActionDefaultParams::apply` (coreaction.cc:2379-2391) performs
            // the full callee-proto copy (only when `fc` has no model).
            // RELOCATION STUB(W4 callee-Funcdata copy): the C++ does this copy at
            // ActionDefaultParams time; flow.cc:683-686 deliberately POSTPONES the
            // full copy from queryCall to ActionDefaultParams "so last-second
            // prototype changes can come in".  kuna performs the copy HERE instead
            // — `coreaction_protos.rs` (which hosts `ActionDefaultParams::apply`)
            // is a reserved file, and a new schedule node would break the B0
            // byte-identical `list action` listing.  On the kuna analysis path the
            // declared callee signature is locked by `parse line extern` BEFORE
            // flow runs, so no last-second change occurs and the observable result
            // (the call spec carrying the callee's recovered FuncProto) is
            // identical to the postponed C++ copy.  When `query_callee_proto`
            // returns None (an unknown callee — the common datatest case),
            // ActionDefaultParams still applies its default-model internal proto
            // (the pristine `set_internal(evalfp, void)` arm, unchanged): we only
            // pre-seat the model when a declared callee proto exists, which is the
            // `fc->copy(otherfunc->getFuncProto())` arm.
            //
            // INLINE EXCLUSION (faithful to the postpone): an \e inline call is
            // injected DURING flow (`checkForFlowModification` queues it on
            // `injectlist`; `injectPcode` clones the callee body and removes the
            // call op), so by C++ ActionDefaultParams time its FuncCallSpecs is
            // already gone — the copy arm never runs for it.  Pre-seating a model
            // here would instead corrupt the inline injection path (the inline
            // datatest renders the cloned body, not a modeled call).  So we
            // restrict the pre-seat to NON-inline calls, exactly mirroring which
            // calls the C++ ActionDefaultParams copy arm actually reaches.
            // (kuna `armfloatreturn`) A declared AEABI helper is laid out under
            // the core-register model by ActionDefaultParams instead.
            let helper = crate::kuna_armfloatreturn::declared_helper_model(self.data.get_arch(), fc.get_name()).is_some();
            if !is_inline_call && !fc.proto().has_model() && !helper {
                let callee_proto = if entry.is_invalid() {
                    None
                } else {
                    let arch = self.data.get_arch();
                    arch.query_callee_proto(&entry)
                        .or_else(|| (callee != entry).then(|| arch.query_callee_proto(&callee)).flatten())
                };
                if let Some(callee_proto) = callee_proto {
                    fc.proto_mut().copy(&callee_proto);
                    let evalfp = self
                        .data
                        .get_arch()
                        .eval_fp_called()
                        .or_else(|| self.data.get_arch().default_fp())
                        .cloned();
                    if let Some(evalfp) = evalfp {
                        if !fc.proto().is_model_locked() && !fc.proto().has_matching_model(&evalfp)
                        {
                            fc.proto_mut().set_model(Some(evalfp));
                        }
                    }
                    if fast && !fc.proto().is_model_locked() {
                        let model = self.data.get_arch().fast_call_fp.clone();
                        fc.proto_mut().set_model(model);
                    }
                    if self.env.msvc_locked_entry(&entry) {
                        let evidence = crate::p4_calls::kuna_calleepurge::PopEvidence::of_call(&fc);
                        crate::p4_calls::kuna_calleeprotostack::resolve_declared_extra_pop(
                            fc.proto_mut(),
                            evidence,
                            true,
                        );
                    }
                }
            }
        }
        if fast && !fc.proto().is_inline() {
            let site = self.data.obank().get(op).expect("fast call").get_addr().clone();
            self.data.warning("Fast call: register changes by the callee are unknown", &site);
        }
        // The index is the call spec's identity (looked up by
        // op at use sites — see Funcdata::get_call_specs_index).
        let _idx = self.data.push_call_specs(fc);

        if !indirect {
            // Replace the
            // call-target Varnode with the fspec annotation.  The handle is a
            // process-unique counter; the printed name + entry are registered in
            // the fspec-space side table (the C++ pointer-cast equivalent).
            let handle = next_fspec_handle();
            let angr = self.data.get_arch().kuna_name_style();
            // Register the call spec's printed name under the handle.
            self.data
                .get_call_specs(self.data.num_calls() - 1)
                .register_in_fspec_space(handle, angr);
            let fspecvn = self.data.new_varnode_call_specs(handle);
            self.data.op_set_input(op, fspecvn, 0)?;
        }
        Ok(())
    }

    /// In-line the sub-function at the given call site (C++ `inlineSubFunction`,
    /// `flow.cc:1244`).  Returns `true` if the in-lining is successful.
    ///
    /// `op` is the CALL op carrying the inline-marked fspec; `entry` is the
    /// callee's resolved entry address (the fspec's `getEntryAddress()`).  P-code
    /// is generated for the sub-function ([`inline_flow`](Self::inline_flow)) and
    /// then woven into \b this flow at the call site.  The `inline_recursion`
    /// cycle tracking prevents a function from being inlined into itself.
    fn inline_sub_function(&mut self, op: OpId, entry: &Address) -> KunaResult<bool> {
        // The callee Funcdata is built fresh from the entry address (queryCall
        // associated the symbol; here we build it on demand).
        let mut inlinefd = match self.env.build_inline_funcdata(entry)? {
            Some(fd) => fd,
            None => return Ok(false),
        };

        if self.inline_head.is_none() {
            self.inline_head = Some(self.data.get_address().clone());
        }
        // Insert current function
        self.inline_recursion.insert(self.data.get_address().clone());
        let fast = self.data.get_call_specs_index(op).is_some_and(|i| self.data.get_call_specs(i).is_fast_call());
        if self.inline_recursion.contains(inlinefd.get_address())
            && (!fast || self.fast_callees.contains(entry) || entry == self.data.get_address())
        {
            // This function has already been included with current inlining.
            let opaddr =
                self.data.obank().get(op).expect("inlineSubFunction: stale call op").get_addr().clone();
            self.data.warning("Could not inline here", &opaddr);
            return Ok(false);
        }

        let res = self.inline_flow(&mut inlinefd, op)?;
        if res < 0 {
            return Ok(false);
        } else if res == 0 {
            // easy model: remove inlined function from list so it can be inlined
            // again, even if it also inlines.
            self.inline_recursion.remove(inlinefd.get_address());
        } else {
            // hard model: add inlined function to recursion list (even if it
            // contains no inlined calls) to prevent parent from inlining it twice.
            self.inline_recursion.insert(inlinefd.get_address().clone());
        }

        // Changing CALL to JUMP may make some original code unreachable.
        self.set_possible_unreachable();
        Ok(true)
    }

    /// In-line the p-code from another function into \b this function (C++
    /// `Funcdata::inlineFlow`, `funcdata_op.cc:853`).
    ///
    /// Raw PcodeOps for the in-line function are generated into `inlinefd`
    /// (a nested [`FlowInfo`] over the same [`FlowEnvironment`], with
    /// `flow_forinline` set and the recursion state forwarded) and then cloned
    /// into \b this function via [`inline_ez_clone`](Self::inline_ez_clone) (a
    /// straight-line leaf, the \e easy model) or
    /// [`inline_clone`](Self::inline_clone) (the \e hard model, preserving
    /// addresses and replacing RETURN with a BRANCH). The callee's fspec
    /// handles pass to \b this function, whose cloned varnodes still name them
    /// once `inlinefd` is dropped.
    ///
    /// Returns 0 for the easy model, 1 for the hard model, -1 if inlining was not
    /// successful (`callop` is the site of the injection).
    fn inline_flow(&mut self, inlinefd: &mut Funcdata, callop: OpId) -> KunaResult<int4> {
        // inlinefd->getArch()->clearAnalysis(inlinefd): the callee Funcdata is
        // built fresh (no prior analysis to clear).
        inlinefd.obank_mut().set_uniq_id(self.data.obank().get_uniq_id());

        // Build a nested FlowInfo over the callee Funcdata using a placeholder
        // swap (the same move-out / move-back idiom as `build_partial_blocks`).
        let placeholder = Funcdata::new_placeholder_like(inlinefd)?;
        let inline_data = std::mem::replace(inlinefd, placeholder);
        let mut inlineflow = FlowInfo::new(inline_data, self.env);

        let space = self
            .data
            .get_address()
            .get_space()
            .expect("inlineFlow: caller entry has no space")
            .clone();
        let baddr = Address::new(space.clone(), 0);
        let eaddr = Address::new(space, !0u64);
        inlineflow.set_range(baddr, eaddr);
        inlineflow.set_flags(
            flow_flags::error_outofbounds
                | flow_flags::error_unimplemented
                | flow_flags::error_reinterpreted
                | flow_flags::flow_forinline,
        );
        inlineflow.forward_recursion(self);
        inlineflow.fast_callees.push(inlineflow.data.get_address().clone());
        inlineflow.generate_ops()?;
        // Carry any warnings the nested flow buffered back to the top-level
        // function's comment store (the C++ `inline_head`/`data` reach the same
        // `glb->commentdb`).  This includes nested "Could not inline here".
        let nested_comments = inlineflow.data.drain_pending_comments();
        for (tp, ad, txt) in nested_comments {
            self.data.push_raw_comment(tp, ad, txt);
        }

        let res: int4;
        if inlineflow.check_ez_model() {
            res = 0;
            // With an EZ clone there are no jumptables to clone.
            let marker = self.dead_tail(); // last op before the clone (there is at least one)
            let calladdr = self
                .data
                .obank()
                .get(callop)
                .expect("inlineFlow: stale callop")
                .get_addr()
                .clone();
            self.inline_ez_clone(&inlineflow, &calladdr)?;
            let firstop = match marker {
                Some(m) => self.dead_next(m),
                None => self.dead_head(),
            };
            if let Some(firstop) = firstop {
                let lastop = self.dead_tail().expect("inlineFlow EZ: dead list non-empty");
                self.data.obank_mut().move_sequence_dead(firstop, lastop, callop);
                let callop_block_start = self
                    .data
                    .obank()
                    .get(callop)
                    .expect("inlineFlow: stale callop")
                    .is_block_start();
                if callop_block_start {
                    self.data
                        .obank_mut()
                        .get_mut(firstop)
                        .expect("inlineFlow: stale firstop")
                        .set_flag(pcodeop_flags::startbasic);
                    self.update_target(callop, firstop);
                } else {
                    self.data
                        .obank_mut()
                        .get_mut(firstop)
                        .expect("inlineFlow: stale firstop")
                        .clear_flag(pcodeop_flags::startbasic);
                }
            }
            self.data.op_destroy_raw(callop)?;
        } else {
            // Hard model.
            let mut retaddr = Address::default();
            if !self.test_hard_inline_restrictions(&inlineflow, callop, &mut retaddr)? {
                // Restore the callee data before bailing.
                *inlinefd = inlineflow.data;
                return Ok(-1);
            }
            res = 1;
            // Clone any jumptables from the inline piece.
            //   -- STUB(W4): inlinefd->jumpvec is the recovered-table list; an
            //      inline callee with a jumptable (none in the corpus) would clone
            //      them here.  No jumptable in the inline corpus, so this is empty.
            let fast = self.data.get_call_specs_index(callop).is_some_and(|i| self.data.get_call_specs(i).is_fast_call());
            self.inline_clone(&inlineflow, &retaddr, fast.then_some(callop))?;

            // Convert the CALL op to a jump.
            loop {
                let n = self.data.obank().get(callop).expect("inlineFlow: stale callop").num_input();
                if n <= 1 {
                    break;
                }
                self.data.op_remove_input(callop, n - 1);
            }
            self.data.op_set_opcode_code(callop, OpCode::CPUI_BRANCH);
            let inline_entry = inlineflow.data.get_address().clone();
            let inlineaddr = self.data.new_code_ref(&inline_entry);
            self.data.op_set_input(callop, inlineaddr, 0)?;
        }

        let inline_uniq = inlineflow.data.obank().get_uniq_id();
        self.data.obank_mut().set_uniq_id(inline_uniq);
        // Move the (now spent) callee data back out.
        *inlinefd = inlineflow.data;
        self.data.kuna_fspec_handles.append(&mut inlinefd.kuna_fspec_handles);
        Ok(res)
    }

    /// A function is in the EZ model if it is a straight-line leaf function (C++
    /// `FlowInfo::checkEZModel`, `flow.cc:1159`): \b true if this flow contains no
    /// CALL or BRANCH ops.
    fn check_ez_model(&self) -> bool {
        for op in self.data.obank().iter_dead() {
            if self.data.obank().get(op).expect("checkEZModel: stale op").is_call_or_branch() {
                return false;
            }
        }
        true
    }

    /// For in-lining using the \e hard model, make sure some restrictions are met
    /// (C++ `FlowInfo::testHardInlineRestrictions`, `flow.cc:1135`):
    ///
    ///   - Can only in-line the function once.
    ///   - There must be a p-code op to return to.
    ///   - There must be a distinct return address (so RETURN -> BRANCH).
    ///
    /// `inlineflow` is the (already-generated) callee flow; `op` is the CALL at
    /// the in-line site; `retaddr` is passed back with the distinct return address
    /// (unless the in-lined function doesn't return).  Returns `true` when all the
    /// hard-model restrictions are met.
    fn test_hard_inline_restrictions(
        &mut self,
        inlineflow: &FlowInfo<'a, E>,
        op: OpId,
        retaddr: &mut Address,
    ) -> KunaResult<bool> {
        if !inlineflow.data.get_func_proto().is_no_return() {
            let nextop = match self.dead_next(op) {
                Some(n) => n,
                None => {
                    let opaddr =
                        self.data.obank().get(op).expect("testHardInline: stale op").get_addr().clone();
                    self.data.warning("No fallthrough prevents inlining here", &opaddr);
                    return Ok(false);
                }
            };
            *retaddr = self.data.obank().get(nextop).expect("testHardInline: stale nextop").get_addr().clone();
            let opaddr = self.data.obank().get(op).expect("testHardInline: stale op").get_addr().clone();
            if &opaddr == retaddr {
                self.data.warning("Return address prevents inlining here", &opaddr);
                return Ok(false);
            }
            // If the inlining "jumps back" this starts a new basic block.
            self.op_mark_start_basic(nextop);
        }
        Ok(true)
    }

    /// If the given injected op is a CALL, CALLIND, or BRANCHIND, add references to
    /// it in other flow tables (C++ `FlowInfo::xrefInlinedBranch`, `flow.cc:1055`).
    fn xref_inlined_branch(&mut self, op: OpId) -> KunaResult<()> {
        match self.data.obank().get(op).expect("xrefInlinedBranch: stale op").code() {
            OpCode::CPUI_CALL => {
                self.setup_call_specs(op)?;
            }
            OpCode::CPUI_CALLIND => {
                self.setup_callind_specs(op)?;
            }
            OpCode::CPUI_BRANCHIND => {
                let recovered = match self.data.link_jump_table(op) {
                    Some(jt_idx) => self.data.get_jump_table(jt_idx as int4).num_entries() != 0,
                    None => false,
                };
                if !recovered {
                    self.tablelist.push(op);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Clone the given in-line flow into \b this flow using the \e hard model (C++
    /// `FlowInfo::inlineClone`, `flow.cc:1076`).
    ///
    /// Individual PcodeOps from the in-lined Funcdata are cloned into \b this flow,
    /// preserving their original address.  Any RETURN op is replaced with a jump to
    /// the first address following the call site (`retaddr`).
    fn inline_clone(&mut self, inlineflow: &FlowInfo<'a, E>, retaddr: &Address, fast_site: Option<OpId>) -> KunaResult<()> {
        let src = &inlineflow.data;
        let src_ops: Vec<OpId> = src.obank().iter_dead().collect();
        let mut copies = BTreeMap::new();
        for &op in &src_ops {
            let opc = src.obank().get(op).expect("inlineClone: stale src op").code();
            let seq = src.obank().get(op).expect("inlineClone: stale src op").get_seq_num().clone();
            let cloneop = if opc == OpCode::CPUI_RETURN && !retaddr.is_invalid() {
                let cloneop = self.data.new_op_seq(1, seq);
                self.data.op_set_opcode_code(cloneop, OpCode::CPUI_BRANCH);
                let vn = self.data.new_code_ref(retaddr);
                self.data.op_set_input(cloneop, vn, 0)?;
                cloneop
            } else {
                self.data.clone_op_from(src, op, seq)?
            };
            if fast_site.is_some() || !inlineflow.inline_targets.is_empty() {
                copies.insert(op, cloneop);
            }
            if self.data.obank().get(cloneop).expect("inlineClone: stale clone").is_call_or_branch() {
                self.xref_inlined_branch(cloneop)?;
            }
        }
        if let Some(site) = fast_site {
            let entry = inlineflow.target(src.get_address())?;
            self.inline_targets.insert(site, copies[&entry]);
            for op in src_ops {
                let code = src.obank().get(op).expect("inlineClone: stale src op").code();
                if matches!(code, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH) {
                    let target = inlineflow.branch_target(op)?;
                    self.inline_targets.insert(copies[&op], copies[&target]);
                }
                if !matches!(code, OpCode::CPUI_BRANCH | OpCode::CPUI_RETURN) {
                    if let Some(next) = inlineflow.fallthru_op(op) {
                        self.inline_fallthroughs.insert(copies[&op], copies[&next]);
                    }
                }
            }
        } else {
            for (op, target) in &inlineflow.inline_targets {
                self.inline_targets.insert(copies[op], copies[target]);
            }
            for (op, target) in &inlineflow.inline_fallthroughs {
                self.inline_fallthroughs.insert(copies[op], copies[target]);
            }
        }
        // Copy in the cross-referencing.
        self.unprocessed.extend(inlineflow.unprocessed.iter().cloned());
        self.outofbounds.extend(inlineflow.outofbounds.iter().cloned());
        self.funcbound_cutoffs
            .extend(inlineflow.funcbound_cutoffs.iter().cloned());
        self.addrlist.extend(inlineflow.addrlist.iter().cloned());
        for (addr, stat) in inlineflow.visited.iter() {
            // std::map::insert does NOT overwrite an existing key — match it.
            self.visited.entry(addr.clone()).or_insert_with(|| stat.clone());
        }
        // We don't copy inline_recursion or inline_head here.
        Ok(())
    }

    /// Clone the given in-line flow into \b this flow using the EZ model (C++
    /// `FlowInfo::inlineEZClone`, `flow.cc:1110`).
    ///
    /// Individual PcodeOps from the in-lined Funcdata are cloned into \b this flow
    /// but reassigned a new fixed address (`calladdr`), and the RETURN op is
    /// eliminated.
    fn inline_ez_clone(&mut self, inlineflow: &FlowInfo<'a, E>, calladdr: &Address) -> KunaResult<()> {
        let src = &inlineflow.data;
        let src_ops: Vec<OpId> = src.obank().iter_dead().collect();
        for op in src_ops {
            if src.obank().get(op).expect("inlineEZClone: stale src op").code() == OpCode::CPUI_RETURN {
                break;
            }
            let time = src.obank().get(op).expect("inlineEZClone: stale src op").get_seq_num().get_time();
            let myseq = SeqNum::new(calladdr.clone(), time);
            self.data.clone_op_from(src, op, myseq)?;
        }
        // We don't touch unprocessed, addrlist, or visited (straight-line, one addr).
        Ok(())
    }

    /// Perform substitution on any op that requires injection (C++
    /// `FlowInfo::injectPcode`, `flow.cc:1329`).
    ///
    /// Types of substitution: sub-function in-lining (the whole-body clone),
    /// sub-function injection (a registered payload), and user-defined op
    /// injection (CALLOTHER).  Recursion is truncated so a sub-function is not
    /// in-lined more than once.
    ///
    /// STUB(W4): the payload-injection arms (`injectUserOp` / `injectSubFunction`,
    /// which need the `PcodeInjectLibrary` payload + `doInjection`) are deferred to
    /// the injection wave; the in-lining arm (`inlineSubFunction`) — the load-
    /// bearing path for `inline.xml` — is fully wired.
    fn inject_pcode(&mut self) -> KunaResult<()> {
        // Index walk: inlineSubFunction
        // (via inline_clone -> xref_inlined_branch -> setup_call_specs) can push
        // MORE ops onto injectlist (nested inlines), so re-read the length.
        let mut i = 0usize;
        while i < self.injectlist.len() {
            let op = self.injectlist[i];
            i += 1;
            // Nullify so we don't
            // inject more than once.  A destroyed op id is filtered by liveness.
            let code = match self.data.obank().get(op) {
                Some(o) => o.code(),
                None => continue, // op was destroyed by a prior inline (nullified)
            };
            if code == OpCode::CPUI_CALLOTHER {
                // injectUserOp(op): a CALLOTHER user-op marked \e injected.  Weave
                // its callother-fixup p-code in and destroy the original CALLOTHER
                // (e.g. the MIPS `setISAMode` no-op COPY, which deadcode then
                // removes — eliminating the spurious ISA-mode-switch CALLOTHER).
                self.inject_user_op(op)?;
                continue;
            }
            // CPUI_CALL or CPUI_CALLIND.
            let idx = match self.data.get_call_specs_index(op) {
                Some(idx) => idx,
                None => continue,
            };
            let fc = self.data.get_call_specs(idx);
            if !fc.proto().is_inline() {
                continue;
            }
            let inject_id = fc.proto().get_inject_id();
            let entry = fc.get_entry_address().clone();
            let name = fc.get_name().to_string();
            if inject_id >= 0 {
                // injectSubFunction(fc): weave a registered call-fixup payload in
                // at the call site, replacing the original CALL/CALLIND.
                if self.inject_sub_function(idx, op)? {
                    let fixup = self.env.call_fixup_name(inject_id);
                    self.data.warning_header(&format!(
                        "Function: {name} replaced with injection: {fixup}"
                    ));
                    // Remove the now-injected call from qlst.
                    self.data.delete_call_spec(idx);
                }
            } else if self.inline_sub_function(op, &entry)? {
                self.data.warning_header(&format!("Inlined function: {name}"));
                // Remove the now-inlined call from qlst.
                self.data.delete_call_spec(idx);
            } else if self.data.get_call_specs(idx).is_fast_call() {
                self.data.get_call_specs_mut(idx).proto_mut().set_inline(false);
            }
        }
        self.injectlist.clear();
        Ok(())
    }

    /// Replace an \e injected user-op (CALLOTHER) with its callother-fixup p-code
    /// (C++ `FlowInfo::injectUserOp`, `flow.cc:1214`).
    ///
    /// Builds the [`InjectContext`](crate::pcodeinject::InjectContext) from the
    /// CALLOTHER's operands (skipping in0, the inject-id annotation) and output,
    /// then drives [`do_injection`](Self::do_injection) to weave the fixup body in
    /// and destroy the original op.
    fn inject_user_op(&mut self, op: OpId) -> KunaResult<()> {
        let in0 = self
            .data
            .obank()
            .get(op)
            .expect("injectUserOp: stale op")
            .get_in(0)
            .expect("injectUserOp: CALLOTHER has no in0 (C++ UB)");
        let userop_index =
            self.data.vbank().get(in0).expect("injectUserOp: stale in0").get_offset() as uintb;

        // Build the InjectContext from the op's operands (C++ icontext setup).
        let mut icontext = crate::pcodeinject::InjectContext::default();
        let baseaddr = self.data.obank().get(op).expect("injectUserOp: stale op").get_addr().clone();
        icontext.nextaddr = Some(baseaddr.clone());
        icontext.baseaddr = Some(baseaddr);

        // Skip the inject-id annotation in slot 0.
        let n = self.data.obank().get(op).expect("injectUserOp: stale op").num_input();
        for i in 1..n {
            let vn = match self.data.obank().get(op).expect("injectUserOp: stale op").get_in(i) {
                Some(v) => v,
                None => continue,
            };
            let v = self.data.vbank().get(vn).expect("injectUserOp: stale input vn");
            let addr = v.get_addr();
            icontext.inputlist.push(kuna_num::pcoderaw::VarnodeData {
                space: addr.get_space().cloned(),
                offset: addr.get_offset(),
                size: v.get_size() as u32,
            });
        }
        // output (rare for a CALLOTHER fixup; setISAMode has none).
        if let Some(outvn) = self.data.obank().get(op).expect("injectUserOp: stale op").get_out() {
            let v = self.data.vbank().get(outvn).expect("injectUserOp: stale out vn");
            let addr = v.get_addr();
            icontext.output.push(kuna_num::pcoderaw::VarnodeData {
                space: addr.get_space().cloned(),
                offset: addr.get_offset(),
                size: v.get_size() as u32,
            });
        }

        self.do_injection(InjectSource::UserOp(userop_index), &mut icontext, op)
    }

    /// Inject a registered \e call-fixup payload at a call site and weave it into
    /// the flow, replacing the original CALL/CALLIND (C++
    /// `FlowInfo::injectSubFunction`, `flow.cc:1286`).
    ///
    /// Unlike [`inject_user_op`], the payload is named by the call spec's parked
    /// inject id (`fc->getInjectId()`, set by `IfcFixupApply`); the injection
    /// context carries the call's `baseaddr`/`nextaddr` plus the resolved callee
    /// `calladdr` (so address-relative templates resolve against the fixup
    /// target), but NO operand inputs.  After the weave, the payload's
    /// param-shift is propagated to the injected call's call spec (the last one
    /// pushed onto `qlst` during the woven body's xref).  Returns `true` (the
    /// injection happened; the caller deletes the original call spec).
    fn inject_sub_function(&mut self, idx: int4, op: OpId) -> KunaResult<bool> {
        let fc = self.data.get_call_specs(idx);
        let inject_id = fc.proto().get_inject_id();
        let entry = fc.get_entry_address().clone();
        let baseaddr = self.data.obank().get(op).expect("injectSubFunction: stale op").get_addr().clone();

        // No inputlist/output (unlike the user-op path).
        let mut icontext = crate::pcodeinject::InjectContext::default();
        icontext.baseaddr = Some(baseaddr.clone());
        icontext.nextaddr = Some(baseaddr);
        icontext.calladdr = Some(entry.clone());

        // While the body's emitted ops are xref-classified, a nested CALL/CALLIND
        // to the SAME fixup entry must not re-inject (C++ passes `fc` to
        // `xrefControlFlow` -> `setupCallSpecs(op, fc)`).
        let saved_injecting = self.injecting_entry.take();
        self.injecting_entry = Some(entry);
        let result = self.do_injection(InjectSource::CallFixup(inject_id), &mut icontext, op);
        self.injecting_entry = saved_injecting;
        result?;

        // The injected call's spec is the last one appended to qlst during the
        // woven body's xref (flow.cc:1299-1302).
        let param_shift = self.env.call_fixup_param_shift(inject_id);
        if param_shift != 0 {
            let n = self.data.num_calls();
            if n > 0 {
                self.data.get_call_specs_mut(n - 1).set_paramshift(param_shift);
            }
        }
        Ok(true)
    }

    /// Weave an injection into the flow and destroy the original op (C++
    /// `FlowInfo::doInjection`, `flow.cc:1179`).
    ///
    /// Emits the payload's p-code onto the tail of the dead list, cross-references
    /// its control flow, marks it \e incidental (per the payload), moves it to sit
    /// right after `op`, repoints the target map, and `opDestroyRaw`s `op`.  Only
    /// the user-op path is wired here (the `fc` call-fixup variant is a separate
    /// hook); the no-fallthru / incidental-copy handling is transcribed.
    fn do_injection(
        &mut self,
        source: InjectSource,
        icontext: &mut crate::pcodeinject::InjectContext,
        op: OpId,
    ) -> KunaResult<()> {
        // (the marker op just before the injection lands).
        let marker = self.dead_tail(); // there must be at least one op (`op` itself)

        // Emit the fixup p-code.  The C++
        // resolves the payload differently for a user-op (CALLOTHER) vs a
        // call-fixup (CALL/CALLIND), but the weave-in tail is identical.
        {
            let mut emit = FlowEmit::new(&mut self.data, self.env);
            match source {
                InjectSource::UserOp(userop_index) => {
                    self.env.inject_userop(userop_index, icontext, &mut emit)?;
                }
                InjectSource::CallFixup(inject_id) => {
                    self.env.inject_call_fixup_payload(inject_id, icontext, &mut emit)?;
                }
            }
            if let Some(err) = emit.error.take() {
                return Err(err);
            }
        }

        let mut startbasic =
            self.data.obank().get(op).expect("doInjection: stale op").is_block_start();
        // First op in the injection.
        let firstop = match marker {
            Some(m) => self.dead_next(m),
            None => self.dead_head(),
        };
        let firstop = match firstop {
            Some(f) => f,
            None => {
                // Empty injection: C++ throws LowlevelError("Empty injection: ...").
                // The setISAMode fixup is a non-empty `v0 = v0;` body, so an empty
                // emit means the payload mis-compiled.
                return Err(KunaError::lowlevel("Empty injection"));
            }
        };
        let mut isfallthru = true;
        let end = self.data.obank().get_uniq_id();
        let lastop = self.xref_control_flow(Some(firstop), end, &mut startbasic, &mut isfallthru)?;
        let lastop = lastop.unwrap_or(firstop);
        let _ = isfallthru; // (the injection's fallthru is implied by the next op)

        if startbasic {
            if let Some(nextop) = self.dead_next(op) {
                self.op_mark_start_basic(nextop);
            }
        }

        let incidental = match source {
            InjectSource::UserOp(userop_index) => self.env.is_incidental_copy_userop(userop_index),
            InjectSource::CallFixup(inject_id) => self.env.is_incidental_copy_payload(inject_id),
        };
        if incidental {
            self.data.obank_mut().mark_incidental_copy(firstop, lastop);
        }
        // Move the injection after op.
        self.data.obank_mut().move_sequence_dead(firstop, lastop, op);
        // Repoint the target map.
        self.update_target(op, firstop);
        // Drop the original CALLOTHER.
        self.data.op_destroy_raw(op)?;
        Ok(())
    }

    /// Recover jump-tables for the current `tablelist` (C++
    /// `FlowInfo::recoverJumpTables`, `flow.cc:1429`).
    ///
    /// Returns the indices (into `data.jumpvec`) of the recovered tables.  A
    /// BRANCHIND that cannot be recovered is truncated to a call/return via
    /// [`truncate_indirect_jump`](Self::truncate_indirect_jump) (unless this flow
    /// is being inlined).  `run_pipeline` runs the "jumptable" action set on the
    /// partial Funcdata.
    ///
    /// STUB(W4): the `notreached` re-queue (a BRANCHIND not yet reachable through
    /// partial flow) needs the multistage outer loop; here every BRANCHIND in the
    /// list is attempted once (the corpus switches are reachable in one pass).
    #[allow(clippy::mutable_key_type)]
    fn recover_jump_tables(
        &mut self,
        run_pipeline: &mut JtPipelineFn<'_>,
        unresolved: &mut BTreeSet<OpId>,
    ) -> KunaResult<Vec<usize>> {
        let mut new_tables: Vec<usize> = Vec::new();
        // Pushed addresses last: the others are read off a copy of the flow, which
        // has no code yet at an address a table of this batch adds.
        let mut table_ops: Vec<OpId> = self.tablelist.clone();
        table_ops.sort_by_cached_key(|&op| self.pushed_targets(op).is_some());
        let record = self.does_jump_record();
        let for_inline = self.is_flow_for_inline();
        // Snapshot the original flow's `visited` for the partial clone.
        let visited_snapshot = self.visited.clone();
        // The partial sub-decompilation shared by every table in this batch (C++
        // builds one `partial` per `recoverJumpTables` call and `stageJumpTable`
        // guards the clone behind `if (!partial.isJumptableRecoveryOn())`).  Left
        // `None` and rebuilt per table when `option jtsharepartial` is off.
        let mut shared_partial: Option<Funcdata> = None;
        let loops = self.carmel_stops
            // The jump of the only block needs no walk, unless its registers become variables.
            .filter(|_| !for_inline && (table_ops.len() >= 2 || !table_ops.is_empty()
                && (self.data.num_calls() != 0 || self.data.get_arch().tasking_c)))
            .and_then(|stops| kuna_carmelloops::targets(self, stops));
        if let Some(loops) = &loops {
            for &(op, taken) in &loops.decided {
                let cond = self.data.new_constant(1, u64::from(taken));
                self.data.op_set_input(op, cond, 1)?;
            }
            // No path takes these. An ordinary branch keeps them out of the
            // jump tables until the block goes away.
            for (op, behind) in &loops.dead {
                self.data.op_set_opcode_code(*op, OpCode::CPUI_BRANCH);
                let dest = self.data.new_code_ref(behind);
                self.data.op_set_input(*op, dest, 0)?;
                self.new_address(*op, behind)?;
            }
            table_ops.retain(|&op| !loops.dead.iter().any(|&(dead, _)| dead == op));
        }
        for op in table_ops {
            let Some(site) = self.data.obank().get(op).map(|o| o.get_addr().clone()) else {
                continue;
            };
            let _scope = crate::decompile_drive::JumpTableScope::enter(site.get_offset());
            let pushed = self.pushed_targets(op).filter(|(targets, _)| !targets.is_empty()).map(|(mut targets, proven)| {
                if !proven {
                    if let Some(idx) = self.data.find_jump_table_index(op) {
                        let table = self.data.get_jump_table(idx as int4).address_table();
                        targets.extend(table.iter().filter(|at| !targets.contains(at)).cloned().collect::<Vec<_>>());
                    }
                    if !self.open_pushed_jumps.contains(&op) {
                        self.open_pushed_jumps.push(op);
                    }
                }
                let selector = crate::jumptable::StatedSelector::Address;
                crate::jumptable::StatedJump { targets, selector }
            });
            let stated = self.env.stated_jump_targets(&site).or(pushed.as_ref());
            let proven = loops.as_ref().and_then(|loops| loops.targets.get(&op));
            if let (None, Some(proof), Some([start])) = (stated, &loops, proven.map(|jump| jump.targets.as_slice())) {
                // Preserve the input's provenance for the callee scan. A single
                // repeat jumps through a temporary rather than through lsa.
                self.data.kuna_loopkeep.direct |= self.data.obank().get(op).and_then(|o| o.get_in(0))
                    .and_then(|vn| self.data.vbank().get(vn))
                    .is_some_and(|v| (v.get_space().get_index(), v.get_offset(), v.get_size()) == proof.lsa);
                self.data.op_set_opcode_code(op, OpCode::CPUI_BRANCH);
                self.set_direct_target(op, start)?;
                self.new_address(op, start)?;
                continue;
            }
            if let Some(targets) = stated.or(proven) {
                let table = crate::jumptable::JumpTable::from_stated_targets(op, site.clone(), targets);
                let idx = if let Some(idx) = self.data.link_jump_table(op) {
                    self.data.jumpvec_mut()[idx] = table;
                    idx
                } else {
                    let idx = self.data.jumpvec_mut().len();
                    self.data.jumpvec_mut().push(table);
                    idx
                };
                new_tables.push(idx);
                continue;
            }
            if !for_inline && self.is_stated_tail_call(op) {
                self.stated_tail_call(op)?;
                continue;
            }
            // (kuna `gottailcall`) A bound PLT stub's jump reaches its
            // definition, whether the slot is bound at load or lazily.
            if let Some(dest) = (!for_inline).then(|| self.bound_stub_dest(op)).flatten() {
                self.recover_table_tail_call(op, &dest)?;
                continue;
            }
            let retried = self.data.find_jump_table_index(op).filter(|&idx| {
                self.data.get_jump_table(idx as int4).kuna_keeps_recovered_targets()
            });
            let plan = self.lr_branches.and_then(|plans| plans.get(&site))
                .filter(|_| self.applied_branch_overrides.contains(&site));
            let mut mode = if crate::decompile_drive::deadline_passed_in("jump-table recovery") {
                Ok(None)
            } else if let Some(plan) = plan.filter(|plan| plan.use_proven_targets) {
                Ok(Some(self.install_lr_table(op, site.clone(), &plan.targets)?))
            } else {
                let mode = self.data.recover_jump_table_flow(
                    op,
                    record,
                    &visited_snapshot,
                    run_pipeline,
                    &mut shared_partial,
                );
                crate::decompile_drive::deadline_passed_in("jump-table recovery");
                mode
            };
            // (kuna `switchextent`) A table nothing bounded: decode the
            // function's extent once, name its jump tables, and when it has
            // another table to end this one at, try again with that bound
            // (`kuna_switchextent.rs`).
            // A table that is its function's last and whose rows run on asked
            // for the next functions' tables too, on either attempt.
            let mut wanted = self.data.kuna_later_wanted.take();
            let mut rounds = 0;
            while rounds < 2
                && matches!(mode, Ok(None) | Err(RecoveryMode::FailNormal))
                && retried.is_none()
                && (self.data.kuna_extent_tables.is_none() || wanted.is_some())
                && self.data.get_arch().switch_extent
                && !crate::decompile_drive::deadline_passed_in("jump-table recovery")
            {
                rounds += 1;
                let entry = self.data.get_address().clone();
                let end = self.data.get_arch().function_entry_after(&entry);
                let mut bounded = false;
                if self.data.kuna_extent_tables.is_none() {
                    let arch = self.data.get_arch();
                    let tables = std::rc::Rc::new(super::kuna_switchextent::function_tables(
                        self.env.translate(),
                        self.env.mapped_flow_image(),
                        &entry,
                        end,
                        super::kuna_switchextent::enum_calls(arch, self.env.translate(), &entry).as_ref(),
                    ));
                    if let Some(partial) = shared_partial.as_mut() {
                        partial.kuna_extent_tables = Some(std::rc::Rc::clone(&tables));
                    }
                    bounded = tables.tables.len() >= 2 || !tables.cases.is_empty();
                    self.data.kuna_extent_tables = Some(tables);
                }
                if let Some(table) = wanted {
                    let arch = self.data.get_arch();
                    let space = entry.get_space().cloned();
                    let next_entry = |at: u64| {
                        let s = space.as_ref()?;
                        arch.function_entry_after(&Address::new(std::rc::Rc::clone(s), at))
                    };
                    let later = std::rc::Rc::new(end.map_or_else(Vec::new, |end| {
                        super::kuna_switchextent::later_tables(
                            self.env.translate(), self.env.mapped_flow_image(), &entry, end, table, next_entry,
                        )
                    }));
                    if let Some(partial) = shared_partial.as_mut() {
                        partial.kuna_later_tables = Some(std::rc::Rc::clone(&later));
                    }
                    self.data.kuna_later_tables = Some(later);
                    bounded = true;
                }
                if bounded {
                    mode = self.data.recover_jump_table_flow(
                        op,
                        record,
                        &visited_snapshot,
                        run_pipeline,
                        &mut shared_partial,
                    );
                }
                wanted = self.data.kuna_later_wanted.take();
            }
            let mode = match (mode, plan, retried) {
                (Ok(Some(idx)), _, _) => Ok(Some(idx)),
                (_, Some(plan), _) if !crate::decompile_drive::deadline_passed_in("LR destinations") => {
                    Ok(Some(self.install_lr_table(op, site.clone(), &plan.targets)?))
                }
                (_, _, Some(idx)) => {
                    self.data.get_jump_table_mut(idx as int4).mark_complete();
                    unresolved.insert(op);
                    new_tables.push(idx);
                    continue;
                }
                (mode, _, None) => mode,
            };
            if retried.is_some() && matches!(mode, Ok(Some(_))) {
                unresolved.remove(&op);
            }
            match mode {
                Ok(Some(jt_idx)) => {
                    let tail = (!for_inline && plan.is_none_or(|plan| plan.allow_tail_call))
                        .then(|| self.tail_call_table_dest(op, jt_idx));
                    // Injection would erase this call before LR revalidation.
                    let tail = tail.flatten().filter(|dest| {
                        plan.is_none()
                            || (!self.env.query_call_inline(dest) && self.env.query_call_inject_id(dest) < 0)
                    });
                    if let Some(dest) = tail {
                        self.data.remove_jump_table(jt_idx);
                        for idx in new_tables.iter_mut().filter(|idx| **idx > jt_idx) {
                            *idx -= 1;
                        }
                        self.recover_table_tail_call(op, &dest)?;
                        continue;
                    }
                    // jt->isPartial(): if incomplete and there is more flow, the
                    // C++ re-queues into `notreached`.  Single-pass: mark complete.
                    if self.data.get_jump_table(jt_idx as int4).is_partial() {
                        self.data.get_jump_table_mut(jt_idx as int4).mark_complete();
                    }
                    new_tables.push(jt_idx);
                }
                Ok(None) => {
                    // Could not recover the jumptable.
                    if !for_inline {
                        self.truncate_indirect_jump(op, RecoveryMode::FailNormal)?;
                    }
                }
                Err(mode) => {
                    // A specific failure mode (thunk / return / callother).
                    if !for_inline {
                        self.truncate_indirect_jump(op, mode)?;
                    }
                }
            }
        }
        Ok(new_tables)
    }

    /// (kuna `--assert callee`) Is the BRANCHIND `op` a jump the caller stated
    /// the destination function of? It is a tail call, not a switch.
    fn is_stated_tail_call(&self, op: OpId) -> bool {
        self.data
            .obank()
            .get(op)
            .is_some_and(|o| self.env.stated_callee_site(&self.data, o.get_addr()))
    }

    /// (kuna `--assert callee`) Turn the stated BRANCHIND `op` into a call to the
    /// stated callee followed by a return, or by nothing when the callee never
    /// returns, as a direct tail call to it is built.
    fn stated_tail_call(&mut self, op: OpId) -> KunaResult<()> {
        self.data.op_set_opcode_code(op, OpCode::CPUI_CALLIND);
        if self.setup_callind_specs(op)? {
            return Ok(());
        }
        let addr = self.data.obank().get(op).expect("stated tail call: stale op").get_addr().clone();
        let truncop = self.artificial_halt(&addr, 0)?;
        self.data.op_dead_insert_after(truncop, op);
        Ok(())
    }

    /// Reuse the flow follower's ordinary table edges for exact LR destinations.
    fn install_lr_table(&mut self, op: OpId, site: Address, targets: &[Address]) -> KunaResult<usize> {
        let idx = if let Some(idx) = self.data.link_jump_table(op) {
            if self.data.get_jump_table(idx as int4).is_override() {
                return Err(KunaError::lowlevel("Cannot replace an explicit jump table"));
            }
            idx
        } else {
            self.data.install_jump_table(site.clone())?
        };
        let table = self.data.get_jump_table_mut(idx as int4);
        table.set_flow_addresses(targets.to_vec());
        table.set_indirect_op_addr(op, site);
        Ok(idx)
    }

    /// Convert a BRANCHIND that could not be recovered into a call or return
    /// (C++ `FlowInfo::truncateIndirectJump`, `flow.cc:745`).
    fn truncate_indirect_jump(&mut self, op: OpId, mode: RecoveryMode) -> KunaResult<()> {
        if mode == RecoveryMode::FailReturn {
            self.data.op_set_opcode_code(op, OpCode::CPUI_RETURN);
            let addr = self.data.obank().get(op).unwrap().get_addr().clone();
            self.data.warning("Treating indirect jump as return", &addr);
            return Ok(());
        }
        self.data.op_set_opcode_code(op, OpCode::CPUI_CALLIND);
        self.setup_callind_specs(op)?;
        if let Some(index) = self.data.get_call_specs_index(op) {
            let spec = self.data.get_call_specs_mut(index);
            if matches!(mode, RecoveryMode::FailThunk | RecoveryMode::FailCallother) {
                spec.mark_silent_jump_fallback();
            } else {
                spec.set_bad_jump_table(true);
            }
        }
        // Create an artificial return after the call.
        let return_type = if mode == RecoveryMode::FailCallother {
            pcodeop_flags::noreturn
        } else {
            0
        };
        let addr = self.data.obank().get(op).unwrap().get_addr().clone();
        if mode == RecoveryMode::FailCallother {
            self.data.warning("Does not return", &addr);
        }
        let truncop = self.artificial_halt(&addr, return_type)?;
        self.data.op_dead_insert_after(truncop, op);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // verification / W4-driver support surface
    //
    // The C++ block-build trio (collectEdges/splitBasic/connectBasic) and the
    // per-op classifier (xrefControlFlow) are private members the W4 jump-table
    // and inline waves drive; the inline-clone family copies `visited`/`addrlist`
    // wholesale.  Exposed here as a thin `pub` surface (named after the C++) so
    // the independent verifier can exercise the W3-portable algorithms over
    // hand-built op graphs and the W4 driver can call them without a boundary edit.
    // -----------------------------------------------------------------------

    /// Seed a `visited` entry (C++ `visited[addr] = {seqnum,size}`; the inline
    /// clone family copies the whole map).  Verification / W4-driver support.
    pub fn seed_visited(&mut self, addr: &Address, seqnum: SeqNum, size: int4) {
        self.visited.insert(addr.clone(), VisitStat { seqnum, size });
    }

    /// Has the given instruction address been visited (C++ `seenInstruction`).
    pub fn visited_contains(&self, addr: &Address) -> bool {
        self.seen_instruction(addr)
    }

    /// The recorded instruction byte-length (`VisitStat::size`) for a visited
    /// address (the `Translate::oneInstruction` fall-through step
    /// `process_instruction` stored), or `None` if `addr` was not visited.
    /// Verification / W4-driver support.
    pub fn visited_size(&self, addr: &Address) -> Option<int4> {
        self.visited.get(addr).map(|s| s.size)
    }

    /// Find the fall-thru op for `op` (C++ `fallthruOp`).  Verification support.
    pub fn fallthru_op_for_test(&self, op: OpId) -> Option<OpId> {
        self.fallthru_op(op)
    }

    /// Run the per-op control-flow classifier over the instruction starting at
    /// `start` (C++ `xrefControlFlow`).  Verification / W4-driver support.
    pub fn xref_for_test(
        &mut self,
        start: OpId,
        startbasic: &mut bool,
        isfallthru: &mut bool,
    ) -> KunaResult<Option<OpId>> {
        self.xref_control_flow(Some(start), self.data.obank().get_uniq_id(), startbasic, isfallthru)
    }

    /// Build an artificial halt (C++ `artificialHalt`).  Verification support.
    pub fn artificial_halt_for_test(&mut self, addr: &Address, flag: uint4) -> KunaResult<OpId> {
        self.artificial_halt(addr, flag)
    }

    /// Collect basic-block edges (C++ `collectEdges`).  W4-driver / verification.
    pub fn collect_edges_for_test(&mut self) -> KunaResult<()> {
        self.collect_edges()
    }

    /// Split the dead-list ops into basic blocks (C++ `splitBasic`).
    pub fn split_basic_for_test(&mut self) -> KunaResult<()> {
        self.split_basic()
    }

    /// Connect basic blocks by the collected edges (C++ `connectBasic`).
    pub fn connect_basic_for_test(&mut self) {
        self.connect_basic()
    }

    /// Sort + dedup the unprocessed list (C++ `dedupUnprocessed`).
    pub fn dedup_unprocessed_for_test(&mut self) {
        self.dedup_unprocessed()
    }

    /// Plant the artificial halts for every unprocessed address (C++
    /// `fillinBranchStubs`).  Verification support: the out-of-extent subset is
    /// also registered in `visited`, which is what a caller-declared boundary
    /// depends on and what an in-extent gap must NOT get.
    pub fn fillin_branch_stubs_for_test(&mut self) -> KunaResult<()> {
        self.fillin_branch_stubs()
    }

    /// Does the work-stack (`addrlist`) hold an address at the given offset?
    pub fn addrlist_contains(&self, off: u64) -> bool {
        self.addrlist.iter().any(|a| a.get_offset() == off)
    }

    /// Push an address onto the unprocessed list (verification support).
    pub fn push_unprocessed(&mut self, addr: Address) {
        self.unprocessed.push(addr);
    }

    /// Record a `funcboundflow` cutoff (verification support).
    pub fn push_funcbound_cutoff_for_test(&mut self, addr: Address) {
        self.funcbound_cutoffs.insert(addr);
    }

    /// The offsets currently in the unprocessed list, in order.
    pub fn unprocessed_offsets(&self) -> Vec<u64> {
        self.unprocessed.iter().map(|a| a.get_offset()).collect()
    }
}

/// An \e invalid `SeqNum` — the C++ default-constructed `SeqNum` whose address is
/// the null `Address` (`SeqNum::getAddr().isInvalid()` is true).  `visited[addr]`
/// seeds its `seqnum` with this until the first op's real SeqNum is recorded.
fn invalid_seqnum() -> SeqNum {
    SeqNum::new(Address::default(), 0)
}

/// A p-code emitter for building PcodeOp objects into a [`Funcdata`] (C++
/// `class PcodeEmitFd`, `funcdata.hh:636`).
///
/// Built per-instruction (the C++ `emitter` member is reused; here a fresh
/// [`FlowEmit`] borrowing `&mut Funcdata` + the [`FlowEnvironment`] is handed to
/// `Translate::one_instruction`).  Each `dump` converts template `VarnodeData`
/// into a real op + its varnodes in the dead list.
///
/// This is now the **real** op-building emitter — output creation
/// (`newVarnodeOut` → `opSetOutput` via the [`Funcdata::banks_mut`] split-borrow),
/// code-reference inputs (`newCodeRef`), and ordinary inputs (`newVarnode`) all
/// build real Varnodes through the ported `funcdata_op`/`funcdata_varnode`
/// factories.  The `PcodeEmit::dump` trait method cannot return a `Result` (it
/// mirrors the C++ `void dump(...)` that throws), so the first factory error is
/// captured in [`FlowEmit::error`] and surfaced by
/// [`process_instruction`](FlowInfo::process_instruction) after the decode call,
/// exactly where the C++ exception would unwind out of `oneInstruction`.
pub struct FlowEmit<'f, 'e, E: FlowEnvironment> {
    /// The Funcdata container to emit into (C++ `PcodeEmitFd::fd`).
    fd: &'f mut Funcdata,
    /// The op-code → TypeOp resolver + anchor predicates (C++ `glb`).
    env: &'e E,
    /// Ops emitted by this instruction, in dump order (the C++ ops land on the
    /// dead list; tracked here so `process_instruction` can find the first).
    emitted: Vec<OpId>,
    /// The first factory error a `dump` hit (the C++ exception out of a `new*`
    /// factory), captured because the `PcodeEmit::dump` signature is infallible.
    error: Option<KunaError>,
}

impl<'f, 'e, E: FlowEnvironment> FlowEmit<'f, 'e, E> {
    fn new(fd: &'f mut Funcdata, env: &'e E) -> FlowEmit<'f, 'e, E> {
        FlowEmit { fd, env, emitted: Vec::new(), error: None }
    }
}

impl<E: FlowEnvironment> PcodeEmit for FlowEmit<'_, '_, E> {
    fn dump(
        &mut self,
        addr: &Address,
        opc: OpCode,
        outvar: Option<&kuna_num::pcoderaw::VarnodeData>,
        vars: &[kuna_num::pcoderaw::VarnodeData],
    ) {
        // Once a factory has errored, stop building (the C++ exception would have
        // unwound; subsequent dumps for the same instruction never run).
        if self.error.is_some() {
            return;
        }
        // A proved PIC tail transfer is a call only in this entry's second flow.
        let opc = if opc == OpCode::CPUI_BRANCHIND
            && self.fd.ppc32_pic_calls.get(&addr.get_offset()).is_some_and(|b| b.tail) {
            OpCode::CPUI_CALLIND
        } else { opc };
        // Convert template data into a real PcodeOp (C++ PcodeEmitFd::dump).
        let isize = vars.len() as int4;
        let op = if let Some(out) = outvar {
            let op = self.fd.new_op(isize, addr.clone());
            let ospace =
                out.space.as_ref().expect("FlowEmit::dump: output varnode has no space").clone();
            let oaddr = Address::new(ospace, out.offset);
            if let Err(e) = self.fd.new_varnode_out(out.size as int4, &oaddr, op) {
                self.error = Some(e);
                self.emitted.push(op);
                return;
            }
            op
        } else {
            self.fd.new_op(isize, addr.clone())
        };
        let t_op = self.env.resolve_typeop(opc);
        self.fd.op_set_opcode(op, t_op);
        let mut i = 0usize;
        let is_code_ref = self.fd.obank().get(op).expect("FlowEmit::dump: stale op").is_code_ref();
        if is_code_ref {
            let cspace =
                vars[0].space.as_ref().expect("FlowEmit::dump: code-ref varnode has no space").clone();
            let addrcode = Address::new(cspace, vars[0].offset);
            let cref = self.fd.new_code_ref(&addrcode);
            // opSetInput is fallible only on the constant-share guard; an
            // annotation code-ref is not a constant, so it never errors.
            if let Err(e) = self.fd.op_set_input(op, cref, 0) {
                self.error = Some(e);
                self.emitted.push(op);
                return;
            }
            i += 1;
        }
        // The C++ uses the (size, AddrSpace*, offset) `newVarnode` overload, which
        // builds a free Varnode at that storage.  For a LOAD/STORE the slot-0
        // operand is a spaceid constant in the \e constant space whose offset is
        // the encoded AddrSpace (the Rust runtime stores the space INDEX rather
        // than the heap pointer — LOSS-015); `dump` does not special-case it (the
        // C++ does not either) — it is just a constant-space Varnode at that
        // offset, built through the same factory.
        while i < vars.len() {
            let vd = &vars[i];
            let space = vd.space.as_ref().expect("FlowEmit::dump: varnode has no space").clone();
            let vn = self.fd.new_varnode_space_off(vd.size as int4, space, vd.offset);
            // opSetInput is fallible only on the constant-share guard (single
            // descendant); a freshly created varnode has none, so it never errors.
            if let Err(e) = self.fd.op_set_input(op, vn, i as int4) {
                self.error = Some(e);
                self.emitted.push(op);
                return;
            }
            i += 1;
        }
        crate::kuna_localstackviews::record_native(self.fd, op);
        if self.fd.get_arch().copied_const
            && outvar.is_some()
            && matches!(opc, OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT)
            && vars.len() == 1
            && vars[0].space.as_ref().is_some_and(|s| s.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT)
        {
            if let Some(o) = self.fd.obank_mut().get_mut(op) {
                o.set_additional_flag(crate::op::pcodeop_addlflags::kuna_liftconst);
            }
        }
        self.emitted.push(op);
    }
}

/// (kuna `coverage`) The bytes of every instruction in `fd`'s `visited` map,
/// delay slots included (each entry's size is the step the flow took over it):
/// engine byte offsets in the entry's space, half-open, ascending and joined
/// where they touch. An entry whose first op is an artificial halt (a decode
/// failure, a flow cut, a stub the flow filled in) was never decoded and is left
/// out.
#[allow(clippy::mutable_key_type)]
pub fn decoded_ranges(fd: &Funcdata, visited: &VisitedMap) -> Vec<(u64, u64)> {
    let space = fd.get_address().get_space();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (addr, stat) in visited {
        let Some(size) = u64::try_from(stat.size).ok().filter(|&size| size > 0) else {
            continue;
        };
        let halt = fd
            .obank()
            .find_op(&stat.seqnum)
            .and_then(|op| fd.obank().get(op))
            .is_some_and(|op| op.get_halt_type() != 0);
        let elsewhere = match (addr.get_space(), space) {
            (Some(at), Some(entry)) => !std::rc::Rc::ptr_eq(at, entry),
            (at, entry) => at.is_some() != entry.is_some(),
        };
        if halt || elsewhere {
            continue;
        }
        let (start, end) = (addr.get_offset(), addr.get_offset().saturating_add(size));
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// Free-function `FlowInfo::target` over an explicit `(Funcdata, visited)` pair
/// (C++ `FlowInfo::target`, `flow.cc:117`): map a flow address to the op
/// starting its instruction's basic block, following no-p-code fall-thru.  Used
/// by `switchOverJumpTables` after the FlowInfo's `data` has been moved out.
#[allow(clippy::mutable_key_type)]
pub fn target_in(
    fd: &Funcdata,
    visited: &VisitedMap,
    addr: &Address,
) -> KunaResult<OpId> {
    let mut cur = addr.clone();
    while let Some(stat) = visited.get(&cur) {
        if !stat.seqnum.get_addr().is_invalid() {
            if let Some(retop) = fd.obank().find_op(&stat.seqnum) {
                return Ok(retop);
            }
            break;
        }
        cur = &cur + stat.size as i64;
    }
    Err(KunaError::lowlevel(format!(
        "Could not find op at target address: {addr:?}"
    )))
}

/// Build the basic blocks of a jump-table-recovery partial clone (the
/// `partialflow.generateBlocks()` half of C++ `Funcdata::truncatedFlow`).
///
/// The partial's ops were cloned by `Funcdata::truncated_flow_clone`; this builds
/// a [`FlowInfo`] over it seeded with the source flow's `visited` and runs
/// `generate_blocks` (fillinBranchStubs / collectEdges / splitBasic /
/// connectBasic).  `env` is the same [`FlowEnvironment`] the source flow used
/// (only the `translate`/`resolve_typeop` surface is touched, never to lift —
/// `generate_blocks` reads no env method).
#[allow(clippy::mutable_key_type)]
pub fn build_partial_blocks<E: FlowEnvironment>(
    partial: &mut Funcdata,
    env: &E,
    visited: &VisitedMap,
) -> KunaResult<()> {
    // Move the partial's data into a FlowInfo, build blocks, move it back.
    let placeholder = Funcdata::new_placeholder_like(partial)?;
    let data = std::mem::replace(partial, placeholder);
    let mut flow = FlowInfo::new_seeded(data, env, visited.clone());
    // partialflow.clearFlags(~possible_unreachable) — only possible_unreachable
    // survives; the partial flow has no error flags to clear here.
    let res = flow.generate_blocks();
    *partial = flow.data;
    res?;
    partial.set_flag_raw(crate::funcdata::funcdata_flags::blocks_generated);
    Ok(())
}
