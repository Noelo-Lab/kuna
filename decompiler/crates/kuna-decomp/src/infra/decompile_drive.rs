//! End-to-end flow following, action scheduling, and C emission.
//!
//! This connects the architecture's flow environment, restartable action tree,
//! and printer, following upstream `IfcDecompile` and `IfcPrintC`.

mod kuna_varrefs;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::int4;

use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionContext};
use crate::architecture::Architecture;
use crate::flow::{FlowEnvironment, FlowInfo};
use crate::funcdata::{funcdata_flags, Funcdata};
use crate::context::{HighVariableId, OpId, TypeOp};
use crate::p6_variables::kuna_storereach::{next_guard, StoreGuard, UNGUARDED};

use kuna_sleigh::translate::Translate;
use kuna_sleigh::loadimage::ImageBytes;

/// Which surface a decompile drive serves.
///
/// Only the single-function drive lacks a callee-first order behind it, so only
/// it bootstraps its direct callees' stated parameter types.  Batch surfaces
/// already own that order (or deliberately do not build it) and must keep their
/// documented schedule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DrivePurpose {
    #[default]
    Batch,
    SingleFunction,
}

/// Can an instruction at `addr` be read? A loader borrowed elsewhere says yes.
fn code_bytes_mapped(arch: &Architecture, addr: &Address) -> bool {
    // (kuna deobf) A recovered body's instruction has no bytes but is lifted.
    if arch.translate().as_sleigh().and_then(|s| s.pcode_overlay()).is_some_and(|ov| ov.contains(addr)) {
        return true;
    }
    let loader_rc = arch.translate().loader_rc();
    let Ok(mut loader) = loader_rc.try_borrow_mut() else {
        return true;
    };
    loader.load_fill(&mut [0u8; 1], addr).is_ok()
}

/// A [`FlowEnvironment`] backed by a borrowed [`Architecture`] — the real
/// engine-backed shape the C++ `FlowInfo` uses (`glb->translate` for the
/// decoder, `glb->inst[opc]` for the op-property resolution).
///
/// The override / user-op tables default to "none" (the W4 surfaces the
/// `FlowInfo` trait already defaults); the architecture-owned `inst` table
/// drives `resolve_typeop` so the built ops carry the correct
/// branch/call/coderef/marker property flags.
struct ArchFlowEnv {
    mapped_image: Option<Arc<dyn ImageBytes>>,
    ppc32_lr: Option<crate::kuna_ppc32lrflow::Key>,
    /// (kuna `calltrampoline` / `callpopret`) Memo of both return-address-
    /// discarding probes, keyed by direct-call target.  Both inspect the same
    /// bounded raw decode, so sharing the verdict also keeps the second probe
    /// from doubling `getPcode` traffic in ghidra mode.
    return_discard_memo:
        std::cell::RefCell<std::collections::HashMap<(i32, u64), (bool, bool)>>,
    /// Raw pointer to the architecture (read-only use: `translate` / `resolve_
    /// typeop` / `query_call`).  A raw pointer (rather than `&Architecture`) lets
    /// the jump-table recovery hold `&mut Architecture` for the action sub-
    /// pipeline (`allacts`) concurrently: the env's reads (`translate`/`inst`/
    /// `symboltab`) never alias the `allacts` mutation, so the access is sound.
    arch: *const Architecture,
}

impl ArchFlowEnv {
    #[inline]
    fn arch(&self) -> &Architecture {
        // SAFETY: the pointer is created from a live `&mut Architecture` in
        // `build_and_follow_flow` and used only for non-aliasing read methods
        // (`translate`/`resolve_typeop`/`query_call`) for the duration of the
        // flow-follow; the architecture outlives the env.
        unsafe { &*self.arch }
    }
}

impl FlowEnvironment for ArchFlowEnv {
    fn keeps_loops(&self, entry: &Address) -> bool {
        self.arch().kuna_carmel_queues.as_ref().is_none_or(|queues| queues.owns_blocks(entry.get_offset()))
    }

    fn defers_return_classification(&self, fd: &Funcdata, op: crate::context::OpId) -> bool {
        self.ppc32_lr.is_some_and(|lr| crate::kuna_ppc32lrflow::is_lr_return(fd, op, lr))
    }

    fn octeon_saved_pcs(&self, site: &Address) -> Option<[kuna_base::space::VarnodeStorage; 2]> {
        // The remote front end identifies its language by a session number.
        self.arch().userops.get_op_by_name(b"octeon_sync")?;
        let translate = self.arch().translate();
        let loader = translate.loader_rc();
        let mut image = loader.try_borrow_mut().ok()?;
        let mut word = [0; 4];
        let saved = image.read_window();
        let read = image.load_fill(&mut word, site);
        if let Some(window) = saved { image.restore_read_window(window); }
        read.ok()?;
        if !matches!(u32::from_be_bytes(word), 0x4200_0018 | 0x4200_0058) {
            return None;
        }
        drop(image);
        Some([translate.get_register("EPC").ok()?, translate.get_register("ErrorEPC").ok()?])
    }

    fn octeon_resume_span(&self, entry: &Address) -> Option<u32> {
        let translate = self.arch().translate();
        let loader = translate.loader_rc();
        let window = loader.try_borrow().ok()?.read_window();
        let _context = translate.decode_context_scope();
        let mut collector = RawOpCollector { ops: Vec::new(), ended: false };
        let space = entry.get_space()?;
        let span = octeon_block_span(entry.get_offset(), |offset| {
            collector.ops.clear();
            let at = Address::new(space.clone(), offset);
            let step = translate.one_instruction(&mut collector, &at).ok()?;
            let transfer = collector.ops.iter().any(|op| match op.code {
                OpCode::CPUI_RETURN | OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALLIND | OpCode::CPUI_CALL => true,
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => op.ins.first().is_some_and(|to| {
                    // A delayed jump may target the instruction just after its slot.
                    // A four-byte MOVZ can only skip to its own fall-through here.
                    to.space.as_ref().is_some_and(|dest| dest.get_index() == space.get_index())
                        && (step == 8 || Some(to.offset) != offset.checked_add(step as u64))
                }),
                _ => false,
            });
            Some((step, collector.ops.len(), transfer))
        });
        if let Some(saved) = window { loader.borrow_mut().restore_read_window(saved); }
        span
    }

    fn is_isa_mode_switch(&self, index: u64) -> bool {
        self.arch()
            .userops
            .get_op(index as u32)
            .is_some_and(|op| crate::kuna_returnbranch::names_isa_mode_switch(op.get_name()))
    }

    fn mapped_flow_image(&self) -> Option<&dyn ImageBytes> {
        self.mapped_image.as_deref()
    }
    fn translate(&self) -> &dyn Translate {
        self.arch().translate()
    }
    fn callee_flow(&self, entry: &Address, instructions: u32) -> Option<FlowInfo<'_, Self>> {
        use crate::flow::flow_flags as flags;
        self.raw_flow(entry, instructions, flags::error_toomanyinstructions | flags::error_unimplemented
            | flags::error_outofbounds | flags::error_reinterpreted)
    }
    fn arm_decode_mode(&self, addr: &Address) -> Option<crate::kuna_armflowcontext::ArmDecodeMode> {
        self.arch().with_context_db(|db| {
            let var = db.get_variable(b"TMode").ok()?;
            let word = var.get_word() as usize;
            let mask = var.get_mask() << var.get_shift();
            let (words, _, last) = db.get_context_bounds(addr);
            let value = words.get(word).copied()? & mask;
            Some(crate::kuna_armflowcontext::ArmDecodeMode { word, mask, value, last })
        })
    }
    fn preserve_arm_decode_mode(
        &self, addr: &Address, mode: crate::kuna_armflowcontext::ArmDecodeMode, entry: bool,
    ) {
        self.arch().with_context_db_mut(|db| {
            if entry || db.get_context(addr)[mode.word] & mode.mask != mode.value {
                let end_after = |last: u64| {
                    last.min(addr.get_space().unwrap().get_highest()).checked_add(1)
                        .map(|end| Address::new(Rc::clone(addr.get_space().unwrap()), end))
                        .unwrap_or_default()
                };
                let end = end_after(if entry { addr.get_offset() } else { mode.last });
                let _ = db.set_variable_region(b"TMode", addr, &end, mode.value >> mode.mask.trailing_zeros());
                // No function starts inside an IT block. The state is there when
                // another function's flow ran on into the literal pool before
                // this one, and a word of it decoded as `it`. The block may cover
                // four instructions; an `it` of this function sets its own again.
                if entry {
                    let end = end_after(addr.get_offset().saturating_add(15));
                    let _ = db.set_variable_region(b"condit", addr, &end, 0);
                }
            }
        });
    }
    fn resolve_typeop(&self, opc: OpCode) -> TypeOp {
        self.arch().resolve_typeop(opc)
    }
    /// (kuna) One-byte probe through the load image — the same question
    /// `ConsoleProgram::entry_bytes_mapped` asks, answered here for a branch
    /// target the walk is about to queue.  A loader already borrowed elsewhere
    /// reports `true` (queue it), which is the behaviour that predates the probe.
    fn code_bytes_mapped(&self, addr: &Address) -> bool {
        code_bytes_mapped(self.arch(), addr)
    }
    fn query_call(&self, entry: &Address) -> Option<String> {
        let arch = self.arch();
        // (kuna, Phase 3) ghidra-mode: the callee name comes from the host's
        // getMappedSymbols answer through the lazy RemoteScope (query-through);
        // the live symboltab is empty in that mode.  Standalone: no provider
        // installed, fall through to the symbol table unchanged.
        if let Some(remote) = &arch.remote_scope {
            if let Some(facts) = remote.function_at(entry) {
                // The DISPLAY form: callee tokens print the label when the host
                // sent one (the raw name is the Java-side identity only).
                return Some(facts.display_name);
            }
        }
        // C++ FlowInfo::queryCall -> getScopeLocal()->getParent()->queryFunction(entry):
        // resolve the callee's display name from the symbol table (populated by
        // readLoaderSymbols + the analysis passes at load).  Resolved across scopes
        // so a namespaced (demangled) callee like `foo::Bar::baz` renders its
        // qualified name instead of `sub_<addr>` (C++ queryFunction spans the
        // scope tree; kuna's per-scope maptable otherwise hides it).
        if let Some(name) = arch.symboltab.function_display_name_across_scopes(entry) {
            return Some(name);
        }
        // (kuna `lazyfuncs`) A name-only entry has no `FunctionSymbol`; answering `None`
        // makes flow follow the branch INTO the callee, so the entry set stands in.
        arch.is_lazy_entry(entry.get_offset())
            .then(|| arch.name_function(entry))
    }
    fn query_call_label(&self, entry: &Address) -> Option<String> {
        self.arch().pspec_symbol_at(entry).map(str::to_string)
    }
    fn query_call_definition(&self, entry: &Address) -> Option<Address> {
        crate::p4_calls::kuna_pltlocal::definition(self.arch(), entry)
    }
    fn query_stub_definition(&self, entry: &Address) -> Option<Address> {
        let arch = self.arch();
        (!arch.kuna_gottailcall.rounds).then(|| crate::p4_calls::kuna_pltlocal::bound_definition(arch, entry)).flatten()
    }
    fn query_call_register_model(&self, entry: &Address) -> Option<Rc<crate::fspec::ProtoModel>> {
        crate::p4_calls::kuna_calleereginputs::callee_register_model(self.arch(), entry)
    }
    fn query_call_arg_registers(&self, entry: &Address) -> u8 {
        crate::p4_calls::kuna_calleereginputs::argument_registers(self.arch(), entry)
    }
    fn query_call_extra_pop(&self, entry: &Address) -> Option<int4> {
        crate::p4_calls::kuna_calleepurge::callee_extra_pop(self.arch(), entry)
    }
    fn query_call_return_immediate_pop(&self, entry: &Address) -> Option<int4> {
        if !self.arch().kuna_retpop {
            return crate::p4_calls::kuna_delphiregister::callee_pop(self.arch(), entry);
        }
        crate::p4_calls::kuna_calleepurge::callee_return_pop(self.arch(), entry).map(|pop| pop as int4 + 4)
    }
    fn query_declared_return_immediate_pop(&self, entry: &Address) -> Option<int4> {
        crate::p4_calls::kuna_calleepurge::callee_return_pop(self.arch(), entry).map(|pop| pop as int4 + 4)
    }
    fn query_call_cleanup(&self, entry: &Address, call_at: &Address) -> u32 {
        let delphi = crate::p4_calls::kuna_delphiregister::applies(self.arch());
        if !self.arch().kuna_retpop && !delphi {
            return 0;
        }
        // Delphi frees its locals with pops too (`pop ecx; pop edx`).
        if delphi && crate::p4_calls::kuna_calleepurge::releases_all_it_touches(self.arch(), entry) {
            return 0;
        }
        crate::p4_calls::kuna_calleepurge::call_cleanup(self.arch(), call_at)
    }
    fn query_call_argument_pops(&self, entry: &Address, call_at: &Address) -> std::ops::Range<kuna_base::types::uintb> {
        crate::p4_calls::kuna_delphiregister::argument_pops(self.arch(), entry, call_at)
    }
    fn query_callind_cleanup(&self, call_at: &Address) -> u32 {
        crate::p4_calls::kuna_calleereginputs::callind_cleanup(self.arch(), call_at)
    }
    fn query_call_stack_arg_bytes(
        &self,
        entry: &Address,
        call_at: &Address,
    ) -> Option<crate::p4_calls::kuna_calleepurge::StackArgs> {
        crate::p4_calls::kuna_calleestackargs::callee_stack_arg_bytes(self.arch(), entry, call_at)
    }
    fn query_call_stack_window(&self, entry: &Address, call_at: &Address) -> Option<u32> {
        crate::p4_calls::kuna_calleestackargs::callee_stack_window(self.arch(), entry, call_at)
    }
    fn query_call_return_pop(&self, entry: &Address) -> Option<u32> {
        crate::p4_calls::kuna_calleestackargs::callee_return_pop(self.arch(), entry)
    }
    fn query_call_stack_probe_size(&self, entry: &Address) -> Option<kuna_num::pcoderaw::VarnodeData> {
        let arch = self.arch();
        if !arch.kuna_stack_probes.contains(&entry.get_offset()) {
            return None;
        }
        arch.translate().probe_register("EAX").map(|eax| kuna_sleigh::translate::varnode_data_from_storage(&eax))
    }
    fn query_call_moves_stack(&self, entry: &Address) -> bool {
        crate::p4_calls::kuna_calleestackargs::callee_moves_stack(self.arch(), entry)
    }
    fn query_call_continues(&self, entry: &Address) -> bool {
        self.arch().remote_scope.is_some() && crate::p4_calls::kuna_calleepurge::pushes_continuation(self.arch(), entry)
    }
    fn query_call_no_return(&self, entry: &Address) -> bool {
        crate::p4_calls::kuna_calleenoreturn::is_no_return(self.arch(), entry)
    }
    fn terminal_call_site(&self, site: &Address) -> bool {
        self.arch().error_noreturn_callsites.binary_search(&site.get_offset()).is_ok()
    }
    fn query_call_no_return_at(&self, entry: &Address, call: &Address, fallthrough: &Address) -> bool {
        crate::p4_calls::kuna_calleenoreturn::is_proxy_no_return_at(self.arch(), entry, call, fallthrough)
    }

    fn funcbound_flow_enabled(&self) -> bool {
        // (kuna funcboundflow) the Architecture-owned gate (`option funcboundflow`).
        // When on, `flow.rs` truncates a fall-through that reaches a known function
        // entry (via `query_call`) so the next function is not decoded into this one.
        self.arch().funcbound_flow
    }
    fn raw_ppc32(&self) -> Option<&crate::kuna_funcboundflow::RawPpc32> {
        self.arch().raw_ppc32.as_ref()
    }
    fn funcbound_entry_is_unconditional_return(&self, entry: &Address) -> bool {
        // Decode exactly the candidate entry instruction out of band.  The
        // probe builds no Funcdata IR and a failure is conservative (the caller
        // keeps the boundary).  Match the flow follower's own fall-through
        // classification: the last p-code op must be RETURN and no other
        // control-transfer op may precede it.  BRANCH/BRANCHIND and conditional
        // returns are deliberately excluded because they can still reach more
        // code and consume a neighbouring function.
        decode_raw_run(self.arch(), entry, 1, usize::MAX)
            .map(|ops| {
                crate::kuna_funcboundflow::kuna_is_unconditional_return(
                    ops.into_iter().map(|op| op.code),
                )
            })
            .unwrap_or(false)
    }
    fn funcbound_pool_pad(&self, next: &Address) -> Option<u64> {
        let arch = self.arch();
        if arch.arm_pool_extents.is_empty() {
            return None;
        }
        let code = arch.manage().get_default_code_space()?;
        if next.get_space().map(|s| s.get_index()) != Some(code.get_index()) {
            return None;
        }
        crate::kuna_funcboundflow::kuna_pool_pad(
            &arch.arm_pool_extents,
            |word| crate::kuna_litpoolconst::contains(&arch.litpool_const, word, 4),
            next.get_offset(),
        )
    }
    fn funcbound_padding_run(&self, addr: &Address, len: int4) -> bool {
        // Assemblers zero-fill the alignment before a pool as readily as they
        // emit a nop, and a zero word is no instruction anyone runs.
        let mut fill = vec![0u8; len.max(0) as usize];
        let zeroed = {
            let loader = self.arch().translate().loader_rc();
            loader.try_borrow_mut().is_ok_and(|mut loader| loader.load_fill(&mut fill, addr).is_ok())
                && fill.iter().all(|&byte| byte == 0)
        };
        if zeroed {
            return true;
        }
        let mut at = addr.clone();
        let end = addr.get_offset().wrapping_add(len.max(0) as u64);
        while at.get_offset() < end {
            let Some(ops) = decode_raw_run(self.arch(), &at, 1, usize::MAX) else {
                return false;
            };
            let Some(step) = self.arch().translate().instruction_length(&at).ok().filter(|&s| s > 0) else {
                return false;
            };
            if at.get_offset().wrapping_add(step as u64) > end {
                return false;
            }
            let key = |vn: &kuna_num::pcoderaw::VarnodeData| {
                (vn.space.as_ref().map_or(-1, |s| s.get_index()), vn.offset, vn.size)
            };
            let rows: Vec<(OpCode, Option<(i32, u64, u32)>, Vec<(i32, u64, u32)>)> = ops
                .iter()
                .map(|op| (op.code, op.out.as_ref().map(key), op.ins.iter().map(key).collect()))
                .collect();
            if !crate::kuna_funcboundflow::kuna_is_padding_run(
                rows.iter().map(|(code, out, ins)| (*code, *out, ins.as_slice())),
            ) {
                return false;
            }
            at = &at + step as i64;
        }
        true
    }
    fn overlap_branch_enabled(&self) -> bool {
        // (kuna overlapbranch) the Architecture-owned gate (`option overlapbranch`).
        // When on, `flow.rs` truncates a conditional branch's fall-through whose
        // encoding swallows the branch's own target.
        self.arch().overlap_branch
    }
    fn decode_halt_reports(&self) -> bool {
        true
    }
    fn decode_failure_hint(&self, addr: &Address) -> Option<String> {
        crate::kuna_decodehalt::powerpc_isa_hint(
            self.arch().get_description(), addr.get_offset(), |buffer| {
                let loader = self.arch().translate().loader_rc();
                let Ok(mut loader) = loader.try_borrow_mut() else { return false; };
                loader.load_fill(buffer, addr).is_ok()
            },
        )
    }
    fn query_call_inline(&self, entry: &Address) -> bool {
        // C++ `queryCall` copies the callee proto's `isInline()` flow effect; the
        // flag is set by `option inline <name>` (OptionInline) on the resolved
        // FunctionSymbol.
        self.arch().symboltab.function_is_inline_across_scopes(entry)
    }
    fn query_call_inject_id(&self, entry: &Address) -> int4 {
        // The callee's parked inject id (IfcFixupApply); -1 for none.  In
        // ghidra mode it is the host's `<inject>` on the callee's prototype.
        let arch = self.arch();
        if let Some(remote) = &arch.remote_scope {
            if let Some(facts) = remote.function_at(entry) {
                if facts.inject_id >= 0 {
                    return facts.inject_id;
                }
            }
        }
        arch.symboltab.function_inject_id_across_scopes(entry)
    }
    fn build_inline_funcdata(&self, entry: &Address) -> KunaResult<Option<Funcdata>> {
        // C++ `Funcdata::inlineFlow` builds a fresh FlowInfo over the queried
        // callee Funcdata (after clearAnalysis).  Resolve the callee symbol's
        // name (the C++ `queryFunction(entry)` -> Funcdata), then build a fresh
        // Funcdata at that entry through the engine's `new_funcdata` factory.  No
        // callee symbol -> no inline (the C++ `fd == 0` short-circuit).
        let arch = self.arch();
        let scope = match arch.symboltab.get_global_scope() {
            Some(s) => s,
            None => return Ok(None),
        };
        let sid = match arch.symboltab.find_function(scope, entry) {
            Some(s) => s,
            None => return Ok(None),
        };
        let name = arch.symboltab.symbol(sid).get_display_name().to_string();
        // size 0: unbounded natural extent — inlineFlow sets its own flow range
        // (the full entry-space) before generating ops.
        let fd = arch.new_funcdata(&name, entry.clone(), 0)?;
        Ok(Some(fd))
    }

    /// (kuna `octeoneffects`) Upstream's ll/sc/sync fixups, registered at
    /// bootstrap like `cortexmpriv`'s, replace their Octeon operation only under
    /// `off`.
    fn is_injected_userop(&self, userop_index: kuna_base::types::uintb) -> bool {
        // C++ `glb->userops.getOp(in0)->getType() == UserPcodeOp::injected`.
        //
        // (kuna `cortexmpriv`) The synthesized `isCurrentModePrivileged` fixup is
        // registered at architecture bootstrap, before any `option` line is
        // applied, so this — the only live per-CALLOTHER predicate that sees the
        // applied options — is where the flag gates it. Off, the CALLOTHER is left
        // alone and prints through the ordinary user-op path.
        let arch = self.arch();
        let op = match arch.userops.get_op(userop_index as kuna_base::types::uint4) {
            Some(op) => op,
            None => return false,
        };
        if op.get_type() != crate::userop::userop_type::injected {
            return false;
        }
        // (kuna `syscallregs`) A system call the pass models keeps its user-op.
        if arch.syscall_regs.fires(arch.image_os_userland)
            && crate::kuna_syscallregs::SyscallFamily::from_archid(&arch.archid)
                .is_some_and(|f| f.replaces_fixup() && op.get_name() == f.userop().as_bytes())
        {
            return false;
        }
        if let Some(id) = op.get_inject_id() {
            if arch.octeon_upstream_inject.contains(&(id as int4)) {
                return arch.octeon_effects == crate::kuna_octeoneffects::OcteonEffectsMode::Off;
            }
        }
        if !arch.cortexmpriv {
            if let Some(id) = op.get_inject_id() {
                if crate::kuna_cortexmpriv::is_our_fixup(arch.cortexmpriv_inject, id as int4) {
                    return false;
                }
            }
        }
        true
    }

    fn is_incidental_copy_userop(&self, userop_index: kuna_base::types::uintb) -> bool {
        // C++ `payload->isIncidentalCopy()` for the user-op's injection payload.
        let arch = self.arch();
        let injectid = match arch
            .userops
            .get_op(userop_index as kuna_base::types::uint4)
            .and_then(|op| op.get_inject_id())
        {
            Some(id) => id as int4,
            None => return false,
        };
        arch.pcodeinjectlib.get_payload(injectid).core().is_incidental_copy()
    }

    fn inject_userop(
        &self,
        userop_index: kuna_base::types::uintb,
        context: &mut crate::pcodeinject::InjectContext,
        emit: &mut dyn kuna_sleigh::translate::PcodeEmit,
    ) -> KunaResult<()> {
        // C++ `FlowInfo::injectUserOp`'s emit step.
        let arch = self.arch();
        let injectid = arch
            .userops
            .get_op(userop_index as kuna_base::types::uint4)
            .and_then(|op| op.get_inject_id())
            .ok_or_else(|| KunaError::lowlevel("inject_userop: user-op is not injected"))?
            as int4;
        emit_inject(arch, injectid, context, emit)
    }

    fn inject_call_fixup_payload(
        &self,
        inject_id: int4,
        context: &mut crate::pcodeinject::InjectContext,
        emit: &mut dyn kuna_sleigh::translate::PcodeEmit,
    ) -> KunaResult<()> {
        // C++ `FlowInfo::injectSubFunction`'s emit step.
        let arch = self.arch();
        emit_inject(arch, inject_id, context, emit)
    }

    fn is_incidental_copy_payload(&self, inject_id: int4) -> bool {
        let arch = self.arch();
        arch.pcodeinjectlib.get_payload(inject_id).core().is_incidental_copy()
    }

    fn call_fixup_param_shift(&self, inject_id: int4) -> int4 {
        let arch = self.arch();
        arch.pcodeinjectlib.get_payload(inject_id).core().get_param_shift()
    }

    fn call_fixup_name(&self, inject_id: int4) -> String {
        let arch = self.arch();
        String::from_utf8_lossy(&arch.pcodeinjectlib.base.get_call_fixup_name(inject_id)).into_owned()
    }

    fn build_override_proto(
        &self,
        pieces: &crate::fspec::PrototypePieces,
    ) -> KunaResult<Option<crate::fspec::FuncProto>> {
        // C++ `IfcProtooverride`: `new FuncProto; setInternal(pieces.model,
        // getTypeVoid()); setPieces(pieces)`.  The pieces carry no model
        // back-pointer in the merged tree (// STUB(w6-fspec-2)), so use the default
        // model (the console parses `override prototype` against the default model
        // unless a `__model` was named — not exercised by the corpus).
        let arch = self.arch();
        let model = match arch.default_fp() {
            Some(m) => Rc::clone(m),
            None => return Ok(None),
        };
        let void = arch.types().get_type_void()?;
        let mut proto = crate::fspec::FuncProto::new();
        proto.set_internal(model.clone(), void);
        proto.set_pieces(pieces, Some(model), arch.types(), arch.manage())?;
        // insertProtoOverride marked this an override (locked); `set_pieces` already
        // sets the input/output/model locks.  Flag the override bit so the call
        // spec's `isOverride()` short-circuit (deindirect proto-merge) sees it.
        proto.set_override(true);
        Ok(Some(proto))
    }

    fn is_ppc_pc_capture(&self, fd: &Funcdata, op: crate::context::OpId) -> bool {
        let arch = self.arch();
        if !arch.archid.starts_with("PowerPC:") {
            return false;
        }
        use crate::p2_lift::kuna_ppcpcread::is_pc_capture;
        let entry = fd.get_address().get_offset();
        let bodies = &arch.kuna_ppc32_pc_bodies;
        let symbol = bodies.binary_search_by_key(&entry, |b| b.0).ok()
            .filter(|_| arch.archid.split(':').nth(2) == Some("32"));
        let Some(index) = symbol else {
            return is_pc_capture(fd, op, &arch.archid, &arch.kuna_function_bodies, |dest| {
                self.query_call(dest).is_some()
            });
        };
        let (_, end) = bodies[index];
        if fd.get_size() > 0 && (fd.get_size() as u64) < end - entry {
            return false;
        }
        if arch.kuna_callee_overrides.values().any(|sites| {
            sites.values().any(|target| (entry + 1..end).contains(&target.get_offset()))
        }) {
            return false;
        }
        is_pc_capture(fd, op, &arch.archid, &bodies[index..=index], |dest| {
            // The walk may encounter another PC read in this body.
            // Each anonymous target needs its own sole-caller evidence.
            let addr = dest.get_offset();
            self.query_call(dest).is_some_and(|name| {
                name != arch.name_function(dest)
                    || arch.kuna_ppc32_pc_calls.binary_search_by_key(&addr, |call| call.0).is_err()
            })
        })
    }

    fn pc_read(&self, site: &Address, dest: &Address) -> crate::kuna_pcread::PcRead {
        use crate::kuna_pcread::{inspect, may_read_pc, Facts, PcRead};
        // A known function keeps its call.
        if !may_read_pc(site, dest) || self.query_call(dest).is_some() {
            return PcRead::No;
        }
        let arch = self.arch();
        Facts::for_pass(arch, false).map_or(PcRead::No, |facts| inspect(&facts, arch.translate(), site, dest.get_offset()))
    }

    fn prepare_flow_override(&self, fd: &mut Funcdata, site: &Address, kind: u32) -> KunaResult<()> {
        crate::p2_lift::kuna_ppc32lrflow::align_target(fd, self.arch(), site, kind)
    }

    fn is_v850_indirect_jmp(&self, fd: &Funcdata, op: crate::context::OpId) -> bool {
        // (kuna) GH-8817: wire the ported `kunaIsV850IndirectJmp` predicate.  The
        // gate is `kuna_v850indbranch::applies` (the `v850indirectbranch` flag on
        // a V850 language); the register name is
        // `glb->translate->getRegisterName(spc, off, size)` of op's input-0
        // varnode (None == the C++ empty string, "not a named register").
        let arch = self.arch();
        if !crate::kuna_v850indbranch::applies(arch) {
            return false;
        }
        // Resolve the input-0 register name for the predicate (the predicate
        // re-checks CALLIND / processor-space / null-input, so only the name
        // resolution lives here).
        let regname: Option<String> = (|| {
            let opref = fd.obank().get(op)?;
            let vn = opref.get_in(0)?;
            let vnref = fd.vbank().get(vn)?;
            let space = vnref.get_space();
            let off = vnref.get_offset();
            let size = vnref.get_size();
            let name = arch.translate().get_register_name(space, off, size);
            if name.is_empty() {
                None
            } else {
                Some(name)
            }
        })();
        crate::kuna_v850indbranch::kuna_is_v850_indirect_jmp(fd, op, true, regname.as_deref())
    }

    fn sparc_struct_ret_trap_producer(&self, fd: &Funcdata, op: crate::context::OpId) -> Option<crate::context::OpId> {
        // (kuna) GH-6882: wire the ported `kunaIsSparcStructRetTrap` predicate.
        // The gate is the architecture-owned `sparc_struct_return` flag (`option
        // sparcstructret on|off`, default on; the user-op exists only on SPARC); the
        // user-op name resolution is `glb->userops.getOp(id)->getName()` (None ==
        // the C++ null `UserPcodeOp *`).
        let arch = self.arch();
        if !arch.sparc_struct_return {
            // Fast-path the default-off gate without touching the IR (matches the
            // predicate's leading `if (!gate) return false`).
            return None;
        }
        crate::kuna_sparcstructret::kuna_sparc_struct_ret_trap_producer(
            fd,
            op,
            arch.sparc_struct_return,
            |id| {
                arch.userops
                    .get_op(id)
                    .map(|uo| String::from_utf8_lossy(uo.get_name()).into_owned())
            },
        )
    }

    fn stated_jump_targets(&self, site: &Address) -> Option<&crate::jumptable::StatedJump> {
        self.arch().stated_jump_targets.get(site)
    }

    fn pushed_jumps(
        &self,
        entry: &Address,
        cases: &crate::kuna_pushedjump::Cases,
        budget: &mut usize,
    ) -> crate::kuna_pushedjump::PushedJumps {
        crate::kuna_pushedjump::of_function(self.arch(), entry, cases, budget)
    }

    fn leaves_block(&self, entry: &Address, jump: &Address) -> Option<u64> {
        crate::kuna_pushedjump::leaves_block(self.arch(), entry, jump)
    }

    fn stated_callee_site(&self, fd: &Funcdata, site: &Address) -> bool {
        crate::kuna_calleeoverride::is_stated(self.arch(), fd, site)
    }
    fn msvc_import_slot(&self, fd: &Funcdata, op: crate::context::OpId) -> Option<Address> {
        let locked = &self.arch().msvcsig_import_slots;
        if locked.is_empty() {
            return None;
        }
        crate::kuna_msvcimportcall::locked_import_slot(fd, op, locked)
    }
    fn noreturn_import_slot(&self, fd: &Funcdata, op: crate::context::OpId) -> Option<Address> {
        let slots = &self.arch().noreturn_import_slots;
        if slots.is_empty() {
            return None;
        }
        crate::kuna_msvcimportcall::noreturn_import_slot(fd, op, slots)
    }
    fn msvc_locked_entry(&self, entry: &Address) -> bool {
        let locked = &self.arch().msvcsig_import_slots;
        !locked.is_empty()
            && entry
                .get_space()
                .is_some_and(|space| locked.contains(&(space.get_index(), entry.get_offset())))
    }
    fn is_fastfail_callind(&self, fd: &Funcdata, op: crate::context::OpId) -> bool {
        // (kuna `fastfailnoreturn`) wire the `int 0x29` predicate.  The gate is
        // the compiler-spec component of the resolved language id — `int 0x29` is
        // `__fastfail` by Windows convention alone.  The user-op name resolution
        // is `glb->userops.getOp(id)->getName()`.
        let arch = self.arch();
        if !crate::kuna_fastfailnoreturn::archid_is_windows(arch.get_description()) {
            return false;
        }
        crate::kuna_fastfailnoreturn::is_fastfail_callind(fd, op, |id| {
            arch.userops.get_op(id).map(|uo| String::from_utf8_lossy(uo.get_name()).into_owned())
        })
    }

    fn is_dos_exit_callind(&self, fd: &Funcdata, op: crate::context::OpId) -> bool {
        let sites = &self.arch().dos_exit_sites;
        !sites.is_empty()
            && fd
                .obank()
                .get(op)
                .is_some_and(|o| sites.binary_search(&o.get_addr().get_offset()).is_ok())
    }

    fn int3_pad_site(
        &self,
        fd: &Funcdata,
        op: crate::context::OpId,
    ) -> Option<crate::kuna_int3pad::Int3PadSite> {
        // (kuna `int3pad`) wire the decoded-`int3` predicate.  The gate is the
        // architecture-owned `int3_pad` mode (`option int3pad off|warn|halt`,
        // default `warn`); the shape and user-op name resolution are
        // `fastfailnoreturn`'s, read for vector 3.  No language gate: the shape
        // itself is x86's, so no other processor reaches the match.
        let arch = self.arch();
        if !arch.int3_pad.warns() {
            // Fast-path the gate without touching the IR.
            return None;
        }
        if !crate::kuna_int3pad::is_int3_callind(fd, op, |id| {
            arch.userops.get_op(id).map(|uo| String::from_utf8_lossy(uo.get_name()).into_owned())
        }) {
            return None;
        }
        let addr = fd.obank().get(op)?.get_addr().clone();
        Some(crate::kuna_int3pad::Int3PadSite {
            run: crate::kuna_int3pad::pad_run_length(fd, &addr),
            halt: arch.int3_pad.halts(),
        })
    }

    /// (kuna `brktrap`) Only the AArch64 specs define the `SoftwareBreakpoint`
    /// user-op, so every other language returns at the index lookup.
    fn brk_trap(&self, fd: &Funcdata, op: crate::context::OpId) -> Option<crate::kuna_brktrap::BrkTrap> {
        let arch = self.arch();
        let breakpoint = arch.userops.get_op_by_name(crate::kuna_ptrauthtrap::BREAKPOINT_USEROP)?;
        let (callother, imm) = crate::kuna_brktrap::brk_site(fd, op, breakpoint.get_index() as u32)?;
        if !crate::kuna_brktrap::is_compiler_trap_immediate(imm) {
            return None;
        }
        let code = crate::kuna_brktrap::code_register(imm).and_then(|name| arch.get_register_varnode(name).ok());
        Some(crate::kuna_brktrap::BrkTrap { callother, code })
    }

    /// (kuna `udtrap`) Only the x86 specs define the `invalidInstructionException`
    /// user-op, so every other language returns at the index lookup.
    fn is_ud_trap(&self, fd: &Funcdata, op: crate::context::OpId) -> bool {
        self.arch()
            .userops
            .get_op_by_name(crate::kuna_kernelbug::INVALID_INSTRUCTION_USEROP)
            .is_some_and(|invalid| crate::kuna_udtrap::is_ud_trap_branchind(fd, op, invalid.get_index() as u32))
    }

    /// (kuna `kernelbug`) Empty on every image without a `__bug_table`, so the
    /// address lookup is the only cost; the user-op indices are resolved by name
    /// (`invalidInstructionException` on x86, `SoftwareBreakpoint` on AArch64).
    fn kernel_bug_site(
        &self,
        fd: &Funcdata,
        op: crate::context::OpId,
    ) -> Option<(crate::context::OpId, crate::kuna_kernelbug::KernelBugSite)> {
        let arch = self.arch();
        if arch.kernel_bug_sites.is_empty() {
            return None;
        }
        let addr = fd.obank().get(op)?.get_addr().get_offset();
        let site = crate::kuna_kernelbug::site_at(&arch.kernel_bug_sites, addr)?.clone();
        let index = |name| arch.userops.get_op_by_name(name).map(|u| u.get_index() as u32);
        let invalid = index(crate::kuna_kernelbug::INVALID_INSTRUCTION_USEROP);
        let breakpoint = index(crate::kuna_ptrauthtrap::BREAKPOINT_USEROP);
        let callother = crate::kuna_kernelbug::site_producer(fd, op, invalid, breakpoint)?;
        Some((callother, site))
    }

    fn is_tail_call_branch(
        &self,
        fd: &Funcdata,
        op: crate::context::OpId,
        dest: &Address,
    ) -> bool {
        // (kuna) tee-O2 tail-jump: wire the ported `kuna_is_tail_call_branch`
        // predicate.  The gate is the architecture-owned `tail_call_jumps` flag
        // (`option tailcalljump on|off`, default-off opt-in / default-pipeline
        // byte-identical — default-on regresses 2 datatests, Long double #1/#2).
        // The callee resolution is `query_call(dest).is_some()` (is `dest` a known
        // function entry, incl. a PLT thunk?) and the self-entry check is
        // `dest == fd.getAddress()`.
        let arch = self.arch();
        if !arch.tail_call_jumps {
            // Fast-path the default-off gate without touching the IR.
            return false;
        }
        let dest_is_known_function = self.query_call(dest).is_some();
        let dest_is_self = dest == fd.get_address();
        crate::kuna_tailcalljump::kuna_is_tail_call_branch(
            fd,
            op,
            arch.tail_call_jumps,
            dest_is_known_function,
            dest_is_self,
            || self.is_import_stub(dest),
        )
    }

    fn is_import_stub(&self, dest: &Address) -> bool {
        let arch = self.arch();
        if !arch.tail_call_jumps {
            return false;
        }
        let Some(memory) = arch.manage().get_default_data_space() else {
            return false;
        };
        self.query_call(dest).is_some()
            && decode_raw_run(arch, dest, 2, 8)
                .is_some_and(|ops| crate::kuna_tailcalljump::kuna_is_import_stub(&ops, memory.get_index()))
    }

    fn is_tail_call_table(
        &self,
        fd: &Funcdata,
        op: crate::context::OpId,
        dest: &Address,
        dest_outside_extent: bool,
    ) -> bool {
        let glb = fd.get_arch();
        let arch = self.arch();
        let tail_call = crate::kuna_tailcalljump::kuna_is_tail_call_table(
            fd,
            op,
            arch.tail_call_tables,
            self.query_call(dest).is_some(),
            dest == fd.get_address(),
            dest_outside_extent,
            || {
                if crate::kuna_gottailcall::callable(arch, fd, dest)
                    || !self.mapped_flow_image().map_or_else(
                        || self.code_bytes_mapped(dest),
                        |image| crate::kuna_mappedflowboundary::mapped_start(image, dest),
                    )
                {
                    return true;
                }
                use crate::kuna_tailcalljump::{
                    output_stated_by_pieces, stated_by_pieces, stated_by_proto,
                };
                let own = fd.get_address();
                let stated = stated_by_proto(glb.query_callee_proto(dest).as_deref())
                    .or_else(|| stated_by_pieces(glb.callee_proto_pieces(dest).as_ref()));
                let own_output_stated =
                    output_stated_by_pieces(glb.callee_proto_pieces(own).as_ref())
                        || glb.query_callee_proto(own).is_some_and(|p| p.is_output_locked());
                crate::kuna_tailcalljump::tail_call_states_the_body(stated, own_output_stated)
            },
        );
        if !tail_call {
            crate::kuna_gottailcall::followed(arch, fd, dest);
        }
        tail_call
    }

    fn is_return_discarding_trampoline(&self, dest: &Address) -> bool {
        self.return_discard_verdicts(dest).1
    }

    fn pops_return_address(&self, dest: &Address) -> bool {
        self.return_discard_verdicts(dest).0
    }

    fn is_frame_teardown_tail_call(
        &self,
        fd: &Funcdata,
        op: crate::context::OpId,
        dest: &Address,
    ) -> bool {
        // (kuna `tailcallframe`) The gate is the architecture-owned
        // `tail_call_frame` flag; the predicate needs the stack-pointer register
        // location, which is the stack space's own base register
        // (`getStackSpace()->getSpacebaseFull(0)`).  A compiler spec with no
        // `<stackpointer>` has no stack space, and the rule declines.
        let arch = self.arch();
        if !arch.tail_call_frame {
            // Fast-path the gate without touching the IR.
            return false;
        }
        let sp = arch
            .manage()
            .get_stack_space()
            .and_then(|spc| spc.get_spacebase_full(0).ok());
        crate::kuna_tailcallframe::kuna_is_frame_teardown_tail_call(
            fd,
            op,
            arch.tail_call_frame,
            fd.get_address(),
            dest,
            sp.as_ref(),
        )
    }
}

impl ArchFlowEnv {
    /// The raw flow of the function at `entry`, unless it has what the `refused` flags name.
    fn raw_flow(&self, entry: &Address, instructions: u32, refused: u32) -> Option<FlowInfo<'_, Self>> {
        // Isolate a raw, bounded callee. Do not run the action pipeline,
        // publish another flow graph, or change the caller's flow options.
        let arch = self.arch();
        let _load = arch.load_scope();
        let _context = arch.translate().decode_context_scope();
        let mut marks = None;
        loop {
            let mut data = arch.new_funcdata("leaf", entry.clone(), 0).ok()?;
            if arch.kuna_loop_callee_owners.contains(entry) {
                crate::kuna_calleeoverride::seed(arch, &mut data);
            }
            data.kuna_late_marks = marks;
            let known = crate::flow::kuna_latemarks::watch(arch, &mut data);
            let mut flow = FlowInfo::new(data, self);
            flow.set_flags(refused);
            flow.set_maximum_instructions(arch.max_instructions.min(instructions));
            flow.generate_ops().ok()?;
            if !crate::flow::kuna_latemarks::grown(&flow.data, known) { return Some(flow); }
            marks = flow.data.kuna_late_marks.take();
        }
    }

    /// (kuna `calltrampoline` / `callpopret`) Classify both shapes from one
    /// bounded decode.  Tuple order is `(callpopret, calltrampoline)`.
    fn return_discard_verdicts(&self, dest: &Address) -> (bool, bool) {
        let key = dest.get_space().map(|sp| (sp.get_index(), dest.get_offset()));
        if let Some(k) = key {
            if let Some(hit) = self.return_discard_memo.borrow().get(&k) {
                return *hit;
            }
        }
        let arch = self.arch();
        let Some(sp) =
            arch.manage().get_stack_space().and_then(|spc| spc.get_spacebase_full(0).ok())
        else {
            return (false, false);
        };
        let Some(ops) = decode_raw_run(
            arch,
            dest,
            crate::kuna_calltrampoline::KUNA_TRAMPOLINE_MAX_INSTRS,
            crate::kuna_calltrampoline::KUNA_TRAMPOLINE_MAX_OPS,
        ) else {
            return (false, false);
        };
        let popret = crate::kuna_callpopret::kuna_call_pops_return_address(&ops, &sp);
        let trampoline = crate::kuna_calltrampoline::kuna_trampoline_branch_target(&ops, &sp)
            .and_then(|target| {
                let space = target.space.as_ref()?;
                let re_entry = Address::new(std::rc::Rc::clone(space), target.offset);
                Some(self.query_call(&re_entry).is_none())
            })
            .unwrap_or(false);
        let verdict = (popret, trampoline);
        if let Some(k) = key {
            self.return_discard_memo.borrow_mut().insert(k, verdict);
        }
        verdict
    }
}

/// Count complete fixed-width Octeon instructions and folded delay slots.
fn octeon_block_span(entry: u64, mut decode: impl FnMut(u64) -> Option<(i32, usize, bool)>) -> Option<u32> {
    let mut bytes = 0;
    let mut remaining_ops = 256_usize;
    for _ in 0..64 {
        let (step, ops, transfer) = decode(entry.checked_add(u64::from(bytes))?)?;
        if !matches!(step, 4 | 8) { return None; }
        remaining_ops = remaining_ops.checked_sub(ops)?;
        bytes += step as u32;
        if transfer { return Some(bytes); }
    }
    None
}

#[cfg(test)]
mod octeon_span_tests {
    use super::octeon_block_span;

    #[test]
    fn validates_the_final_instruction_before_accepting_a_transfer() {
        for (step, ops, expected) in [(4, 255, Some(8)), (8, 255, Some(12)), (8, 256, None), (0, 1, None), (12, 1, None)] {
            assert_eq!(octeon_block_span(0x1000, |at| Some(if at == 0x1000 {
                (4, 1, false)
            } else {
                (step, ops, true)
            })), expected);
        }
        assert_eq!(octeon_block_span(0, |at| Some((4, 1, at == 63 * 4))), Some(256));
        assert_eq!(octeon_block_span(0, |_| Some((4, 1, false))), None);
    }
}

/// Collects the raw p-code of an out-of-band decode into a flat list.
///
/// The [`FlowEmit`](crate::flow) emitter builds `Funcdata` IR; the trampoline
/// probe must not, because it runs *before* the flow follower has decided
/// whether the callee's bytes belong to the function at all.
struct RawOpCollector {
    ops: Vec<crate::kuna_calltrampoline::RawOp>,
    /// Set once a control-transfer op has been seen, so the caller stops
    /// decoding instead of walking on past the fragment's `jmp`.
    ended: bool,
}

impl kuna_sleigh::translate::PcodeEmit for RawOpCollector {
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        outvar: Option<&kuna_num::pcoderaw::VarnodeData>,
        vars: &[kuna_num::pcoderaw::VarnodeData],
    ) {
        if matches!(
            opc,
            OpCode::CPUI_BRANCH
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND
                | OpCode::CPUI_CALL
                | OpCode::CPUI_CALLIND
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_RETURN
        ) {
            self.ended = true;
        }
        self.ops.push(crate::kuna_calltrampoline::RawOp {
            code: opc,
            out: outvar.cloned(),
            ins: vars.to_vec(),
        });
    }
}

/// (kuna `calltrampoline`) Decode the straight-line run starting at `entry`
/// into raw p-code, stopping at the first control-transfer op or at the module's
/// instruction/op budget.
///
/// A decode failure ends the run rather than propagating: this is a *probe* at
/// an address the flow follower has not committed to, and an address whose bytes
/// do not disassemble is simply not a trampoline.
fn decode_raw_run(
    arch: &Architecture,
    entry: &Address,
    max_instrs: usize,
    max_ops: usize,
) -> Option<Vec<crate::kuna_calltrampoline::RawOp>> {
    let translate = arch.translate();
    let _context = translate.decode_context_scope();
    let mut collector = RawOpCollector { ops: Vec::new(), ended: false };
    let mut at = entry.clone();
    for _ in 0..max_instrs {
        let step = translate.one_instruction(&mut collector, &at).ok()?;
        if collector.ended || collector.ops.len() > max_ops {
            break;
        }
        if step <= 0 {
            return None;
        }
        at = &at + step as i64;
    }
    Some(collector.ops)
}

/// Build a [`Funcdata`] for the function `name` at `entry` and follow its flow,
/// returning the IR-populated `Funcdata` (C++ `Funcdata` construction +
/// `Funcdata::followFlow`).
///
/// The Funcdata is built through [`Architecture::new_funcdata`] (the W3 boot
/// boundary: it carries the IR-boundary address-space slice + the analysis
/// unique-start).  Flow following runs the real [`FlowInfo`] against an
/// [`ArchFlowEnv`]; on success the `processing_started` flag is set so the
/// printer's `isProcStarted` gate (and the pipeline's resume bookkeeping) see a
/// started function.
#[allow(clippy::mutable_key_type)]
pub fn build_and_follow_flow(
    arch: &mut Architecture,
    name: &str,
    entry: Address,
    size: int4,
) -> KunaResult<Funcdata> {
    build_and_follow_flow_with_override(arch, name, entry, size, &[])
}

/// Like [`build_and_follow_flow`], but seeds the fresh `Funcdata`'s per-function
/// flow-`Override` (C++ `data.getOverride()`) before flow follows — so the console
/// `override flow <addr> <type>` command (which sets the override on the function
/// before `decompile` rebuilds the IR) takes effect at flow time
/// (`FlowInfo::process` reads `hasFlowOverride`/`getFlowOverride` then
/// `Funcdata::overrideFlow`).
///
/// `flow_overrides` are the `(address, flow_type)` facts the console stashed; they
/// are re-inserted into the fresh Funcdata's `localoverride` (the C++ override is
/// kept on the reused Funcdata, but the kuna console rebuilds the IR — see the
/// `pending_prototypes`/`mapped_symbols` re-seed precedent).
///
/// Takes `&mut Architecture` because the jump-table recovery pipeline (below)
/// holds a `*mut Architecture` to drive the `allacts` sub-pipeline concurrently
/// with the env's read-only `*const Architecture` (see [`ArchFlowEnv`]).
#[allow(clippy::mutable_key_type)]
pub fn build_and_follow_flow_with_override(
    arch: &mut Architecture,
    name: &str,
    entry: Address,
    size: int4,
    flow_overrides: &[(Address, kuna_base::types::uint4)],
) -> KunaResult<Funcdata> {
    build_and_follow_flow_with_override_and_protos(arch, name, entry, size, flow_overrides, &[])
}

/// (kuna decompile-all watchdog) [`build_and_follow_flow_with_override`] for a
/// follow made outside a drive (the console's `load function` / `load addr`),
/// under the budget and memory limit a drive of `arch` would arm: a follow
/// still running when either runs out fails with the budget error instead of
/// leaving a truncated IR for the drive to adopt. The follow includes every
/// jump-table recovery, whose sub-pipeline is the costliest part of a huge
/// function. With neither armed it is the plain follow. The returned IR
/// carries how long the follow took ([`Funcdata::flow_spent`]), which the drive
/// that adopts it charges to its own budget.
pub fn build_and_follow_flow_within_budget(
    arch: &mut Architecture,
    name: &str,
    entry: Address,
    size: int4,
    flow_overrides: &[(Address, kuna_base::types::uint4)],
) -> KunaResult<Funcdata> {
    let started = std::time::Instant::now();
    let uncharged = FN_UNCHARGED.with(std::cell::Cell::get);
    let mut fd = within_flow_budget(arch, |arch| {
        build_and_follow_flow_with_override(arch, name, entry, size, flow_overrides)
    })?;
    let uncharged = FN_UNCHARGED.with(std::cell::Cell::get).saturating_sub(uncharged);
    fd.set_flow_spent(started.elapsed().saturating_sub(uncharged));
    Ok(fd)
}

/// (kuna decompile-all watchdog) Did `error` stop a drive at its budget or
/// memory limit ([`budget_error`])?
pub fn is_budget_stop(error: &KunaError) -> bool {
    let text = error.explain();
    text.starts_with(BUDGET_EXCEEDED) || text.starts_with(MEMORY_EXCEEDED)
}

/// (kuna decompile-all watchdog) The un-decompiled `Funcdata` a console keeps
/// for printing the shell of a function whose drive [`is_budget_stop`]ped,
/// built without following its flow again: the budget that would bound the
/// follow is spent, and the shell prints nothing the follow adds.
pub fn budget_stop_shell(arch: &Architecture, name: &str, entry: Address, size: int4) -> KunaResult<Funcdata> {
    let mut fd = arch.new_funcdata(name, entry, size)?;
    fd.set_flag_raw(funcdata_flags::processing_started);
    Ok(fd)
}

/// The caller-local PPC32 import calls `ppc32picimports on` proves for one entry.
/// One unpublished flow under the drive budget: the proof is read off the flow a
/// decompile would discard, so the replacement flow is never built.
pub fn ppc32_pic_call_bindings(
    arch: &mut Architecture,
    name: &str,
    entry: Address,
    size: int4,
) -> KunaResult<Vec<crate::kuna_ppc32piccalls::CallBinding>> {
    within_flow_budget(arch, |arch| {
        crate::kuna_armfloatreturn::park_float_library_prototypes(arch);
        let fd = arch.new_funcdata(name, entry, size)?;
        let data = generate_flow(arch, fd, None, None)?;
        Ok(crate::kuna_ppc32piccalls::prove(&data, arch).into_values().collect())
    })
}

/// Run `follow` under the budget and memory limit a drive of `arch` would arm.
fn within_flow_budget<T>(
    arch: &mut Architecture,
    follow: impl FnOnce(&mut Architecture) -> KunaResult<T>,
) -> KunaResult<T> {
    let memory = arch.kuna_drive_publishes().then(crate::kuna_fnmemory::Armed::enter);
    let horizon = match fn_budget(arch) {
        Some(budget) => budget,
        None if memory.as_ref().is_some_and(|guard| guard.is_armed()) => MEMORY_ONLY_HORIZON,
        None => return follow(arch),
    };
    let outer = arch.kuna_fn_deadline.replace(std::time::Instant::now() + horizon);
    let result = {
        let _deadline_scope = DeadlineScope::enter(arch.kuna_fn_deadline);
        let followed = follow(arch);
        deadline_passed_in("flow following");
        budget_error(arch).map_or(followed, Err)
    };
    arch.kuna_fn_deadline = outer;
    result
}

/// Like [`build_and_follow_flow_with_override`], but also re-seeds the
/// `override prototype <addr> <decl>` facts onto the fresh `Funcdata`'s
/// `localoverride` (the proto-override store) before flow follows, so
/// `FlowInfo::build_call_specs` applies them (`Override::applyPrototype`).  The
/// override survives the deindirect-driven `clear()` + re-flow, so a prototype
/// forced onto an injected CALLIND (the `injectoverride` corpus case) takes
/// effect on the restart re-flow.
#[allow(clippy::mutable_key_type)]
pub fn build_and_follow_flow_with_override_and_protos(
    arch: &mut Architecture,
    name: &str,
    entry: Address,
    size: int4,
    flow_overrides: &[(Address, kuna_base::types::uint4)],
    proto_overrides: &[(Address, crate::fspec::PrototypePieces)],
) -> KunaResult<Funcdata> {
    crate::kuna_armfloatreturn::park_float_library_prototypes(arch);
    let mut fd = arch.new_funcdata(name, entry, size)?;
    for (addr, ty) in flow_overrides {
        fd.get_override_mut().insert_flow_override(addr.clone(), *ty);
    }
    for (callpoint, pieces) in proto_overrides {
        let mut pieces = pieces.clone();
        if arch.format_override_callpoints.contains(&callpoint.get_offset()) {
            pieces.first_var_arg_slot =
                if crate::kuna_armfloatargs::applies(arch) && !pieces.input_storage.is_empty() {
                    -1
                } else {
                    pieces.intypes.len() as int4
                };
            fd.get_override_mut().insert_format_call(callpoint.clone());
        }
        let ov: Box<dyn crate::overrides::FuncProtoOverride> =
            Box::new(crate::overrides::PiecesProtoOverride { pieces });
        fd.get_override_mut().insert_proto_override(callpoint.clone(), ov);
    }
    crate::kuna_calleeoverride::seed(arch, &mut fd);
    let mut fd = follow_flow_on_fd(arch, fd)?;
    crate::kuna_calleeoverride::audit(arch, &mut fd);
    Ok(fd)
}

/// Follow flow for an (already-constructed) `fd`, returning the IR-populated
/// `Funcdata`.  Shared by the fresh build ([`build_and_follow_flow_with_override`])
/// and the restart re-flow ([`refollow_flow`], C++ `ActionStart::startProcessing`
/// → `followFlow` after `clearAnalysis`): both run the same
/// `generateOps`/`generateBlocks`/`startProcessing` sequence; the only difference
/// is whether `fd` is brand-new or just `clear()`ed (its per-function `Override`
/// — including the indirect override a prior `deindirect` installed — survives the
/// clear, so the re-flow rebuilds the CALLIND straight as a direct CALL).
#[allow(clippy::mutable_key_type)]
pub(crate) fn follow_flow_on_fd(arch: &mut Architecture, fd: Funcdata) -> KunaResult<Funcdata> {
    let comments = fd.pending_comment_count();
    let mut data = follow_lr_flow(arch, fd)?;
    let bindings = crate::kuna_ppc32piccalls::prove(&data, arch);
    if !bindings.is_empty() {
        // The discarded flow ran past calls the proof ends; nothing it buffered
        // describes the replacement. Comments buffered before it are kept.
        data.clear();
        data.truncate_pending_comments(comments);
        data.ppc32_pic_calls = bindings;
        data = follow_lr_flow(arch, data)?;
    }
    publish_flow(arch, data)
}

/// Are the loop registers known behind the Carmel function at `at`, called in a block?
pub(crate) fn has_known_exits(arch: &Architecture, at: &Address) -> bool {
    let env = ArchFlowEnv {
        arch, ppc32_lr: None, return_discard_memo: Default::default(),
        mapped_image: arch.translate().loader_rc().borrow().shared_bytes(),
    };
    crate::flow::kuna_carmelloops::has_known_exits(&env, crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::Stops::new(arch), at)
}

/// Find the guard bytes that the Carmel functions at `entries` need before the first of them
/// is decompiled. A body that does not lift tells nothing.
pub fn expect_guards<'a>(arch: &mut Architecture, entries: impl Iterator<Item = &'a Address>) {
    use crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::{guards_left_alone, in_flight, Stops};
    use crate::p4_calls::kuna_guarddemand::{solve, Flow};
    if !arch.archid.starts_with("Carmel:") {
        return;
    }
    use std::collections::BTreeMap;
    let Some(in_flight) = in_flight(arch) else { return };
    let lift = |at: &Address, instructions: u32| lift_carmel_callee(arch, at, instructions);
    let mut flows = BTreeMap::new();
    let mut places = BTreeMap::new();
    let mut declared = BTreeSet::new();
    for at in entries {
        let Some(space) = at.get_space() else { continue };
        let key = (space.get_index(), at.get_offset());
        if arch.symboltab.function_proto_pieces_across_scopes(at).is_some() {
            declared.insert(key);
        }
        let flow = lift(at, arch.max_instructions).and_then(|data| Flow::of(&data, arch, &in_flight, &BTreeMap::new()));
        if let Some(flow) = flow {
            flows.insert(key, flow);
            places.insert(key, at);
        }
    }
    // A callee can hand back the byte that its caller had. Look only at those whose byte
    // seems to be read, and follow their callers again.
    let (_, wanted) = solve(&flows, &declared);
    let asked = |at: &Address| {
        at.get_space().is_some_and(|space| wanted.get(&(space.get_index(), at.get_offset())).is_some_and(|w| w.contains(&true)))
    };
    let mut known = BTreeMap::new();
    for (key, at) in &places {
        let calls = &flows[key].calls;
        if !calls.iter().any(|(callee, _)| wanted.get(callee).is_some_and(|w| w.contains(&true))) {
            continue;
        }
        let Some(data) = lift(at, arch.max_instructions) else { continue };
        let kept = guards_left_alone(arch, &data, asked, &mut known, lift);
        if let Some(flow) = (!kept.is_empty()).then(|| Flow::of(&data, arch, &in_flight, &kept)).flatten() {
            flows.insert(*key, flow);
        }
    }
    let (needs, wanted) = solve(&flows, &declared);
    crate::p4_calls::kuna_callguards::expect(arch, needs, wanted);
}

/// The functions that a Carmel function calls whose body [`lift_carmel_callee`] refuses.
fn carmel_callees(arch: &Architecture, at: &Address) -> Vec<Address> {
    let _load = arch.load_scope();
    let _context = arch.translate().decode_context_scope();
    let env = ArchFlowEnv {
        arch, ppc32_lr: None, return_discard_memo: Default::default(),
        mapped_image: arch.translate().loader_rc().borrow().shared_bytes(),
    };
    env.raw_flow(at, u32::MAX, 0).map_or_else(Vec::new, |flow| {
        flow.data.call_specs().iter().map(|fc| fc.get_entry_address().clone()).filter(|to| !to.is_invalid()).collect()
    })
}

/// The raw flow of another Carmel function, up to its returns.
fn lift_carmel_callee(arch: &Architecture, at: &Address, instructions: u32) -> Option<Funcdata> {
    let _load = arch.load_scope();
    let _context = arch.translate().decode_context_scope();
    let env = ArchFlowEnv {
        arch, ppc32_lr: None, return_discard_memo: Default::default(),
        mapped_image: arch.translate().loader_rc().borrow().shared_bytes(),
    };
    let mut flow = env.callee_flow(at, instructions)?;
    flow.close_loops(crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::Stops::new(arch)).ok()?;
    flow.generate_blocks().ok()?;
    flow.data.structure_reset();
    Some(flow.data)
}

/// The mode registers of Carmel that a statement gives a value for at every entry: 0 for
/// `ecfg` and 1 for `pacfg`.
fn stated_modes(arch: &Architecture) -> Vec<(usize, kuna_num::pcoderaw::VarnodeData)> {
    if arch.assumed_entry_registers.is_empty() || !arch.archid.starts_with("Carmel:") {
        return Vec::new();
    }
    ["ecfg", "pacfg"].iter().enumerate()
        .filter_map(|(i, name)| Some((i, arch.get_register_varnode(name.as_bytes()).ok()?)))
        .filter(|(_, loc)| arch.assumed_entry_registers.iter().any(|value| value.loc == *loc))
        .collect()
}

#[allow(clippy::mutable_key_type)]
fn follow_lr_flow(arch: &mut Architecture, mut fd: Funcdata) -> KunaResult<Funcdata> {
    use crate::p2_lift::kuna_ppc32lrflow::{link_register, BranchPlans, Classification};
    let comments = fd.pending_comment_count();
    let lr = link_register(arch);
    // Before any flow: it tells the loop analysis which callees touch the loops.
    // Without TASKING C only a statement about the modes at every entry is checked with it.
    let stated = arch.refuted_entry_registers.is_none() && !stated_modes(arch).is_empty();
    if arch.archid.starts_with("Carmel:") && (stated || fd.get_arch().tasking_c && arch.kuna_carmel_queues.is_none()) {
        use crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_carmelqueues::survey;
        // It reads the whole image, not this function, and a body that the budget cuts short
        // would say nothing true.
        let began = std::time::Instant::now();
        let deadline = FN_DEADLINE.with(std::cell::Cell::take);
        let queues = survey(arch, |at| lift_carmel_callee(arch, at, u32::MAX), |at| carmel_callees(arch, at), |at| {
            let _load = arch.load_scope();
            let env = ArchFlowEnv {
                arch, ppc32_lr: None, return_discard_memo: Default::default(),
                mapped_image: arch.translate().loader_rc().borrow().shared_bytes(),
            };
            crate::flow::kuna_carmelloops::too_deep(&env, crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::Stops::new(arch), at)
        });
        if stated {
            let space = fd.get_address().get_space().cloned();
            for (register, loc) in stated_modes(arch) {
                let passed = queues.passed(register).filter_map(|(at, values)| Some((Address::new(space.clone()?, at), values)));
                crate::kuna_entryregister::refute(arch, &loc, passed);
            }
            if arch.refuted_entry_registers.as_ref().is_some_and(|all| all.contains_key(fd.get_address())) {
                fd.kuna_set_arch(arch.build_arch_handle_for_entry(Some(fd.get_address())));
            }
        }
        if fd.get_arch().tasking_c {
            arch.kuna_carmel_queues = Some(Rc::new(queues));
        }
        FN_DEADLINE.with(|d| d.set(deadline));
        uncharge(arch, began.elapsed());
    }
    let mut data = generate_flow(arch, fd, lr, None)?;
    if arch.archid.starts_with("Carmel:") {
        crate::p4_calls::kuna_loopkeep::seed(arch, &mut data);
        crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::apply(
            &mut data, arch, |at, instructions| lift_carmel_callee(arch, at, instructions),
        )?;
        data.sort_call_specs();
        crate::kuna_liveresults::drop_unused(&mut data, arch)?;
    }
    let mut automatic = BranchPlans::new();
    let mut work = 0usize;
    let mut rounds = 0usize;
    loop {
        rounds += 1;
        if rounds > 4096 {
            return Err(KunaError::lowlevel("PPC32 LR flow did not converge"));
        }
        match crate::p2_lift::kuna_ppc32lrflow::classify(&mut data, arch, &automatic, &mut work)? {
            Classification::Changed => continue,
            Classification::Sites(sites) => {
                if sites.is_empty() {
                    break;
                }
                for (site, plan) in sites {
                    if !automatic.contains_key(&site) {
                        debug_assert_eq!(
                            data.get_override().get_flow_override(&site),
                            crate::overrides::flow_type::NONE,
                        );
                        data.get_override_mut().insert_flow_override(
                            site.clone(),
                            crate::overrides::flow_type::BRANCH,
                        );
                    }
                    automatic.insert(site, plan);
                }
                data.clear();
                data.truncate_pending_comments(comments);
                data = generate_flow(arch, data, lr, Some(&automatic))?;
            }
        }
    }
    for site in automatic.into_keys() {
        debug_assert_eq!(data.get_override().get_flow_override(&site), crate::overrides::flow_type::BRANCH);
        data.get_override_mut().remove_flow_override(&site);
    }
    Ok(data)
}

/// C++ `Funcdata::followFlow` through `startProcessing`'s sorting, without
/// publishing the flow's buffered comments. A bounded isolated callee drive
/// (`with_caller_return_types`) fails when an instruction crosses its declared
/// extent, where an ordinary drive still shows the clipped body.
#[allow(clippy::mutable_key_type)]
fn generate_flow(
    arch: &mut Architecture,
    fd: Funcdata,
    ppc32_lr: Option<crate::kuna_ppc32lrflow::Key>,
    lr_branches: Option<&crate::kuna_ppc32lrflow::BranchPlans>,
) -> KunaResult<Funcdata> {
    let comments = fd.pending_comment_count();
    let mut data = fd;
    loop {
        let known = crate::flow::kuna_latemarks::watch(arch, &mut data);
        let followed = generate_flow_once(arch, data, ppc32_lr, lr_branches);
        crate::p8_structure::kuna_outlinecall::withdraw(arch);
        data = followed?;
        if !crate::flow::kuna_latemarks::grown(&data, known) { break; }
        data.clear();
        data.truncate_pending_comments(comments);
    }
    // (kuna deobf) Obfuscation only the plain flow shows: the flow is
    // followed again from the body a deobfuscator recovered.
    if crate::kuna_deobf::after_flow(arch, &data) {
        data.clear();
        data.truncate_pending_comments(comments);
        data = generate_flow_once(arch, data, ppc32_lr, lr_branches)?;
    }
    Ok(data)
}

#[allow(clippy::mutable_key_type)]
fn generate_flow_once(
    arch: &mut Architecture,
    fd: Funcdata,
    ppc32_lr: Option<crate::kuna_ppc32lrflow::Key>,
    lr_branches: Option<&crate::kuna_ppc32lrflow::BranchPlans>,
) -> KunaResult<Funcdata> {
    let _load = arch.load_scope();
    crate::kuna_mipsunaligned::paint(arch);
    crate::kuna_memtag::paint(arch, fd.get_address());
    let mut fd = fd;
    // (kuna deobf) The front of the deobfuscation plane: a function a
    // deobfuscator recovers a body for is lifted from it instead of its bytes.
    let recovered = crate::kuna_deobf::front(arch, &mut fd);
    // C++ Funcdata::followFlow(baddr, eaddr): a function carrying a declared byte
    // extent restricts flow to it; size 0 keeps the unbounded default the whole
    // engine has used until now (`kuna_console::engine::UNBOUNDED_SIZE`), so this
    // is inert for every caller that does not declare one. `eaddr` is INCLUSIVE
    // (`FlowInfo::new_address` rejects `eaddr < to`), so the last in-body byte is
    // `entry + size - 1`.
    let range = (fd.get_size() > 0).then(|| fd.get_address().clone()).and_then(|start| {
        let last = start.get_offset().checked_add(fd.get_size() as u64 - 1)?;
        let space = Rc::clone(start.get_space()?);
        Some((start.clone(), Address::new(space, last)))
    });
    let env = ArchFlowEnv {
        ppc32_lr,
        mapped_image: if recovered.is_none() && arch.mapped_flow_boundary_image {
            arch.translate().loader_rc().borrow().shared_bytes()
        } else {
            None
        },
        arch: arch as *const Architecture,
        return_discard_memo: Default::default(),
    };
    for line in recovered.iter().flat_map(|body| &body.header) {
        fd.warning_header(line);
    }
    // (kuna `noreturn_propagate`) A no-return rule refused this function.
    if let Some(reason) = arch.noreturn_refusals.get(&fd.get_address().get_offset()) {
        fd.warning_header(&format!("noreturn: assumed to return because {reason}"));
    }
    // (kuna `outline twin`) A region that repeats another function is lifted as
    // a call to it, for this flow alone.
    if recovered.is_none() && CONTRACT_DEPTH.with(|depth| depth.get()) == 0 {
        crate::p8_structure::kuna_outlinecall::serve(arch, &mut fd);
    }
    let mut flow = FlowInfo::new(fd, &env);
    flow.set_lr_branches(lr_branches);
    if arch.archid.starts_with("Carmel:") {
        flow.carmel_stops = Some(crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::Stops::new(arch));
    }
    if let Some((baddr, eaddr)) = range {
        flow.set_range(baddr, eaddr);
    }
    // C++ Funcdata::followFlow (decompiler/cpp/funcdata_op.cc:765): after the
    // FlowInfo is constructed (and its range set), followFlow applies the global
    // flow options and the instruction bound.
    // `flowoptions` defaults to `error_toomanyinstructions` and
    // `max_instructions` to 100000 (`resetDefaultsInternal`); the console
    // options `maxinstruction` / `errortoomanyinstructions` / `unimplemented` /
    // `jumpload` mutate them (options.cc ports in `p0_knowledge/options.rs`).
    flow.set_flags(arch.flowoptions);
    flow.set_maximum_instructions(if recovered.is_some() {
        arch.max_instructions.max(crate::kuna_deobf::RECOVERED_MAX_INSTRUCTIONS)
    } else {
        arch.max_instructions
    });
    // C++ followFlow: generateOps() then generateBlocks().  The jump-table
    // recovery loop runs inside generateOps (via the action sub-pipeline).
    // A panic in one recovery is the function's error, as it is in the main
    // drive; the tables after it are not attempted.
    {
        let arch_ptr: *mut Architecture = arch;
        let mut panicked: Option<KunaError> = None;
        let mut run_jt_pipeline = |partial: &mut Funcdata,
                                   visited: &crate::flow::VisitedMap|
         -> KunaResult<()> {
            if panicked.is_some() {
                return Err(KunaError::lowlevel("jump-table recovery stopped by an earlier panic"));
            }
            // SAFETY: `arch_ptr` aliases the live `&mut Architecture`; the env's
            // reads (`translate`/`inst`/`symboltab`) are disjoint from the
            // `allacts` mutation here, and the `flow` borrow of `env`/`arch` does
            // not overlap this closure's run (it is only active between calls).
            let arch_mut: &mut Architecture = unsafe { &mut *arch_ptr };
            run_jumptable_pipeline(arch_mut, partial, visited, &mut panicked)
        };
        let generated = flow.generate_ops_with_jumptables(&mut run_jt_pipeline);
        drop(run_jt_pipeline);
        if let Some(error) = panicked {
            return Err(error);
        }
        generated?;
    }
    if flow.data.get_size() > 0
        && CONTRACT_DEPTH.with(|depth| depth.get() != 0)
        && flow.get_size() > flow.data.get_size()
    {
        return Err(KunaError::lowlevel("Isolated callee instruction crosses its declared extent"));
    }
    flow.generate_blocks()?;
    if recovered.is_some() {
        crate::kuna_body::mark_incidental_copies(&mut flow.data);
    }
    // C++ followFlow: switchOverJumpTables(flow) — map each recovered table's
    // addresses to the basic-block out-edges (the `target` surface is
    // `FlowInfo::target`).  Drive it before the FlowInfo is consumed.
    let target_snapshot = flow.target_index_snapshot();
    let ran_into = [
        (flow.has_unimplemented(), funcdata_flags::unimplemented_present),
        (flow.has_bad_data(), funcdata_flags::baddata_present),
    ];
    let mut data = flow.data;
    // C++ followFlow ends with these two flags. A function that is followed again answers anew.
    for (seen, flag) in ran_into {
        if seen { data.set_flag_raw(flag) } else { data.clear_flag_raw(flag) }
    }
    data.kuna_flow_ranges = crate::flow::decoded_ranges(&data, &target_snapshot);
    crate::p3_dataflow::kuna_retbranch::record(&mut data, &target_snapshot);
    // A callee followed inside a caller's contract is held to the caller's
    // extent, so its flow is not the function's own.
    if crate::kuna_flowgraph::kept() && CONTRACT_DEPTH.with(|depth| depth.get() == 0) {
        data.kuna_flow_graph =
            crate::kuna_flowgraph::capture(&data, &target_snapshot).map(std::sync::Arc::new);
        crate::kuna_flowgraph::note_followed(data.get_address(), data.kuna_flow_graph.as_ref());
    }
    data.switch_over_jump_tables(|fd, addr| {
        crate::flow::target_in(fd, &target_snapshot, addr)
    })?;
    // C++ `Funcdata::startProcessing` (funcdata.cc:150) runs after `followFlow`:
    // it calls `structureReset()` — which builds the basic-block reverse-post
    // ordering AND the forward dominator tree (`bblocks.calcForwardDominator`).
    // `ActionHeritage::buildADT` *requires* that dominator tree, so the reset is
    // part of the heritage-application prerequisite (the merged tree's
    // `ActionStart` is a stub, so it is driven here, exactly as the C++
    // `followFlow`→`startProcessing` order runs it before the action pipeline).
    data.structure_reset();
    // C++ startProcessing also calls sortCallSpecs() (dominance order for the
    // call-spec list); now that qlst exists, sort it.
    data.sort_call_specs();
    Ok(data)
}

/// The PPC count/link register transfer discards two bits even when SLEIGH
/// names the register itself as the destination. Each stated classic CTR/LR
/// branch reads its operand through that mask, installed in the completed CFG
/// before heritage reads it, including on a fresh follow.
fn align_stated_powerpc_branches(arch: &Architecture, data: &mut Funcdata) -> KunaResult<()> {
    if arch.stated_jump_targets.is_empty() {
        return Ok(());
    }
    for index in 0..data.num_jump_tables() {
        let table = data.get_jump_table(index);
        let site = table.get_op_address().clone();
        if !arch.stated_jump_targets.get(&site).is_some_and(|f|
            f.selector == crate::jumptable::StatedSelector::PowerPcAligned)
        {
            continue;
        }
        let branch = table.get_indirect_op().unwrap();
        let raw = data.obank().get(branch).unwrap().get_in(0).unwrap();
        let size = data.vbank().get(raw).unwrap().get_size();
        let address_bits = kuna_base::address::calc_mask(size.min(site.get_addr_size()));
        let align = data.new_op(2, site);
        data.op_set_opcode(align, crate::typeop::type_op_for(OpCode::CPUI_INT_AND));
        data.op_unset_input(branch, 0);
        data.op_set_input(align, raw, 0)?;
        let mask = data.new_constant(size, address_bits & !3);
        data.op_set_input(align, mask, 1)?;
        let aligned = data.new_unique_out(size, align)?;
        data.op_insert_before(align, branch);
        data.op_set_input(branch, aligned, 0)?;
    }
    Ok(())
}

/// Mark processing started and publish the flow's buffered comments.
fn publish_flow(arch: &mut Architecture, mut data: Funcdata) -> KunaResult<Funcdata> {
    // startProcessing then sets the processing_started flag (so isProcStarted()
    // is true; the rest of startProcessing — sortCallSpecs / buildInfoList /
    // applyDeadCodeDelay — is a W4 stub or handled lazily in op_heritage).
    data.set_flag_raw(funcdata_flags::processing_started);
    align_stated_powerpc_branches(arch, &mut data)?;
    // Publish buffered flow comments only after replacement construction succeeds,
    // and only from the drive that owns the Architecture.  A nested recovery drive
    // (the P4 callee-contract bootstrap) exists to state types: its statements are
    // private to the caller it types for, so its comments must not enter the
    // program-wide comment database.
    let func_addr = data.get_address().clone();
    if arch.kuna_drive_publishes() {
        if !arch.ppc32_pic_imports.is_empty() {
            crate::kuna_ppc32piccalls::clear_stale_warnings(&mut arch.commentdb, &func_addr);
        }
        // The survey can publish an ordinary-return warning before the
        // asserted interrupt declaration is available to the final drive.
        if data.carmel_empty_vector.is_some() {
            use crate::p2_lift::kuna_returnbranch::kuna_carmelmask::INTERRUPT_WARNING;
            arch.commentdb.retain_comments(|c| c.func_addr != func_addr
                || c.tp != crate::architecture::comment_type::warningheader
                || c.text.strip_prefix("WARNING: ") != Some(INTERRUPT_WARNING));
        }
        if arch.mapped_flow_boundary_image {
            crate::kuna_mappedflowboundary::clear_stale_warnings(&mut arch.commentdb, &func_addr);
        }
        if !arch.stated_jump_targets.is_empty()
            && (0..data.num_jump_tables()).any(|i| data.get_jump_table(i).is_override())
        {
            arch.commentdb.retain_comments(|c|
                c.func_addr != func_addr || c.tp != crate::architecture::comment_type::warning
                    || c.text != "WARNING: Treating indirect jump as call"
                    || !arch.stated_jump_targets.contains_key(&c.addr)
            );
        }
        let pending = data.drain_pending_comments();
        crate::p4_calls::kuna_callguards::clear_resolved_status(arch, &data);
        crate::kuna_gottailcall::clear_stale_warnings(arch, &func_addr, &pending);
        crate::kuna_pushedjump::clear_stale_warnings(arch, &func_addr, &pending);
        crate::kuna_deobf::clear_stale_warnings(arch, &func_addr, &pending);
        for (tp, ad, txt) in pending {
            arch.commentdb.add_comment_no_duplicate(tp, &func_addr, &ad, &txt);
        }
    }
    Ok(data)
}

/// Run the reduced "jumptable" universalAction on a partial-clone Funcdata (the
/// `partial.truncatedFlow` block-build + `allacts.setCurrent("jumptable")` +
/// reset + perform of C++ `Funcdata::stageJumpTable`, funcdata_block.cc:512).
///
/// The partial already has its ops + jump-tables cloned; this builds its basic
/// blocks (seeded with the source flow's `visited`), runs `structureReset` +
/// `sortCallSpecs` (the `startProcessing` prerequisites), then drives the
/// "jumptable" action set to simplify it so the BRANCHIND's switch calculation
/// becomes a straight-line index expression the recovery can emulate.  A panic
/// in the pipeline leaves the function's error in `panicked`: a budget already
/// spent when it is caught, or else the panic.
#[allow(clippy::mutable_key_type)]
fn run_jumptable_pipeline(
    arch: &mut Architecture,
    partial: &mut Funcdata,
    visited: &crate::flow::VisitedMap,
    panicked: &mut Option<KunaError>,
) -> KunaResult<()> {
    // Build the partial's basic blocks (partialflow.generateBlocks).
    let env = ArchFlowEnv {
        mapped_image: None,
        ppc32_lr: None,
        arch: arch as *const Architecture,
        return_discard_memo: Default::default(),
    };
    crate::flow::build_partial_blocks(partial, &env, visited)?;
    // startProcessing prerequisites for heritage (forward dominators + RPO).
    partial.structure_reset();
    partial.sort_call_specs();
    partial.set_flag_raw(funcdata_flags::processing_started);
    crate::p4_calls::kuna_loopkeep::seed(arch, partial);
    // Run the reduced "jumptable" universalAction root over the partial.
    let saved = arch.allacts.get_current_name().to_string();
    arch.allacts.set_current("jumptable")?;
    let mut ctx = ActionContext::new();
    // (kuna decompile-all watchdog) The jumptable sub-pipeline runs inside the
    // budgeted per-function drive (flow-follow), so it shares the same deadline;
    // `None` on every unbudgeted path (console/parity — structurally unchanged).
    ctx.deadline = arch.kuna_fn_deadline;
    let result = {
        let root = arch
            .allacts
            .get_current_mut()
            .ok_or_else(|| KunaError::lowlevel("no current jumptable action"))?;
        root.reset(partial);
        // catch_unwind so a panic in the sub-pipeline fails this function, never
        // the whole batch — same policy as the main `decompile_func_full` drive.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::kuna_jumptablefault::check(partial.get_address().get_offset());
            root.perform(partial, &mut ctx)
        }))
    };
    // Restore the previous action set regardless of outcome.
    let _ = arch.allacts.set_current(&saved);
    match result {
        Ok(r) => {
            if let Some(error) = ctx.error {
                return Err(error);
            }
            if r < 0 {
                return Err(KunaError::lowlevel("jumptable pipeline hit a breakpoint"));
            }
            Ok(())
        }
        Err(payload) => {
            let at = FN_TABLE_AT.with(std::cell::Cell::get).map(|at| format!(" at {at:#x}")).unwrap_or_default();
            let message = format!(
                "decompile pipeline reached an un-ported seam (LOSS-131) in jump-table recovery{at}: {}",
                panic_message(payload)
            );
            *panicked = Some(budget_error(arch).unwrap_or_else(|| KunaError::lowlevel(message.clone())));
            Err(KunaError::lowlevel(message))
        }
    }
}

/// Run the selected universalAction root to completion against `fd` (C++
/// `IfcDecompile::execute`, ifacedecomp.cc:889 — `getCurrent()->reset(fd)` then
/// `getCurrent()->perform(fd)`).  Returns the perform result (`>=0` change
/// count, `<0` on a breakpoint).
///
/// The action root owns the restart loop (C++ non-virtual `Action::perform`,
/// already ported in `action.rs`); this drives it through the engine-side
/// [`ActionContext`] so the warning-emission points are observable.
///
/// A restarted pass starts from the prototype store the drive handed the first
/// one: `ActionOutputPrototype` attaches a store late in every pass and
/// `Funcdata::clear` keeps it (with its output cleared), so without the detach a
/// restarted pass would see a store from its first action on where a fresh pass
/// sees none.
fn run_pipeline(arch: &mut Architecture, fd: &mut Funcdata, action: &str) -> KunaResult<int4> {
    let _load = arch.load_scope();
    arch.allacts.set_current(action)?;
    // The action loop's in-loop restart cannot re-follow flow (no SLEIGH
    // translator inside `allacts`); it hands a pending restart up here via
    // `ctx.reflow_requested`.  This outer loop owns `&mut Architecture`, so it can
    // `clear()` + re-`followFlow` the IR (C++ `clearAnalysis` + `ActionStart` →
    // `startProcessing`) and re-perform the root — exactly the C++ restart
    // semantics, just relocated out of the borrow-restricted action loop.  Bound
    // the iterations defensively (the action layer's own `maxrestarts` already
    // caps in-loop restarts; this caps cross-flow restarts).
    const MAX_REFLOW: int4 = 8;
    let mut total: int4 = 0;
    let mut reflows: int4 = 0;
    // (kuna callee-contract) `ActionActiveParam` pauses (`-1`) when a call site's
    // active trial storage is a preferred-split register and the drive has not
    // yet stated that callee.  The resumed `perform` continues at the same
    // action with its state intact, so this does not consume the reflow budget.
    let mut resume = false;
    // The callee drives need a root of their own: `run_pipeline` resets whatever
    // root is current, and the caller's tree is paused mid-pass.
    let mut contract_root: Option<Box<dyn Action>> = None;
    let mut contract_budget = MAX_CONTRACT_CALLEES;
    let seeded_store = fd.get_func_proto().has_store();
    // (kuna) What a re-flowed pass starts from: the structures the first pass
    // found minted. The discarded pass's own structures would otherwise answer
    // the next pass's lookups, so a restarted function would type and number
    // its structures otherwise than a decompile that needs no restart.
    let mint_mark = crate::kuna_structsynth::shard::MintMark::take(arch);
    loop {
        let res = {
            let deadline = arch.kuna_fn_deadline;
            let root = arch
                .allacts
                .get_current_mut()
                .ok_or_else(|| kuna_base::error::KunaError::lowlevel("no current action"))?;
            if !resume {
                root.reset(fd);
            }
            let mut ctx = ActionContext::new();
            // (kuna decompile-all watchdog) thread the per-function deadline
            // into the action loop (`None` = no budget, the parity default).
            ctx.deadline = deadline;
            ctx.restart_early = reflows < MAX_REFLOW;
            let r = root.perform(fd, &mut ctx);
            if let Some(error) = ctx.error {
                return Err(error);
            }
            (r, ctx.reflow_requested, ctx.abandoned_for_restart)
        };
        let (r, reflow_requested, abandoned) = res;
        if let Some(error) = fd.kuna_call_mechanisms.failure.as_ref() {
            return Err(KunaError::lowlevel(error.clone()));
        }
        // (kuna decompile-all watchdog) A budgeted drive that ran past its
        // deadline unwound cooperatively (the action/heritage loops stop
        // scheduling work); surface it as the per-function error the batch
        // driver records, instead of printing a half-analyzed function.
        if let Some(err) = budget_error(arch) {
            return Err(err);
        }
        // (kuna callee-contract) The paused pass queued direct callees whose trial
        // storage is a preferred-split register.  State their types, hand the new
        // statements to the paused caller, and resume the same pass.
        let pending = fd.kuna_take_callee_split_calls();
        if !pending.is_empty() {
            if contract_root.is_none() {
                contract_root = Some(
                    arch.allacts
                        .derive_fresh("decompile")?
                        .ok_or_else(|| KunaError::lowlevel("missing callee recovery action"))?,
                );
            }
            let fresh = contract_root.take().expect("contract root just installed");
            let paused = arch.allacts.swap_current_action(fresh)
                .ok_or_else(|| KunaError::lowlevel("missing paused caller action"))?;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                bootstrap_split_callees(arch, fd, pending, &mut contract_budget);
            }));
            contract_root = arch.allacts.swap_current_action(paused);
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
            resume = true;
            continue;
        }
        if r < 0 {
            return Ok(r); // breakpoint — propagate verbatim (no re-flow)
        }
        resume = false;
        total += r;
        // (kuna `stackstoreguard`) A function whose final layout spoils what the
        // guard needs is analyzed again from scratch without it by the drive.
        // The deadline is checked again after the layout checks: their walks
        // give up once it passes, which would otherwise keep the guard.
        let spoiled = !abandoned
            && (fd.stack_store_guard_spoiled() || crate::p6_variables::kuna_storereach::withdraw_spoiled_guard(fd));
        if let Some(err) = budget_error(arch) {
            return Err(err);
        }
        if spoiled {
            return Ok(total);
        }
        // (kuna `loweredswitch auto`) A restart requested only for a bit-test
        // switch whose install declines would compute this pass again.
        if reflow_requested && !abandoned && fd.has_restart_pending() && reflows + 1 < MAX_REFLOW {
            if let Some(recs) = crate::p2_lift::kuna_installprobe::take_sole(fd) {
                if crate::p2_lift::kuna_installprobe::declines(arch, fd, recs, seeded_store)? {
                    fd.set_restart_pending(false);
                }
            }
        }
        // (kuna `bejoin evidence`) A call resolved mid-pass to a proven
        // callee read it unproven: run the pass again with its verdict.
        let pending = (reflow_requested && fd.has_restart_pending()) || crate::kuna_bejoin::wide_callee_missed(arch, fd);
        // (kuna) A target assumed for a computed call inside a hardware loop has
        // to hold in the pass that is kept. Dropping one that does not is never
        // left to the restart budget, and happens at most once.
        let unsettled = (!pending || reflows >= MAX_REFLOW)
            && crate::p4_calls::kuna_loopkeep::settle(arch, fd, !pending && reflows + 2 < MAX_REFLOW);
        if !pending && !unsettled {
            crate::kuna_deobf::audit(arch, fd);
            drain_pipeline_comments(arch, fd);
            return Ok(total);
        }
        if reflows >= MAX_REFLOW && !unsettled {
            // Exceeded the cross-flow restart budget.  The last pass's analysis
            // is complete; re-following now would clear it and leave nothing
            // analyzed to print, so keep it and say more restarts were pending.
            fd.warning_header("Exceeded maximum restarts with more pending");
            fd.set_restart_pending(false);
            crate::kuna_deobf::audit(arch, fd);
            drain_pipeline_comments(arch, fd);
            return Ok(total);
        }
        reflows += 1;
        // (kuna `persistcalls`) The last pass cannot restart, so it guards
        // every persistent global at every call.
        if reflows >= MAX_REFLOW {
            fd.get_override_mut().set_persist_calls_off();
        }
        // Re-follow flow against the same Funcdata (its Override — incl. the
        // deindirect's indirect override — survives `clear()`), then loop to
        // re-perform.  `clear()` resets the restart flag, so a fresh request must
        // come from the re-flowed pass to loop again.
        let armed = fd.kuna_callee_contract_armed();
        crate::kuna_structsynth::shard::discard_since(arch, &mint_mark);
        refollow_flow(arch, fd)?;
        fd.kuna_set_callee_contract_armed(armed);
        if !seeded_store {
            fd.get_func_proto_mut().detach_store();
        }
        seed_after_reflow(arch, fd);
    }
}

/// Seed a re-flowed `fd` with what the drive knows about its callees, as every
/// pass after the first starts.
pub(crate) fn seed_after_reflow(arch: &mut Architecture, fd: &mut Funcdata) {
    // (kuna `rustabi`) The re-flow hands back a FRESH Funcdata, so the
    // callee-body evidence has to be taken again or the call-output seam
    // silently loses its veto on every restarted function.  Cached, so this
    // is a map lookup per call.
    crate::kuna_rustabi::seed_callee_return_writes(arch, fd);
    // (kuna `bejoin evidence`) And the wide-return verdicts.
    crate::kuna_bejoin::seed_wide_returns(arch, fd);
    crate::p4_calls::kuna_callwide::seed(arch, fd);
    // (kuna `calleedeadarg`) Same story for the entry-liveness probe the
    // input-trial scoring seam consults.
    crate::p4_calls::kuna_calleedeadarg::seed_callee_entry_dead(arch, fd);
    crate::p4_calls::kuna_preparedreturn::seed(arch, fd);
    crate::kuna_swiftcall::seed_self_readers(arch, fd);
    // (kuna `zerofillreturn`) And the zero fills, read off the fresh p-code.
    crate::p4_calls::kuna_zerofillreturn::seed(fd);
    crate::p4_calls::kuna_wordreturn::seed(arch, fd);
    crate::p3_dataflow::kuna_slotbarrier::seed(arch, fd);
    // (kuna `protoorder types`) And for the parameter types earlier callees stated.
    crate::p4_calls::kuna_protoorder::seed_protoorder_types(arch, fd);
    crate::p4_calls::kuna_callrettype::seed(arch, fd);
    crate::p4_calls::kuna_narrowret::seed(arch, fd);
    crate::p4_calls::kuna_voidret::seed(arch, fd);
    crate::p4_calls::kuna_calleevote::seed(arch, fd);
    crate::kuna_structflow::seed(arch, fd);
    crate::p4_calls::kuna_callerargs::seed(arch, fd);
    crate::kuna_elemptr::seed(arch, fd);
    // The call-guard seam's view of the callee's writes; shares rustabi's
    // cache, so this is a map lookup.
    crate::p4_calls::kuna_calleepreserves::seed_callee_preserves(arch, fd);
    crate::kuna_entryregister::seed(arch, fd);
    crate::kuna_calleememory::seed(arch, fd);
}

/// Publish analysis diagnostics after simplification. A recovered jump's
/// fallback diagnostic belongs to its call operation, not an address that can
/// outlive the call when another operation from the same instruction survives.
/// It is published ahead of the pipeline's own comments, as flow published it,
/// so a pipeline warning at the same address keeps printing after it.
fn drain_pipeline_comments(arch: &mut Architecture, fd: &mut Funcdata) {
    // (kuna `stackalloc`) Only the final pass's recovery notes are stated.
    fd.publish_stack_alloc_notes();
    if !arch.kuna_drive_publishes() {
        return;
    }
    let func_addr = fd.get_address().clone();
    crate::p8_structure::kuna_outlinetwin::report(arch, fd);
    crate::kuna_gottailcall::note_unproven(arch, fd);
    // (kuna `stackstoreguard`) A spoiled analysis is not the one that is printed.
    if !fd.stack_store_guard_spoiled() && crate::p3_dataflow::kuna_stackstoreguard::may_print_stale(fd) {
        fd.warning_header(UNGUARDED);
    }
    for note in guessed_callees(arch, fd) {
        fd.warning_header(&note);
    }
    // (kuna `tailmerge`) A merged tail call's other sites no longer hold a call.
    if !fd.kuna_tailmerge_dropped.is_empty() {
        let dropped = &fd.kuna_tailmerge_dropped;
        arch.commentdb.retain_comments(|c| {
            c.func_addr != func_addr
                || !dropped.iter().any(|ad| crate::funcdata::is_tail_call_warning(c.tp, &c.addr, &c.text, ad))
        });
    }
    for call in fd.call_specs().iter().filter(|call| call.is_bad_jump_table()) {
        let Some(op) = fd.obank().get(call.get_op()) else { continue; };
        if !op.is_dead() && matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
            arch.commentdb.add_comment_no_duplicate(
                crate::architecture::comment_type::warning,
                &func_addr,
                op.get_addr(),
                "WARNING: Treating indirect jump as call",
            );
        }
    }
    for (tp, ad, txt) in fd.drain_pending_comments() {
        arch.commentdb.add_comment_no_duplicate(tp, &func_addr, &ad, &txt);
    }
}

/// The comment types `Architecture::clearAnalysis` removes on a restart.
const ANALYSIS_WARNINGS: kuna_base::types::uint4 =
    crate::architecture::comment_type::warning | crate::architecture::comment_type::warningheader;

/// Re-follow flow on an existing, already-analyzed `fd` after a restart request
/// (C++ `ActionRestartGroup` → `clearAnalysis` + `ActionStart::startProcessing` →
/// `followFlow`).  Clears the analysis-derived IR (`Funcdata::clear`) and the
/// function's warning comments, published or still buffered (C++
/// `commentdb->clearType(fd->getAddress(),Comment::warning|Comment::warningheader)`),
/// while preserving the per-function `Override`, then re-runs the flow follow in
/// place.
#[allow(clippy::mutable_key_type)]
fn refollow_flow(arch: &mut Architecture, fd: &mut Funcdata) -> KunaResult<()> {
    if arch.kuna_drive_publishes() {
        let entry = fd.get_address().clone();
        arch.commentdb.retain_comments(|c| c.func_addr != entry || c.tp & ANALYSIS_WARNINGS == 0);
    }
    fd.drop_pending_comments(ANALYSIS_WARNINGS);
    fd.clear();
    fd.get_override_mut().drop_outgrown_calls();
    // Move the cleared shell out so `follow_flow_on_fd` can re-flow it (it takes
    // `fd` by value, mirroring the fresh-build path), then put the re-flowed IR
    // back into the caller's slot.  The throwaway placeholder is a minimal valid
    // Funcdata at the same entry (so `new_funcdata`'s space lookup succeeds); it is
    // immediately overwritten by the re-flowed result.
    let entry = fd.get_address().clone();
    let placeholder = arch.new_funcdata("", entry, 0)?;
    let shell = std::mem::replace(fd, placeholder);
    *fd = follow_flow_on_fd(arch, shell)?;
    Ok(())
}

/// Decompile the function `name` at `funcaddr` to a ready-to-print
/// [`Funcdata`] (C++ `IfcDecompile`): build the IR (follow flow), install the
/// universalAction `decompile` root, and run the pass pipeline to completion.
///
/// `size` bounds the flow follow (0 = unbounded, the function's natural extent).
/// On success the returned `Funcdata` has its IR built and the pipeline run; it
/// is ready for [`print_c`].  The universalAction must already be installed on
/// the architecture (via [`Architecture::build_action`] / `init_post_engine`).
pub fn decompile_func(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
) -> KunaResult<Funcdata> {
    decompile_func_with_symbols(arch, name, funcaddr, size, &[])
}

/// Like [`decompile_func`], but seeds the freshly-built `Funcdata`'s local scope
/// with console-mapped Symbol specs (`map addr`).  The kuna console rebuilds the
/// IR on `decompile` (C++ reuses the same `fd`); this carries the `map addr`
/// symbols across that rebuild so stack-variable promotion can name them.
pub fn decompile_func_with_symbols(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
    mapped_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4)],
) -> KunaResult<Funcdata> {
    decompile_func_full(arch, name, funcaddr, size, mapped_symbols, None)
}

/// Build the normalized IR used by Ghidra's `generateSignatures` command.
pub fn normalize_function(
    arch: &mut Architecture,
    name: &str,
    entry: Address,
    size: int4,
) -> KunaResult<Funcdata> {
    let _drive = arch.kuna_drive_scope();
    let saved = arch.allacts.get_current_name().to_owned();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut fd = build_and_follow_flow(arch, name, entry, size)?;
        if run_pipeline(arch, &mut fd, "normalize")? < 0 {
            return Err(KunaError::lowlevel("normalize pipeline hit a breakpoint"));
        }
        Ok(fd)
    }));
    arch.allacts.set_current(&saved)?;
    result.unwrap_or_else(|payload| Err(KunaError::lowlevel(panic_message(payload))))
}

/// How many direct callees a single-function drive may decompile just to state
/// their parameter types (the `protoorder` callee-first contract, bounded).
const MAX_CONTRACT_CALLEES: usize = 32;

thread_local! {
    /// 0 on the function the caller asked for; 1 while its direct callees'
    /// contracts are being recovered, so their own decompiles do not recurse.
    static CONTRACT_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// (kuna `gottailcall`) Set while a bound PLT stub's export is decompiled as
    /// its own decompile ([`recover_own_export`]). That drive starts no other: a
    /// call through a stub in the export's body is already a call to the stub's
    /// export (`kuna_pltlocal`), stated as any tail callee is, and an export that
    /// is itself a bound stub states its own export the same way.
    static OWN_EXPORT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

type StatedMap = HashMap<(int4, kuna_base::types::uintb), Rc<crate::kuna_protoorder::RecoveredTypes>>;
type StatedKey = (int4, kuna_base::types::uintb);

/// The direct callees whose prototype this bootstrap may recover, from the
/// entries `ActionActiveParam` queued.
///
/// Declared prototypes and callees a callee-first drive already stated are
/// skipped: their contract is already owned elsewhere.
fn eligible_callees(
    arch: &Architecture,
    candidates: Vec<Address>,
    root_entry: &Address,
) -> Vec<Address> {
    let mut entries = Vec::new();
    for entry in candidates {
        if entry.is_invalid() || &entry == root_entry {
            continue;
        }
        if arch.symboltab.function_proto_pieces_across_scopes(&entry).is_some() {
            continue;
        }
        if crate::p4_calls::kuna_protoorder::stated_key(&entry)
            .is_some_and(|key| arch.kuna_protoorder_types.contains_key(&key))
        {
            continue;
        }
        entries.push(entry);
    }
    entries.sort_by_key(crate::p4_calls::kuna_protoorder::stated_key);
    entries.dedup_by_key(|entry| crate::p4_calls::kuna_protoorder::stated_key(entry));
    entries
}

/// Recover the prototypes of the direct callees whose P4 active-input trials
/// name preferred-split storage.
///
/// `kuna decompile <binary> <addr>` runs one function; unlike `decompile-all`
/// it has no callee-first order behind it, so a call's parameter types are
/// whatever the caller wrote into registers.  `ActionActiveParam` scores the
/// CALL op's input trials, and a trial that is the compiler spec's
/// `<prefersplit>` whole register (or one of the pieces heritage pass 0
/// replaced it with) is the one place a callee's own recovery still has
/// something to say: it states facts from the callee's own body, not a width
/// heuristic.  At most [`MAX_CONTRACT_CALLEES`] callees are tried per drive and
/// the pass is inert under `protoorder off`.
///
/// The callees run against a snapshot of the statements that existed before
/// this pass, and their new statements are merged only at the end.  A callee
/// therefore never reads a partial statement another callee of the same pass
/// produced.  Statements for direct callees that lie on a call cycle with the
/// root or with each other are dropped: `protoorder types` declines for a
/// recursive component, and a bounded bootstrap cannot claim more than it can
/// see.
fn bootstrap_split_callees(
    arch: &mut Architecture,
    root: &mut Funcdata,
    candidates: Vec<Address>,
    budget: &mut usize,
) {
    if !arch.protoorder.is_on() || root.num_calls() == 0 || !arch.has_split_records() {
        return;
    }
    if *budget == 0 {
        return;
    }
    let root_entry = root.get_address().clone();
    let entries = eligible_callees(arch, candidates, &root_entry);
    if entries.is_empty() {
        return;
    }
    let prior = std::mem::take(&mut arch.kuna_protoorder_types);
    let mut recovered = Vec::new();
    for entry in entries {
        if *budget == 0 || deadline_passed() {
            break;
        }
        *budget -= 1;
        if let Some(Contract { stated, calls, .. }) = recover_one_contract(arch, &prior, &entry, None) {
            recovered.push((entry, stated, calls));
        }
    }
    arch.kuna_protoorder_types = prior;
    let mut any_stated = false;
    let cyclic = contract_cycles(&root_entry, &recovered);
    for (entry, stated, _) in recovered {
        let (Some(stated), Some(key)) = (stated, crate::p4_calls::kuna_protoorder::stated_key(&entry)) else {
            continue;
        };
        if !cyclic.contains(&key) {
            arch.kuna_protoorder_types.insert(key, stated);
            any_stated = true;
        }
    }
    // The caller's own pipeline already ran `seed_protoorder_types` at the drive
    // start, so hand the new statements to the live `Funcdata` here: the paused
    // `ActionActiveParam` resumes and the later type fold reads them.
    crate::p4_calls::kuna_protoorder::seed_protoorder_types(arch, root);
    if any_stated {
        // `ActionFuncLink` already ran, before these statements existed.  Re-run
        // the three seams there that read them, so a forwarded register the
        // callee states (the passthrough claim, the VFP input link, the variadic
        // read record) is in place exactly as a drive that knew the statement
        // before linking would have made it.
        crate::p4_calls::kuna_passthrough::claim_untouched_registers_late(root);
        for i in 0..root.num_calls() {
            crate::kuna_armfloatargs::link_call_inputs(root, i);
        }
        crate::p4_calls::kuna_calleereadarg::record_variadic_setups(root);
    }
}

/// How many functions below the one asked for [`state_callee_tree`] decompiles,
/// and how many calls deep.
const MAX_TREE_CALLEES: usize = 64;
const MAX_TREE_DEPTH: usize = 8;

/// The longest [`state_callee_tree`] may take: `decompile` is used interactively.
const MAX_TREE_TIME: std::time::Duration = std::time::Duration::from_secs(20);

/// What [`state_callee_tree`] learned about the parameters of a function it read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalleeParameters {
    Known,
    /// It shows none, and calls or jumps to a function that is not known, which may
    /// take what it was passed.
    HandedOn,
    /// It, or a function below it, could not be read.
    Unknown,
}

/// What [`state_callee_tree`] knows across the nested drives of one function.
struct CalleeTree {
    /// The functions being decompiled, from the one asked for down.
    path: Vec<StatedKey>,
    /// How many functions below the one asked for were read.
    read: usize,
    /// A limit left a function of the current subtree out.
    cut: bool,
}

thread_local! {
    static CALLEE_TREE: std::cell::RefCell<Option<CalleeTree>> = const { std::cell::RefCell::new(None) };
}

/// Does the convention hand out each register class by position
/// (`<input positional="all">`)? There a register the call sets says little about
/// its arguments: an unset one in front of it is one too, and scratch looks the
/// same as an argument.
pub fn arguments_by_position(arch: &Architecture) -> bool {
    arch.default_fp().is_some_and(|model| model.input().is_positional())
}

/// State the prototypes of the functions `root` calls, and of those they call in
/// turn, callees first, the way a whole-binary run knows them.
///
/// A function decompiled alone has only its call sites to go by, which on a
/// convention with [`arguments_by_position`] drops arguments the callee reads and
/// passes registers it does not. Each nested drive runs this for its own calls
/// before its pipeline. The callees get half of the time `root` has left, up to
/// [`MAX_TREE_TIME`], which is not taken off `root`'s own. The members of a call
/// cycle are read once each, in the order `protoorder cycles` reads them.
/// [`guessed_callees`] names the callees this could not settle.
///
/// A callee-first run of a selection does this for the callees the selection leaves
/// out: nothing else reads those.
fn bootstrap_callee_tree(arch: &mut Architecture, root: &Funcdata, purpose: DrivePurpose) {
    let selected = arch.kuna_tail_callee_batch || arch.kuna_gottailcall.rounds;
    if CONTRACT_DEPTH.with(|d| d.get()) != 0 || !(purpose == DrivePurpose::SingleFunction || selected) {
        if CALLEE_TREE.with_borrow(Option::is_some) {
            state_callee_tree(arch, root);
        }
        return;
    }
    let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(root.get_address()) else { return };
    if !arch.protoorder.is_on() || root.num_calls() == 0 || !arguments_by_position(arch) {
        return;
    }
    let deadline = arch.kuna_fn_deadline;
    let now = std::time::Instant::now();
    let time = deadline.map_or(MAX_TREE_TIME, |end| MAX_TREE_TIME.min(end.saturating_duration_since(now) / 2));
    arch.kuna_fn_deadline = Some(now + time);
    CALLEE_TREE.set(Some(CalleeTree { path: vec![key], read: 0, cut: false }));
    state_callee_tree(arch, root);
    CALLEE_TREE.set(None);
    arch.kuna_fn_deadline = deadline;
    uncharge(arch, now.elapsed());
}

/// [`bootstrap_callee_tree`] for the calls of `caller`.
fn state_callee_tree(arch: &mut Architecture, caller: &Funcdata) {
    let called: Vec<Address> =
        (0..caller.num_calls()).map(|i| caller.get_call_specs(i).get_entry_address().clone()).collect();
    let cut_before = called
        .iter()
        .filter_map(crate::p4_calls::kuna_protoorder::stated_key)
        .any(|key| arch.kuna_callee_parameters.get(&key) == Some(&CalleeParameters::Unknown));
    if cut_before {
        CALLEE_TREE.with_borrow_mut(|tree| tree.iter_mut().for_each(|tree| tree.cut = true));
    }
    for entry in eligible_callees(arch, called, caller.get_address()) {
        let late = arch.kuna_fn_deadline.is_some_and(|end| std::time::Instant::now() >= end);
        let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(&entry) else { continue };
        let begun = CALLEE_TREE.with_borrow_mut(|tree| {
            let tree = tree.as_mut()?;
            if tree.path.contains(&key)
                || arch.kuna_callee_parameters.contains_key(&key)
                || arch.kuna_gottailcall.planned.contains(&key)
                || !code_bytes_mapped(arch, &entry)
            {
                return None;
            }
            if late || tree.path.len() > MAX_TREE_DEPTH || tree.read >= MAX_TREE_CALLEES {
                tree.cut = true;
                arch.kuna_callee_parameters.insert(key, CalleeParameters::Unknown);
                return None;
            }
            tree.read += 1;
            tree.path.push(key);
            Some(std::mem::take(&mut tree.cut))
        });
        let Some(cut_beside) = begun else { continue };
        let prior = std::mem::take(&mut arch.kuna_protoorder_types);
        let contract = recover_one_contract(arch, &prior, &entry, None);
        let cut = CALLEE_TREE.with_borrow_mut(|tree| {
            let Some(tree) = tree.as_mut() else { return false };
            tree.path.pop();
            let cut = tree.cut || !contract.as_ref().is_some_and(|contract| contract.settled);
            tree.cut = cut || cut_beside;
            cut
        });
        let parameters = match contract {
            _ if cut => CalleeParameters::Unknown,
            Some(contract) if contract.hands_on => CalleeParameters::HandedOn,
            _ => CalleeParameters::Known,
        };
        arch.kuna_callee_parameters.insert(key, parameters);
    }
}

/// The callees of `fd` whose arguments stand on the call alone, for the function's
/// header, where the convention makes that a guess ([`arguments_by_position`]) and
/// no prototype was declared: the image does not hold their code,
/// [`bootstrap_callee_tree`] could not settle them, or they take nothing themselves
/// and hand what the call passes on to an unknown function.
fn guessed_callees(arch: &Architecture, fd: &Funcdata) -> Vec<String> {
    if !arguments_by_position(arch) {
        return Vec::new();
    }
    let (mut unread, mut unsettled) = (BTreeSet::new(), BTreeSet::new());
    for fc in (0..fd.num_calls()).map(|i| fd.get_call_specs(i)) {
        let entry = fc.get_entry_address();
        let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(entry) else { continue };
        if entry.is_invalid() || arch.symboltab.function_proto_pieces_across_scopes(entry).is_some() {
            continue;
        }
        let name = match fc.get_name() {
            "" => crate::database::kuna_function_name(entry),
            name => name.to_string(),
        };
        let passes = || fd.obank().get(fc.get_op()).is_some_and(|op| op.num_input() > 1);
        if !code_bytes_mapped(arch, entry) {
            unread.insert(name);
        } else if arch.kuna_callee_parameters.get(&key).is_some_and(|&parameters| {
            parameters == CalleeParameters::Unknown || (parameters == CalleeParameters::HandedOn && passes())
        }) {
            unsettled.insert(name);
        }
    }
    [("the code is not loaded", unread), ("the parameters are not known", unsettled)]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(why, names)| {
            format!("Arguments guessed from the call, {why}: {}", names.into_iter().collect::<Vec<_>>().join(", "))
        })
        .collect()
}

/// How many tail-called callees a single-function drive decompiles first.
const MAX_TAIL_CONTRACTS: usize = 4;

/// The most instructions a tail-called callee may have to be decompiled first.
const MAX_TAIL_CALLEE_INSTRUCTIONS: u32 = 512;

/// State the recovered prototype of every callee `root` tail-calls (a CALL the
/// flow followed with its artificial RETURN at the same address), and then of
/// the direct callee just before each tail call whose callee states its first
/// parameter in a register `root` never touches, whose result the tail call
/// may pass on, so the tail call passes through the callee's arguments and
/// result the way a callee-first `decompile-all` sees them.  Last come the
/// direct callees whose result every RETURN hands back as it stands, after a
/// call rather than a jump (`call f; add $8,%rsp; ret`), which `passthrough`
/// returns the way it returns a tail call's; of such a callee only the return
/// value is stated, for `passthrough` alone (inert under `passthrough off`),
/// and its arguments stay the call site's own.  Not on a raw Thumb image, where
/// a caller that reads the value decides the wrapper's return instead
/// ([`with_caller_return_types`]).  At most [`MAX_TAIL_CONTRACTS`] callees of
/// at most [`MAX_TAIL_CALLEE_INSTRUCTIONS`] instructions are tried, tail
/// callees first.  Inert under `protoorder off`.
///
/// (kuna `gottailcall`) The one exception is the export a bound PLT stub jumps
/// to, whose statement is the stub's whole prototype: it is decompiled the way
/// its own decompile on the same surface (`purpose`) is
/// ([`recover_own_export`]), so a stub decompiled alone prints what its export
/// prints decompiled alone, and is refused where that decompile fails or
/// states nothing.
fn bootstrap_tail_callees(arch: &mut Architecture, root: &Funcdata, purpose: DrivePurpose) {
    if !arch.protoorder.is_on() || root.num_calls() == 0 {
        return;
    }
    let returns: Vec<Address> = root
        .obank()
        .iter_all()
        .filter_map(|(_, op)| {
            root.obank().get(op).filter(|o| o.code() == OpCode::CPUI_RETURN).map(|o| o.get_addr().clone())
        })
        .collect();
    let tail_calls: Vec<OpId> = (0..root.num_calls())
        .map(|i| root.get_call_specs(i).get_op())
        .filter(|&op| root.obank().get(op).is_some_and(|o| returns.contains(o.get_addr())))
        .collect();
    let entry_of = |op: OpId| root.get_call_specs_index(op).map(|i| root.get_call_specs(i).get_entry_address().clone());
    let tails = eligible_callees(arch, tail_calls.iter().filter_map(|&op| entry_of(op)).collect(), root.get_address());
    let mut tried = tails.clone();
    let export = crate::kuna_gottailcall::bound_export(arch, root).filter(|_| !OWN_EXPORT.with(|own| own.get()));
    let (own, tails): (Vec<Address>, Vec<Address>) = tails.into_iter().partition(|e| export.as_ref() == Some(e));
    for entry in &own {
        if let Some((key, types)) = recover_own_export(arch, entry, purpose) {
            arch.kuna_protoorder_types.insert(key, types);
        }
    }
    let used = own.len() + state_contracts(arch, tails, MAX_TAIL_CONTRACTS.saturating_sub(own.len()));
    let fed = |arch: &Architecture, op: OpId| {
        entry_of(op)
            .and_then(|e| crate::p4_calls::kuna_protoorder::stated_key(&e))
            .and_then(|key| arch.kuna_protoorder_types.get(&key))
            .and_then(|t| t.inputs.first().map(|(addr, size, _)| (addr.clone(), *size)))
            .is_some_and(|(addr, size)| crate::p4_calls::kuna_passthrough::untouched_register(root, &addr, size))
    };
    let feeders: Vec<Address> = tail_calls
        .iter()
        .filter(|&&op| fed(arch, op))
        .filter_map(|&op| crate::p4_calls::kuna_passthrough::producing_call(root, op))
        .filter_map(entry_of)
        .collect();
    let feeders = eligible_callees(arch, feeders, root.get_address());
    tried.extend(feeders.iter().cloned());
    let used = used + state_contracts(arch, feeders, MAX_TAIL_CONTRACTS.saturating_sub(used));
    if !arch.pass_through || !arch.kuna_raw_thumb_call_returns.is_empty() {
        return;
    }
    let returned: Vec<Address> = crate::p4_calls::kuna_passthrough::returned_calls(root)
        .into_iter()
        .filter(|op| !tail_calls.contains(op))
        .filter_map(entry_of)
        .filter(|entry| !tried.contains(entry))
        .collect();
    let returned = eligible_callees(arch, returned, root.get_address());
    for (key, types) in recover_contracts(arch, returned, MAX_TAIL_CONTRACTS.saturating_sub(used)).0 {
        if let Some(output) = types.output.clone() {
            arch.kuna_returned_outputs.insert(key, Rc::new(output));
        }
    }
}

/// State the recovered prototypes of at most `budget` of `entries`, each
/// against the statements made before this call; returns how many were tried.
fn state_contracts(arch: &mut Architecture, entries: Vec<Address>, budget: usize) -> usize {
    let (stated, tried) = recover_contracts(arch, entries, budget);
    arch.kuna_protoorder_types.extend(stated);
    tried
}

/// Recover the prototypes of at most `budget` of `entries`, each against the
/// statements made before this call, without stating them; also returns how
/// many were tried.
fn recover_contracts(
    arch: &mut Architecture,
    entries: Vec<Address>,
    budget: usize,
) -> (Vec<((int4, kuna_base::types::uintb), Rc<crate::kuna_protoorder::RecoveredTypes>)>, usize) {
    if entries.is_empty() || budget == 0 {
        return (Vec::new(), 0);
    }
    let prior = std::mem::take(&mut arch.kuna_protoorder_types);
    let mut stated = Vec::new();
    let mut tried = 0;
    for entry in entries.into_iter().take(budget) {
        if deadline_passed() {
            break;
        }
        tried += 1;
        if let Some(Contract { stated: Some(types), .. }) =
            recover_one_contract(arch, &prior, &entry, Some(MAX_TAIL_CALLEE_INSTRUCTIONS))
        {
            if let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(&entry) {
                stated.push((key, types));
            }
        }
    }
    arch.kuna_protoorder_types = prior;
    (stated, tried)
}

/// Make the possible producers of a raw Thumb wrapper's observed return
/// available to its forced redo. This does not lock a callee or publish a
/// prototype: the redo scores the actual SSA value reaching every return.
/// `callee_bound` declines drives whose directives cannot be applied in isolation.
/// The callee drives run under a drive scope, so they publish nothing the
/// wrapper's own redo would not.
pub fn with_caller_return_types(
    arch: &mut Architecture,
    root: &Funcdata,
    storage: &(Address, int4),
    callee_bound: &dyn Fn(u64, &str) -> Option<int4>,
    redo: impl FnOnce(&mut Architecture) -> KunaResult<Funcdata>,
) -> Option<Funcdata> {
    use crate::p4_calls::{kuna_callerreads, kuna_callrettype};

    if arch.kuna_raw_thumb_call_returns.is_empty() {
        return redo(arch).ok().filter(kuna_callerreads::returns_value);
    }
    let mut entries = if arch.call_ret_type {
        kuna_callerreads::forwarded_callees(root)
    } else {
        Vec::new()
    };
    entries.sort_unstable_by_key(|fc| crate::p4_calls::kuna_protoorder::stated_key(fc.get_entry_address()));
    entries.dedup_by(|a, b| a.get_entry_address() == b.get_entry_address());
    let mut statements = Vec::new();
    {
        let _scope = arch.kuna_drive_scope();
        for call in entries.into_iter().take(MAX_TAIL_CONTRACTS) {
            if deadline_passed() {
                break;
            }
            let entry = call.get_entry_address();
            let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(entry) else { continue };
            if entry == root.get_address()
                || !arch.kuna_raw_thumb_call_returns.has_callee(key.1)
                || arch.symboltab.function_proto_pieces_across_scopes(entry).is_some()
            {
                continue;
            }
            let Some(size) = callee_bound(key.1, call.get_name()) else { continue };
            let stated = recover_isolated_callee(
                arch,
                entry,
                size,
                Some(MAX_TAIL_CALLEE_INSTRUCTIONS),
                Nesting::Contract,
                |_, callee| {
                    if !kuna_callerreads::has_complete_value(callee)
                        || (0..callee.num_calls()).any(|i| {
                            let target = callee.get_call_specs(i).get_entry_address();
                            target == root.get_address() || target == entry
                        })
                    {
                        return None;
                    }
                    let stated = kuna_callrettype::recovered_return(callee, true)?;
                    (stated.addr == storage.0 && stated.size == storage.1).then(|| Rc::new(stated))
                },
            );
            if let Some(stated) = stated {
                statements.push((key, stated));
            }
        }
    }
    let previous: Vec<_> = statements
        .into_iter()
        .map(|(key, stated)| (key, arch.kuna_callret_types.insert(key, stated)))
        .collect();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| redo(arch)));
    for (key, stated) in previous {
        kuna_callrettype::restore(arch, key, stated);
    }
    if result.is_err() {
        kuna_callerreads::release(arch, root.get_address());
    }
    result
        .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
        .ok()
        .filter(|fd| {
            let output = fd.get_func_proto().get_output();
            output.get_address() == storage.0
                && output.get_size() == storage.1
                && kuna_callerreads::returns_value(fd)
                && kuna_callerreads::has_complete_value(fd)
                && crate::kuna_returnuncomputed::every_return_computes_with(fd, true)
        })
}

/// What [`recover_one_contract`] learned about a callee.
struct Contract {
    stated: Option<Rc<crate::kuna_protoorder::RecoveredTypes>>,
    calls: Vec<Address>,
    /// The callee's parameters are known: stated, declared, or none at all.
    settled: bool,
    /// The callee shows no parameters and calls or jumps to a function that is not
    /// known, which may take what the callee was passed.
    hands_on: bool,
}

/// Decompile one callee far enough to state its recovered parameter types, then
/// restore the caller's drive state.  The restored state is the per-drive
/// switches the callee drive rewrites; the statements are handed back explicitly
/// by the caller.  Everything the Architecture publishes program-wide is already
/// out of reach here: [`Architecture::kuna_drive_publishes`] is false for this
/// nested drive, so its flow/pipeline comments never enter the comment database,
/// and the one-shot staged prototype list was consumed by the outer drive.  A
/// panic or a declined recovery leaves the table untouched.  The callee sees only
/// `prior` statements, never one this pass just parked.  With `instruction_limit`
/// a larger callee fails while its flow is followed and states nothing.
fn recover_one_contract(
    arch: &mut Architecture,
    prior: &StatedMap,
    entry: &Address,
    instruction_limit: Option<u32>,
) -> Option<Contract> {
    arch.kuna_protoorder_types = prior.clone();
    recover_isolated_callee(arch, entry, 0, instruction_limit, Nesting::Contract, |arch, callee| {
        let calls = (0..callee.num_calls())
            .filter_map(|i| {
                let entry = callee.get_call_specs(i).get_entry_address();
                (!entry.is_invalid()).then(|| entry.clone())
            })
            .collect();
        let name = format!("sub_{:x}", entry.get_offset());
        use crate::p4_calls::kuna_protoorder::Decline;
        let parked = crate::p4_calls::kuna_protoorder::park_recovered(
            arch,
            entry,
            &name,
            callee,
            callee.get_func_proto(),
            crate::p4_calls::kuna_protoorder::ProtoOrderMode::Types,
        );
        let stated = crate::p4_calls::kuna_protoorder::stated_key(entry)
            .and_then(|key| arch.kuna_protoorder_types.get(&key).cloned());
        let settled = matches!(parked, Ok(_) | Err(Decline::Declared | Decline::Variadic | Decline::VoidVoid));
        let hands_on = matches!(parked, Err(Decline::VoidVoid))
            && (0..callee.num_calls()).any(|i| callee.get_call_specs(i).get_entry_address().is_invalid());
        Some(Contract { stated, calls, settled, hands_on })
    })
}

/// (kuna `gottailcall`) Decompile `entry`, the export a bound PLT stub being
/// decompiled alone or in a selection jumps to, as the export's own decompile
/// on that surface does: `purpose`'s drive at depth 0, which arms its own
/// callees' contracts and states its own tail callees first, with no
/// instruction bound but the run's, and with the format sites the loader parked
/// for it. Its statement is the stub's whole prototype, so the stub prints what
/// the export decompiled alone does, and is unproven where that decompile fails
/// or states nothing. The drive sees only the statements made before it, and
/// only the export's own statement and the outputs it returned are kept.
fn recover_own_export(
    arch: &mut Architecture,
    entry: &Address,
    purpose: DrivePurpose,
) -> Option<(StatedKey, Rc<crate::kuna_protoorder::RecoveredTypes>)> {
    let key = crate::p4_calls::kuna_protoorder::stated_key(entry)?;
    let prior = std::mem::take(&mut arch.kuna_protoorder_types);
    arch.kuna_protoorder_types = prior.clone();
    let returned = arch.kuna_returned_outputs.clone();
    OWN_EXPORT.with(|own| own.set(true));
    let stated = recover_isolated_callee(arch, entry, 0, None, Nesting::Own(purpose), |arch, export| {
        let name = format!("sub_{:x}", entry.get_offset());
        let _ = crate::p4_calls::kuna_protoorder::park_recovered(
            arch,
            entry,
            &name,
            export,
            export.get_func_proto(),
            crate::p4_calls::kuna_protoorder::ProtoOrderMode::Types,
        );
        arch.kuna_protoorder_types.get(&key).cloned()
    });
    OWN_EXPORT.with(|own| own.set(false));
    arch.kuna_protoorder_types = prior;
    arch.kuna_returned_outputs = returned;
    stated.map(|types| (key, types))
}

/// (kuna `outline twin`) What `read` takes from the function at `entry`
/// decompiled from here: a copy of its body calls what it
/// calls, so what is stated of those is what its own decompile sees. It states
/// and mints nothing, so the run's own statements and structure names stay.
pub(crate) fn recover_callee_shape<T>(
    arch: &mut Architecture,
    entry: &Address,
    read: impl FnOnce(&Funcdata) -> Option<T>,
) -> Option<T> {
    let prior = arch.kuna_protoorder_types.clone();
    let structures = std::mem::replace(&mut arch.struct_synth, crate::kuna_structsynth::StructSynthMode::Off);
    let found = recover_isolated_callee(arch, entry, 0, None, Nesting::Contract, |_, fd| read(fd));
    arch.struct_synth = structures;
    arch.kuna_protoorder_types = prior;
    found
}

/// How a nested drive stands to the function the caller asked for.
#[derive(Clone, Copy)]
enum Nesting {
    /// A callee whose contract the caller recovers: a batch drive one level
    /// down ([`CONTRACT_DEPTH`] 1), which recovers nothing of its own callees.
    Contract,
    /// (kuna `gottailcall`) A bound PLT stub's export, decompiled as its own
    /// decompile on the stub's surface is: `purpose`'s drive at depth 0
    /// ([`recover_own_export`]).
    Own(DrivePurpose),
}

fn recover_isolated_callee<T>(
    arch: &mut Architecture,
    entry: &Address,
    size: int4,
    instruction_limit: Option<u32>,
    nesting: Nesting,
    extract: impl FnOnce(&mut Architecture, &Funcdata) -> Option<T>,
) -> Option<T> {
    let (depth, purpose) = match nesting {
        Nesting::Contract => (1, DrivePurpose::Batch),
        Nesting::Own(purpose) => (0, purpose),
    };
    let saved_deadline = arch.kuna_fn_deadline;
    let saved_action = arch.allacts.get_current_name().to_string();
    let saved_max_instructions = arch.max_instructions;
    let saved_flowoptions = arch.flowoptions;
    let staged_names = std::mem::take(&mut arch.kuna_pending_name_recs);
    let staged_dyn = std::mem::take(&mut arch.kuna_pending_dyn_recs);
    let staged_model = arch.kuna_pending_proto_model.take();
    let saved_record_names = arch.kuna_record_names;
    let saved_prior_names = std::mem::take(&mut arch.kuna_prior_names);
    // (kuna `formatstring static`) The callee's own decompile, the console's
    // decompile step, installs the per-call-site overrides the load-time resolver
    // parked for it, withdraws those its first drive contradicts, adds those the
    // format loop finds in that drive (`formatstring full`) and drives it again.
    // This drive does the same, with the console's own audit and loop: without
    // the overrides its statement typed a `printf("%d", x)` argument `unsigned
    // int` where the callee's own decompile says `int`, and a bound PLT stub,
    // whose export this drive decompiles ([`recover_own_export`]), printed
    // another prototype than its export.
    let mut sites = parked_format_sites(arch, entry);
    let saved_format_sites = std::mem::take(&mut arch.format_override_callpoints);
    let saved_readonly = arch.readonlypropagate;
    let name = format!("sub_{:x}", entry.get_offset());
    if let Some(limit) = instruction_limit {
        arch.max_instructions = arch.max_instructions.min(limit);
        arch.flowoptions |= crate::flow::flow_flags::error_toomanyinstructions;
    }
    if size > 0 {
        arch.flowoptions &= !crate::flow::flow_flags::ignore_outofbounds;
        arch.flowoptions |= crate::flow::flow_flags::error_outofbounds;
    }
    CONTRACT_DEPTH.with(|d| d.set(d.get() + depth));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut callee = drive_with_format_sites(arch, &name, entry, size, &sites, &[], purpose).ok()?;
        let withdrawn = match arch.format_site_audit {
            Some(audit) if !sites.is_empty() => audit(arch, &callee, &sites),
            _ => Vec::new(),
        };
        let mut discovered: Vec<(Address, crate::fspec::PrototypePieces)> = Vec::new();
        if let Some(discover) = arch.format_site_discovery {
            for (callpoint, pieces) in discover(arch, &callee) {
                let at = callpoint.get_offset();
                if !sites.iter().any(|site| site.callpoint == at) && !discovered.iter().any(|(a, _)| a.get_offset() == at) {
                    discovered.push((callpoint, pieces));
                }
            }
        }
        if !withdrawn.is_empty() || !discovered.is_empty() {
            sites.retain(|site| !withdrawn.contains(&site.callpoint));
            callee = drive_with_format_sites(arch, &name, entry, size, &sites, &discovered, purpose).ok()?;
        }
        extract(arch, &callee)
    }));
    CONTRACT_DEPTH.with(|d| d.set(d.get() - depth));
    arch.kuna_fn_deadline = saved_deadline;
    let _ = arch.allacts.set_current(&saved_action);
    arch.max_instructions = saved_max_instructions;
    arch.flowoptions = saved_flowoptions;
    arch.kuna_pending_name_recs = staged_names;
    arch.kuna_pending_dyn_recs = staged_dyn;
    arch.kuna_pending_proto_model = staged_model;
    arch.kuna_record_names = saved_record_names;
    arch.kuna_prior_names = saved_prior_names;
    arch.format_override_callpoints = saved_format_sites;
    arch.readonlypropagate = saved_readonly;
    result.ok().flatten()
}

/// The call-site overrides the load-time format resolver parked for the
/// function at `entry` (`formatstring static`), which the console's decompile
/// step installs on that function's own decompile; none where the console's
/// audit of them ([`Architecture::format_site_audit`]) is not there to run.
fn parked_format_sites(arch: &Architecture, entry: &Address) -> Vec<crate::kuna_formatstring::ParkedFormatSite> {
    if !arch.analysis_formatstring.statik() || arch.format_site_audit.is_none() || entry.get_space().is_none() {
        return Vec::new();
    }
    arch.format_call_overrides.get(&entry.get_offset()).cloned().unwrap_or_default()
}

/// One nested drive of the function at `entry` for `purpose`, with the parked
/// format `sites` and the `discovered` overrides of the format loop installed as
/// prototype overrides at their call points.
fn drive_with_format_sites(
    arch: &mut Architecture,
    name: &str,
    entry: &Address,
    size: int4,
    sites: &[crate::kuna_formatstring::ParkedFormatSite],
    discovered: &[(Address, crate::fspec::PrototypePieces)],
    purpose: DrivePurpose,
) -> KunaResult<Funcdata> {
    let mut overrides: Vec<(Address, crate::fspec::PrototypePieces)> = entry.get_space().map_or_else(Vec::new, |space| {
        sites.iter().map(|site| (Address::new(Rc::clone(space), site.callpoint), site.pieces.clone())).collect()
    });
    overrides.extend(discovered.iter().cloned());
    arch.format_override_callpoints = sites
        .iter()
        .map(|site| site.callpoint)
        .chain(discovered.iter().map(|(at, _)| at.get_offset()))
        .collect();
    decompile_func_full_with_override_dyn(
        arch,
        name,
        entry.clone(),
        size,
        &[],
        &[],
        &[],
        None,
        &[],
        &overrides,
        &[],
        purpose,
    )
}

/// The direct-callee statements whose callee lies on a call cycle with the root
/// or with another direct callee.
fn contract_cycles(
    root_entry: &Address,
    recovered: &[(Address, Option<Rc<crate::kuna_protoorder::RecoveredTypes>>, Vec<Address>)],
) -> HashSet<StatedKey> {
    let mut keys = HashSet::new();
    if let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(root_entry) {
        keys.insert(key);
    }
    for (entry, _, _) in recovered {
        if let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(entry) {
            keys.insert(key);
        }
    }
    let mut edges: HashMap<StatedKey, Vec<StatedKey>> = HashMap::new();
    if let Some(root) = crate::p4_calls::kuna_protoorder::stated_key(root_entry) {
        let out = recovered
            .iter()
            .filter_map(|(entry, _, _)| crate::p4_calls::kuna_protoorder::stated_key(entry))
            .collect();
        edges.insert(root, out);
    }
    for (entry, _, calls) in recovered {
        let Some(from) = crate::p4_calls::kuna_protoorder::stated_key(entry) else { continue };
        let out: Vec<StatedKey> = calls
            .iter()
            .filter_map(crate::p4_calls::kuna_protoorder::stated_key)
            .filter(|key| keys.contains(key))
            .collect();
        edges.entry(from).or_default().extend(out);
    }
    let mut cyclic = HashSet::new();
    for (entry, _, _) in recovered {
        let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(entry) else { continue };
        if reaches(&edges, key, key) {
            cyclic.insert(key);
        }
    }
    cyclic
}

fn reaches(edges: &HashMap<StatedKey, Vec<StatedKey>>, start: StatedKey, target: StatedKey) -> bool {
    let mut stack = edges.get(&start).cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    while let Some(next) = stack.pop() {
        if next == target {
            return true;
        }
        if seen.insert(next) {
            if let Some(out) = edges.get(&next) {
                stack.extend(out.iter().copied());
            }
        }
    }
    false
}

/// The full decompile drive: like [`decompile_func_with_symbols`] but also
/// applies a parsed-and-locked input/output prototype (`parse line extern
/// <decl>`) to the fresh `Funcdata` before the pipeline runs (C++
/// `Architecture::setPrototype` on the queried `Funcdata`).
///
/// The console captures the [`PrototypePieces`](crate::fspec::PrototypePieces)
/// at `parse line` and stashes them by name; the decompile rebuilds the IR, so
/// the lock must be re-applied to the fresh `funcp` here — the seed that lets
/// `ActionPrototypeTypes` force the typed input/output Varnodes and the type
/// plane (`ActionInferTypes`) flow from them.
pub fn decompile_func_full(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
    mapped_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4)],
    pending_proto: Option<&crate::fspec::PrototypePieces>,
) -> KunaResult<Funcdata> {
    decompile_func_full_with_override(arch, name, funcaddr, size, mapped_symbols, pending_proto, &[])
}

/// Like [`decompile_func_full`], but also seeds the per-function flow `Override`
/// (`override flow <addr> <type>`) before flow follows — see
/// [`build_and_follow_flow_with_override`].
#[allow(clippy::too_many_arguments)]
pub fn decompile_func_full_with_override(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
    mapped_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4)],
    pending_proto: Option<&crate::fspec::PrototypePieces>,
    flow_overrides: &[(Address, kuna_base::types::uint4)],
) -> KunaResult<Funcdata> {
    decompile_func_full_with_override_dyn(
        arch,
        name,
        funcaddr,
        size,
        mapped_symbols,
        &[],
        &[],
        pending_proto,
        flow_overrides,
        &[],
        &[],
        DrivePurpose::Batch,
    )
}

/// Like [`decompile_func_full_with_override`], but also re-seeds the console-added
/// dynamic (`map hash`) symbols (`(name, type, hashAddr, hash)`) into the rebuilt
/// local scope, so `ActionDynamicSymbols` can name the matched temporaries.
#[allow(clippy::too_many_arguments)]
pub fn decompile_func_full_with_override_dyn(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
    mapped_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4)],
    usepoint_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4, Address, bool)],
    dynamic_symbols: &[crate::database::DynamicSymbolSpec],
    pending_proto: Option<&crate::fspec::PrototypePieces>,
    flow_overrides: &[(Address, kuna_base::types::uint4)],
    proto_overrides: &[(Address, crate::fspec::PrototypePieces)],
    mapped_params: &[(int4, String, crate::fspec::ParameterPieces)],
    purpose: DrivePurpose,
) -> KunaResult<Funcdata> {
    decompile_func_full_with_override_dyn_prefollowed(
        arch,
        name,
        funcaddr,
        size,
        mapped_symbols,
        usepoint_symbols,
        dynamic_symbols,
        pending_proto,
        flow_overrides,
        proto_overrides,
        mapped_params,
        None,
        purpose,
    )
}

/// [`decompile_func_full_with_override_dyn`], but able to adopt a `Funcdata`
/// whose flow has **already been followed** instead of following it again.
///
/// The console runs `load function <name>` and then `decompile`, and each of
/// those followed the flow of the same function from scratch -- so a `kuna
/// decompile` paid the whole lift, including the per-jump-table
/// sub-decompilation, twice.  C++ has no such duplication: `IfcFuncload`
/// follows flow once and `IfcDecompile` re-runs the actions on *that*
/// `Funcdata` after `Architecture::clearAnalysis` (ifacedecomp.cc:889).
///
/// `prefollowed` is the caller's already-followed IR.  It is adopted verbatim,
/// so the caller is responsible for having followed flow with the SAME name,
/// entry, size, flow overrides and prototype overrides this call would have used
/// -- see `kuna_console::ifacedecomp` (`PristineFlow`), which only offers one
/// when every seed below is empty and nothing has run in between.  `None`
/// restores the build-and-follow behaviour every other caller has.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::mutable_key_type)]
pub fn decompile_func_full_with_override_dyn_prefollowed(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
    mapped_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4)],
    usepoint_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4, Address, bool)],
    dynamic_symbols: &[crate::database::DynamicSymbolSpec],
    pending_proto: Option<&crate::fspec::PrototypePieces>,
    flow_overrides: &[(Address, kuna_base::types::uint4)],
    proto_overrides: &[(Address, crate::fspec::PrototypePieces)],
    mapped_params: &[(int4, String, crate::fspec::ParameterPieces)],
    prefollowed: Option<Funcdata>,
    purpose: DrivePurpose,
) -> KunaResult<Funcdata> {
    decompile_func_full_with_objects(arch, name, funcaddr, size, mapped_symbols, usepoint_symbols, dynamic_symbols, pending_proto, flow_overrides, proto_overrides, mapped_params, prefollowed, &[], purpose)
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::mutable_key_type)]
pub fn decompile_func_full_with_objects(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
    mapped_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4)],
    usepoint_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4, Address, bool)],
    dynamic_symbols: &[crate::database::DynamicSymbolSpec],
    pending_proto: Option<&crate::fspec::PrototypePieces>,
    flow_overrides: &[(Address, kuna_base::types::uint4)],
    proto_overrides: &[(Address, crate::fspec::PrototypePieces)],
    mapped_params: &[(int4, String, crate::fspec::ParameterPieces)],
    prefollowed: Option<Funcdata>,
    object_assertions: &[crate::kuna_stackobjectasserts::ObjectAssertion],
    purpose: DrivePurpose,
) -> KunaResult<Funcdata> {
    let _drive = arch.kuna_drive_scope();
    let drive = |arch: &mut Architecture, prefollowed: Option<Funcdata>| {
        decompile_func_full_with_objects_inner(
            arch,
            name,
            funcaddr.clone(),
            size,
            mapped_symbols,
            usepoint_symbols,
            dynamic_symbols,
            pending_proto,
            flow_overrides,
            proto_overrides,
            mapped_params,
            prefollowed,
            object_assertions,
            purpose,
        )
    };
    let (mba, twin) = (arch.simplifies_mba(), crate::p8_structure::kuna_outlinecall::wanted(arch));
    if !mba && !twin {
        return drive(arch, prefollowed);
    }
    let staged = (
        arch.kuna_pending_name_recs.clone(),
        arch.kuna_pending_dyn_recs.clone(),
        arch.kuna_pending_proto_model.clone(),
    );
    let before = crate::kuna_mba::Before::take(arch, &funcaddr);
    let again = |arch: &mut Architecture| {
        (arch.kuna_pending_name_recs, arch.kuna_pending_dyn_recs, arch.kuna_pending_proto_model) = staged.clone();
        drive(arch, None)
    };
    let shorter = |arch: &mut Architecture, first: Funcdata| {
        if mba { crate::kuna_mba::unless_it_prints_longer(arch, first, &before, again) } else { Ok(first) }
    };
    let first = drive(arch, prefollowed)?;
    let fd = shorter(arch, first)?;
    // (kuna `outline twin`) Only a function decompiled to be printed.
    if !twin || !arch.kuna_drive_publishes() || CONTRACT_DEPTH.with(|d| d.get()) != 0 {
        return Ok(fd);
    }
    Ok(crate::p8_structure::kuna_outlinecall::with_calls(arch, fd, &before, |arch| {
        let first = again(arch)?;
        shorter(arch, first)
    }))
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::mutable_key_type)]
fn decompile_func_full_with_objects_inner(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
    mapped_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4)],
    usepoint_symbols: &[(String, std::rc::Rc<crate::dtype::Datatype>, Address, kuna_base::types::uint4, Address, bool)],
    dynamic_symbols: &[crate::database::DynamicSymbolSpec],
    pending_proto: Option<&crate::fspec::PrototypePieces>,
    flow_overrides: &[(Address, kuna_base::types::uint4)],
    proto_overrides: &[(Address, crate::fspec::PrototypePieces)],
    mapped_params: &[(int4, String, crate::fspec::ParameterPieces)],
    prefollowed: Option<Funcdata>,
    object_assertions: &[crate::kuna_stackobjectasserts::ObjectAssertion],
    purpose: DrivePurpose,
) -> KunaResult<Funcdata> {
    use crate::p6_variables::kuna_storereach::StoreWalks;
    crate::kuna_armfloatreturn::park_float_library_prototypes(arch);
    // (kuna decompile-all watchdog) Arm the per-function deadline from the
    // driver-set budget (`kuna decompile-all --max-fn-seconds N` sets
    // `kuna_fn_budget`, `decomp_dbg --max-fn-seconds N` the process default;
    // every other path leaves both unset, so this is a `None` assignment and the
    // pipeline below is structurally unchanged).  The budget
    // covers the whole drive — flow-follow (incl. the jumptable sub-pipeline)
    // and the action pipeline — and is consulted cooperatively at the action /
    // rule-pool / heritage loop boundaries.
    //
    // A memory limit (`--max-fn-memory`) arms too: with no wall-clock budget
    // its deadline is a year out, so the same probes run and ask about memory.
    let outer_deadline = arch.kuna_fn_deadline;
    let memory = arch.kuna_drive_publishes().then(crate::kuna_fnmemory::Armed::enter);
    let now = std::time::Instant::now();
    let followed = prefollowed.as_ref().map_or(std::time::Duration::ZERO, Funcdata::flow_spent);
    let requested_deadline = match fn_budget(arch) {
        Some(budget) => Some(now + budget.saturating_sub(followed)),
        None if memory.as_ref().is_some_and(|guard| guard.is_armed()) => Some(now + MEMORY_ONLY_HORIZON),
        None => None,
    };
    arch.kuna_fn_deadline = match (outer_deadline, requested_deadline) {
        (Some(outer), Some(requested)) => Some(outer.min(requested)),
        (outer, requested) => outer.or(requested),
    };
    let drive_deadline = arch.kuna_fn_deadline;
    let _deadline_scope = DeadlineScope::enter(drive_deadline);
    // (ghidra-mode, Phase 4) Take the staged name recommendations UP FRONT so
    // an early flow failure can never leak them into a later drive.
    let staged_name_recs = std::mem::take(&mut arch.kuna_pending_name_recs);
    let staged_dyn_recs = std::mem::take(&mut arch.kuna_pending_dyn_recs);
    let staged_proto_model = arch.kuna_pending_proto_model.take();
    let prior_names = arch.kuna_prior_names.clone();
    let record_names = arch.kuna_record_names;
    // (kuna `elfmain`, `machomain`) The C runtime's declaration for this function
    // when it is an executable's own `main` (symbol-named, or the Mach-O
    // `LC_MAIN` convention's) that no other stream declares.
    let image_apple = arch.image_apple;
    let elfmain_rt = match &arch.elfmain_main_decl {
        Some((at, pieces))
            if pending_proto.is_none()
                && at.get_offset() == funcaddr.get_offset()
                && arch.symboltab.function_proto_pieces_across_scopes(&funcaddr).is_none() =>
        {
            arch.default_fp().and_then(|m| {
                crate::kuna_elfmaindecl::Runtime::new(pieces, m, arch.types(), arch.manage())
            })
        }
        _ => None,
    };
    // (kuna `swifttypes`) The register-pinned parameters the analysis tier
    // declared for this function, behind the console's own `map param`s.
    let mapped_params: Vec<(int4, String, crate::fspec::ParameterPieces)> =
        match arch.loader_param_locks.get(&funcaddr) {
            Some(locks) if pending_proto.is_none() => locks
                .iter()
                .filter(|(i, _, _)| !mapped_params.iter().any(|(j, _, _)| j == i))
                .cloned()
                .chain(mapped_params.iter().cloned())
                .collect(),
            _ => mapped_params.to_vec(),
        };
    let mapped_params = mapped_params.as_slice();
    let input_hints = arch.loader_input_hints.get(&funcaddr).cloned();
    let mut callees_read = false;
    let mut attempt = |prefollowed: Option<Funcdata>,
                       guard: StoreGuard,
                       every: bool,
                       walks: StoreWalks,
                       narrow: bool,
                       zero_runs: bool,
                       withdrawn: Option<&Option<String>>,
                       condstmts_seed: &std::collections::BTreeSet<Address>,
                       elfmain: Option<&crate::kuna_elfmaindecl::Runtime>,
                       latch_join: bool,
                       latch_thread: bool,
                       chain_any: bool|
     -> KunaResult<Funcdata> {
        // Kept for the parked-prototype lookup below (the flow build consumes the
        // address).
        let entry_addr = funcaddr.clone();
        let mut fd = match prefollowed {
            Some(fd) => fd,
            None => build_and_follow_flow_with_override_and_protos(
                arch,
                name,
                funcaddr.clone(),
                size,
                flow_overrides,
                proto_overrides,
            )?,
        };
        crate::kuna_stackobjectasserts::seed(&mut fd, object_assertions);
        fd.seed_prior_names(prior_names.clone());
        fd.set_kuna_record_names(record_names);
        fd.follow_stack_store_walks(walks);
        fd.set_stack_store_guard(guard);
        if !every {
            fd.guard_written_slots();
        }
        if narrow {
            fd.narrow_stack_store_guard();
        }
        if !zero_runs {
            fd.withdraw_zero_runs();
        }
        if withdrawn.is_some() {
            fd.withdraw_stack_alloc();
        }
        fd.set_condstmts_seed(condstmts_seed.clone());
        fd.kuna_latch_join_withdrawn = !latch_join;
        fd.kuna_latch_thread_withdrawn = !latch_thread;
        fd.set_chainfold_withdrawn(!chain_any);
        // The prototype the function is decompiled *against*. Two sources, in
        // precedence order:
        //
        //  1. `pending_proto` — a prototype the operator declared for this run
        //     (`parse line extern ...`). An explicit declaration always wins.
        //  2. The prototype parked on this function's own global FunctionSymbol.
        //     That is where the DWARF pass's recovered `DW_TAG_subprogram`
        //     signature lands (`set_function_prototype_pieces`), and where the
        //     library-prototype table lands for a named libc function.
        //
        // Source 2 used to be read *only* by a CALLER — `ActionDefaultParams`
        // copies a callee's parked prototype into the call site, so `fmt(FILE*,
        // char const*)` typed its arguments correctly at every call — while the
        // function's own decompile ignored it and re-derived everything from data
        // flow. So `main`, fully described by `.debug_info` as
        // `int main(int argc, char **argv)`, rendered `undefined16 main(uint4
        // a0, void *a1)`: the recovered signature existed and was thrown away.
        //
        // Applying it locks the inputs and the output, which is also what
        // collapses the bogus wide return. With no locked output,
        // `ActionPrototypeTypes` turns on return recovery, `Heritage::guard_returns`
        // registers a trial per output register the model characterizes (x86-64
        // gcc: RAX *and* RDX), and the cspec's `join_dual_class` output rule
        // accepts the consecutive pair as one 16-byte return — materialized as
        // `PIECE(RDX,RAX)` and typed `undefined16`, with the never-written RDX half
        // picking up an uninitialized stack slot. A known `int` return skips that
        // machinery entirely.
        //
        // (kuna `cppproto`) Resolved across ALL scopes, not just the global one: a
        // demangled C++ function is filed under its namespace/class scope, so a
        // global-only lookup never finds the prototype the DWARF C++ arm parked on
        // `Account::deposit`. Inert for every prototype parked by NAME (that path
        // resolves through the global scope, so it can only reach global symbols).
        let recovered_proto = if pending_proto.is_none() {
            arch.symboltab.function_proto_pieces_across_scopes(&entry_addr).cloned()
        } else {
            None
        };
        // Apply the resolved prototype to the fresh funcp (the input-param
        // recovery SEED): after this the inputs/output are type-locked, so
        // ActionPrototypeTypes forces the typed Varnodes.
        let combined_proto = crate::p4_calls::kuna_inputstorage::merge_mapped(
            pending_proto.or(recovered_proto.as_ref()), mapped_params,
        );
        if let Some(pieces) = combined_proto.as_deref() {
            // (ghidra-mode, Phase 4) A host-declared model rides with the
            // pieces so parameter storage is assigned under the SAME
            // convention the database committed (see
            // `Architecture::kuna_pending_proto_model`); `None` everywhere
            // else keeps the architecture default.  Standalone, the same slot
            // carries a convention the declaration itself named
            // (`void * __stdcall f(...)`), so the function decompiles under the
            // convention it was declared with rather than the default one, and
            // one that names none follows the image's float convention.
            let declared_model = staged_proto_model
                .clone()
                .or_else(|| fd.get_arch().callee_proto_model(&entry_addr))
                .or_else(|| crate::kuna_armfloatreturn::declared_helper_model(fd.get_arch(), &pieces.name))
                .or_else(|| crate::kuna_typedcallabi::undeclared_model(fd.get_arch(), pieces));
            fd.apply_locked_prototype_with_model(pieces, declared_model)?;
            fd.kuna_stated_entry = pending_proto.is_none() && arch.is_stated_entry(&entry_addr);
        } else if let Some(rt) = elfmain {
            // (kuna `elfmain`) Lock the `int` return alone; the inputs stay
            // unlocked and take the runtime's names and types only as far as
            // their own recovery goes (`kuna_elfmaindecl`).
            // (kuna `machomain`) Except those of a Mach-O's that takes them locked.
            let through = if image_apple { crate::kuna_mainargs::seed(arch, &mut fd, &rt.slots) } else { None };
            let stated = through.filter(|_| !rt.is_locked()).map(|through| rt.stated(through));
            let rt = stated.as_ref().unwrap_or(rt);
            fd.apply_locked_prototype_with_model(&rt.output, None)?;
            if !rt.is_locked() {
                fd.get_func_proto_mut().set_input_lock(false);
                fd.kuna_set_elfmain(Some(rt.fresh()));
            }
        } else if let Some(model) =
            fd.get_arch().bound_proto_model(&entry_addr)
        {
            // (kuna) A convention bound without a signature: the parameters
            // are recovered under it, and the hinted ones named and typed.
            let proto = fd.get_func_proto_mut();
            proto.set_model(Some(model));
            proto.set_model_lock(true);
            fd.kuna_set_input_hints(input_hints.clone());
        } else if input_hints.is_some() {
            // (kuna) Hints under the default convention: an Objective-C
            // direct method's `self`.
            fd.kuna_set_input_hints(input_hints.clone());
        }
        if let Some(expop) = arch.symboltab.function_extra_pop_across_scopes(&entry_addr) {
            fd.get_func_proto_mut().set_extra_pop(expop);
        }
        let go_string_input = if arch.analysis_godwarfsig
            && arch.image_linux_elf
            && arch.archid == "x86:LE:64:default:golang"
            && arch.source_lang_detected.is_go()
            && arch.source_lang().is_go()
            && pending_proto.is_none()
            && mapped_params.is_empty()
            && staged_proto_model.is_none()
        {
            arch.symboltab.function_go_string_input(&entry_addr)
                .filter(|formal| formal.matches(fd.get_func_proto()))
                .cloned()
        } else {
            None
        };
        fd.set_go_string_input(go_string_input);
        // Re-seed any console `map param <i> <addr> <typedecl>` storage locks (lost
        // when the IR is rebuilt, like `pending_proto`/`mapped_symbols`).  This makes
        // the rebuilt proto input-locked so `ActionPrototypeTypes` forces the typed
        // input Varnode (C++ `IfcMapParam` writes straight onto the live FuncProto).
        fd.apply_mapped_params(mapped_params);
        if pending_proto.is_none() && recovered_proto.is_some() && mapped_params.is_empty()
            && staged_proto_model.is_none() && arch.analysis_godwarfsig
        {
            fd.kuna_go_receiver = arch.symboltab.go_pointer_receiver(&entry_addr)
                .filter(|receiver| receiver.symbol == fd.get_display_name()
                    && receiver.matches(arch, fd.get_func_proto()))
                .cloned();
        }
        // Re-seed the console-mapped symbols (lost when the IR is rebuilt).
        fd.seed_mapped_symbols(mapped_symbols);
        // Re-seed the usepoint-scoped console symbols (the register-storage
        // `type varnode %REG(pc)` symbols, e.g. retstruct's `tmp`) WITH their use
        // address so `linkSymbol`'s usepoint query binds them at the scoped read.
        fd.seed_usepoint_symbols(usepoint_symbols);
        // Re-seed the console-added dynamic (`map hash`) symbols (likewise lost).
        fd.seed_dynamic_symbols(dynamic_symbols);
        // (ghidra-mode, Phase 4) Seed the staged name recommendations (the
        // host `<localdb>`'s rename-only locals — C++ `nameRecommend`
        // entries); empty everywhere outside ghidra mode.
        if !staged_name_recs.is_empty() {
            fd.seed_name_recommendations(&staged_name_recs);
        }
        if !staged_dyn_recs.is_empty() {
            fd.seed_dynamic_recommendations(&staged_dyn_recs);
        }
        // (kuna `rustabi`) Take the callee-body probe the call-output seam needs.
        // The per-function handle the pipeline runs against carries no
        // translator, so this is the last point the callee's instructions can be
        // read at all; inert unless `option rustabi` is live for this image.
        crate::kuna_rustabi::seed_callee_return_writes(arch, &mut fd);
        // (kuna `bejoin evidence`) Take the wide-return verdicts for the
        // function and its direct callees, read off their instructions while
        // the translator is reachable; inert unless the model joins its pair
        // high word first.
        crate::kuna_bejoin::seed_wide_returns(arch, &mut fd);
        crate::p4_calls::kuna_callwide::seed(arch, &mut fd);
        crate::p4_calls::kuna_gochanrecv::seed(arch, &mut fd);
        // (kuna `calleedeadarg`) Take the callee entry-liveness probe the
        // input-trial scoring seam consults, for the same reason and at the same
        // point.
        crate::p4_calls::kuna_calleedeadarg::seed_callee_entry_dead(arch, &mut fd);
        crate::p4_calls::kuna_preparedreturn::seed(arch, &mut fd);
        // (kuna `swiftcall`) Which direct callees do not read `swiftself`, for
        // the stale-`self` test at the same seam.
        crate::kuna_swiftcall::seed_self_readers(arch, &mut fd);
        // (kuna `zerofillreturn`) Mark the zero fills of narrow vector-register
        // writes while the p-code is still as lifted; heritage splits a 128-bit
        // write into the same lanes.
        crate::p4_calls::kuna_zerofillreturn::seed(&mut fd);
        // (kuna `wordreturn`) And the small constants an instruction writes
        // into the whole return register, which read like 32-bit writes once
        // lifted.
        crate::p4_calls::kuna_wordreturn::seed(arch, &mut fd);
        // (kuna `slotbarrier`) And which instructions read memory atomically.
        crate::p3_dataflow::kuna_slotbarrier::seed(arch, &mut fd);
        // (kuna `protoorder` single-function drive) A `kuna decompile` of one
        // function has no callee-first run behind it, so it may state the
        // prototypes of the direct callees its own call sites pass preferred-split
        // storage to.  The FACT is the call's active-input trial storage, which
        // only exists once heritage and `ActionActiveParam` have run, so the
        // pipeline pauses there and `run_pipeline` does the recovery.  Batch
        // surfaces own their schedule and never arm it; inert under `protoorder
        // off` and on a spec that states no `<prefersplit>`.
        fd.kuna_set_callee_contract_armed(
            purpose == DrivePurpose::SingleFunction
                && CONTRACT_DEPTH.with(|d| d.get()) == 0
                && arch.protoorder.is_on()
                && arch.has_split_records(),
        );
        // (kuna `protoorder`) A drive with no callee-first run behind it states
        // the prototype of each callee the function tail-calls before its own
        // pipeline runs.
        if !std::mem::replace(&mut callees_read, true) {
            bootstrap_callee_tree(arch, &fd, purpose);
        }
        if (purpose == DrivePurpose::SingleFunction || arch.kuna_tail_callee_batch)
            && CONTRACT_DEPTH.with(|d| d.get()) == 0
        {
            bootstrap_tail_callees(arch, &fd, purpose);
        }
        // (kuna `protoorder types`) The parameter types callees decompiled earlier stated.
        crate::p4_calls::kuna_protoorder::seed_protoorder_types(arch, &mut fd);
        // (kuna `passthrough`) And the return values returned callees stated.
        crate::p4_calls::kuna_passthrough::seed_returned_outputs(arch, &mut fd);
        // (kuna `callrettype`) And the return types they stated.
        crate::p4_calls::kuna_callrettype::seed(arch, &mut fd);
        crate::p4_calls::kuna_narrowret::seed(arch, &mut fd);
        // (kuna `voidret`) The return storage its callers read, when it is due.
        crate::p4_calls::kuna_voidret::seed(arch, &mut fd);
        // (kuna `calleevote`) What every caller of this function passes.
        crate::p4_calls::kuna_calleevote::seed(arch, &mut fd);
        // (kuna `structmerge flow`) The record unions its parameters take.
        crate::kuna_structflow::seed(arch, &mut fd);
        // (kuna `narrowargs callers`) The parameters every caller passes narrow.
        crate::p4_calls::kuna_callerargs::seed(arch, &mut fd);
        // (kuna `elemptr`) The globals another function of the batch disagrees about.
        crate::kuna_elemptr::seed(arch, &mut fd);
        // The call-guard seam's view of the same decode: the registers the
        // callee is proven NOT to write.
        crate::p4_calls::kuna_calleepreserves::seed_callee_preserves(arch, &mut fd);
        crate::kuna_entryregister::seed(arch, &mut fd);
        crate::kuna_calleememory::seed(arch, &mut fd);
        // Report a pass panic as a per-function failure at the driver boundary.
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_pipeline(arch, &mut fd, "decompile")
        }));
        match res {
            Ok(r) => {
                r?;
                crate::p8_structure::kuna_outlinecall::unlock_result(arch, &mut fd);
                if let Some(Some(note)) = withdrawn {
                    fd.warning_header(note);
                }
                Ok(fd)
            }
            Err(payload) => {
                let msg = panic_message(payload);
                Err(budget_error(arch).unwrap_or_else(|| {
                    kuna_base::error::KunaError::lowlevel(format!(
                        "decompile pipeline reached an un-ported seam (LOSS-131): {msg}"
                    ))
                }))
            }
        }
    };
    let mut prefollowed = prefollowed;
    // (kuna `condfold auto`) A function whose fold of a chain into an ordinary
    // block still prints a goto is decompiled again without such folds; the copy
    // with fewer gotos wins, the second on a tie.
    let mut chain_any = true;
    let mut relaxed: Option<(KunaResult<Funcdata>, int4)> = None;
    // (kuna `stackstoreguard`) Once the whole-window analysis spoiled, the
    // function's later reanalyses start from the four-element one.
    let mut wide_spoiled = false;
    // (kuna `stackstoreguard`) Likewise without runs over the zero stores after an
    // array, once a layout with one spoiled at that window.
    let mut zero_runs = true;
    // (kuna `machomain`) What was left of the budget when the kept run ended.
    let mut render_left = None;
    let result = loop {
        // (kuna `elfmain`) A `main` whose finished declaration is not exactly what the
        // runtime seed typed and named is decompiled again without the seed. (kuna
        // `machomain`) A Mach-O's is decompiled again with the declaration locked
        // through the last argument it reads, if there is time for it; the first
        // run's result is kept where that fails, and its time to print either way.
        let mut elfmain = elfmain_rt.clone();
        let mut first_main = None;
        let result = loop {
            // (kuna `dedupitetail latch`) A function whose joined loop latch prints
            // gotos is decompiled again without the join; the copy with fewer gotos wins.
            let mut joined: Option<(KunaResult<Funcdata>, int4)> = None;
            // (kuna `dedupitetail thread`) A function where a latch test was put
            // back is decompiled again without it; the first copy is kept only when
            // it prints fewer loops and no more gotos.
            let mut threaded: Option<(KunaResult<Funcdata>, (usize, int4))> = None;
            let mut thread_judged = false;
            let mut result = loop {
                let latch_join = joined.is_none();
                let latch_thread = latch_join && threaded.is_none() && !thread_judged;
                // (kuna `stackstoreguard`) A function whose final layout spoiled what the
                // guard needs is analyzed again from scratch with an unbounded store's
                // window cut to four elements, when the whole window reached past them,
                // and otherwise (or when that spoils too) as `next_guard` says. First of all,
                // where a guard went over a pointer the analysis could not follow, it is
                // analyzed again with that pointer's walk (`pointer_walk`) and the cut
                // window, and once more with the array it walks laid out
                // (`recover_backing`); if that spoils, the steps go on from the analysis without walks. An
                // analysis that guarded every slot is first repeated with the guard on the slots
                // written by name alone, unless the layout spoils that one too, so that no step gives those
                // up for the others. Before each
                // of these steps a function with a run over the zero stores after an array
                // is tried without runs, so a run never weakens the guard. (kuna
                // `stackalloc`) So is one whose allocation recovery changed the analysis
                // but declined, keeping only the reason. (kuna `condstmts`) A function
                // whose final structure folded a block over the cap is analyzed again
                // with that block complex from the first structuring on. Every analysis
                // a reattempt yields is checked again for all three.
                let mut seed = std::collections::BTreeSet::new();
                let mut guard = StoreGuard::default();
                let mut every = true;
                let mut walks = StoreWalks::Off;
                let mut walked = false;
                let mut narrow = wide_spoiled;
                let mut withdrawn: Option<Option<String>> = None;
                let mut reattempts = 0;
                let mut result =
                    attempt(prefollowed.take(), guard, every, walks, narrow, zero_runs, None, &seed, elfmain.as_ref(), latch_join, latch_thread, chain_any);
                loop {
                    let Ok(fd) = &result else { break };
                    // A failed guard or withdrawal reattempt replaces the analysis (a
                    // declined one stopped early); a failed structuring retry keeps it.
                    // The guard is judged only before the first structuring retry.
                    let next_seed = || crate::p8_structure::kuna_condstmts::next_seed(fd);
                    let replace_on_error =
                        if reattempts == 0
                            && guard != StoreGuard::Off
                            && (fd.stack_store_guard_spoiled() || (!walked && fd.unfollowed_store_seen()))
                        {
                            if every && fd.stack_store_guard_spoiled() && !fd.named_slots_spoiled() {
                                every = false;
                            } else {
                                every = true;
                                if walks == StoreWalks::Followed {
                                    walks = StoreWalks::LaidOut;
                                } else if walks == StoreWalks::LaidOut {
                                    walks = StoreWalks::Off;
                                } else if !walked && fd.unfollowed_store_seen() {
                                    walks = StoreWalks::Followed;
                                    walked = true;
                                } else if zero_runs && fd.zero_run_seen() {
                                    zero_runs = false;
                                } else if !narrow && fd.stack_store_guard_widened() {
                                    narrow = true;
                                    wide_spoiled = true;
                                    zero_runs = true;
                                } else {
                                    guard = next_guard(fd, guard);
                                }
                            }
                            true
                        } else if withdrawn.is_none() && fd.stack_alloc_spoiled().is_some() {
                            withdrawn = fd.stack_alloc_spoiled().map(|note| note.map(str::to_owned));
                            true
                        } else if let Some(next) = (reattempts
                            < crate::p8_structure::kuna_condstmts::MAX_REATTEMPTS)
                            .then(next_seed)
                            .flatten()
                        {
                            seed = next;
                            reattempts += 1;
                            false
                        } else {
                            break;
                        };
                    match attempt(None, guard, every, walks, narrow || walks != StoreWalks::Off, zero_runs, withdrawn.as_ref(), &seed, elfmain.as_ref(), latch_join, latch_thread, chain_any) {
                        Err(_) if walks != StoreWalks::Off => walks = StoreWalks::Off,
                        Err(_) if !replace_on_error => break,
                        next => result = next,
                    }
                }
                if latch_thread {
                    if let Some(shape) = result.as_ref().ok().and_then(crate::p8_structure::kuna_latchthread::threaded_shape) {
                        threaded = Some((result, shape));
                        continue;
                    }
                } else if let Some((first, shape)) = threaded.take() {
                    thread_judged = true;
                    let keep = match &result {
                        Ok(plain) => crate::p8_structure::kuna_latchthread::keep_threaded(shape, plain),
                        Err(_) => true,
                    };
                    if keep {
                        result = first;
                    }
                }
                match joined.take() {
                    None => match result.as_ref().ok().and_then(crate::p8_structure::kuna_latchjoin::joined_gotos) {
                        Some(with) if with > 0 => joined = Some((result, with)),
                        _ => break result,
                    },
                    Some((first, with)) => {
                        break match &result {
                            Ok(plain) if crate::p8_structure::kuna_latchjoin::fewer_gotos(plain, with) => result,
                            _ => first,
                        }
                    }
                }
            };
            if let Some(rt) = elfmain.take() {
                if let Some(first) = first_main.take() {
                    if result.is_err() {
                        result = first;
                    }
                } else if let Some(fd) = result.as_ref().ok().filter(|_| image_apple) {
                    let left = drive_deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
                    elfmain = crate::kuna_elfmaindecl::restated(&rt, fd)
                        .filter(|_| crate::kuna_elfmaindecl::rerun_fits(now.elapsed() + followed, left));
                    if elfmain.is_some() {
                        render_left = left;
                        first_main = Some(result);
                        continue;
                    }
                } else if !result.as_ref().is_ok_and(crate::kuna_elfmaindecl::settled) {
                    continue;
                }
            }
            break result;
        };
        match relaxed.take() {
            None => match result.as_ref().ok().and_then(crate::p8_structure::kuna_fatalchain::late_gotos) {
                Some(with) => {
                    relaxed = Some((result, with));
                    chain_any = false;
                }
                None => break result,
            },
            Some((first, with)) => {
                break match &result {
                    Ok(plain) if crate::p2_lift::kuna_loweredswitchkeep::printed_gotos(plain) <= with => result,
                    _ => first,
                }
            }
        }
    };
    // (kuna decompile-all watchdog) Disarm the deadline once the drive is over so
    // no later, non-drive pipeline run (console sub-queries) consults a stale one;
    // what is left of it goes with the function to bound its rendering.
    let left =
        arch.kuna_fn_deadline.map(|d| d.saturating_duration_since(std::time::Instant::now())).max(render_left);
    arch.kuna_fn_deadline = outer_deadline;
    result.and_then(|mut fd| {
        crate::kuna_stackobjectasserts::validate(&fd).map_err(KunaError::lowlevel)?;
        fd.set_render_budget(left);
        Ok(fd)
    })
}

/// (kuna) Build the IR for `name` and run a **named reduced pipeline** variant
/// over it as a sub-query (C++ `IfcKunaPipeline::execute`).
///
/// Mirrors [`decompile_func_full_with_override_dyn`] but installs the named
/// action group (`normalize`/`paramid`/`register`/`firstpass`/`jumptable`)
/// instead of `decompile`, runs it once (no cross-flow restart loop — a reduced
/// variant has no restart group), then restores `decompile` as the current root
/// (the C++ save/switch/perform/restore around `allacts.setCurrent`).  The
/// resulting [`Funcdata`] holds whatever IR the reduced pipeline produced (for
/// `normalize`, no `sblocks` — `quality` then hits its `hasNoStructBlocks`
/// guard).  Stub aborts degrade to a recoverable `Err`, like the full drive.
pub fn run_named_pipeline_variant(
    arch: &mut Architecture,
    name: &str,
    funcaddr: Address,
    size: int4,
    variant: &str,
) -> KunaResult<Funcdata> {
    let mut fd = build_and_follow_flow(arch, name, funcaddr, size)?;
    if variant == "jumptable" && !fd.get_func_proto().has_model() {
        fd.get_func_proto_mut().set_model(arch.default_fp().cloned());
    }
    let saved = arch.allacts.get_current_name().to_string();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        arch.allacts.set_current(variant)?;
        let mut ctx = ActionContext::new();
        let root = arch
            .allacts
            .get_current_mut()
            .ok_or_else(|| KunaError::lowlevel(format!("no current {variant} action")))?;
        root.reset(&mut fd);
        let r = root.perform(&mut fd, &mut ctx);
        if let Some(error) = ctx.error {
            return Err(error);
        }
        if let Some(error) = fd.kuna_call_mechanisms.failure.as_ref() {
            return Err(KunaError::lowlevel(error.clone()));
        }
        if r < 0 {
            return Err(KunaError::lowlevel(format!(
                "{variant} pipeline hit a breakpoint"
            )));
        }
        Ok(())
    }));
    // Restore the root action regardless of outcome (C++ restores setCurrent).
    let _ = arch.allacts.set_current(&saved);
    match res {
        Ok(Ok(())) => Ok(fd),
        Ok(Err(e)) => Err(e),
        Err(payload) => Err(KunaError::lowlevel(format!(
            "{variant} pipeline reached an un-ported seam: {}",
            panic_message(payload)
        ))),
    }
}

/// Best-effort extraction of a panic payload's message (the `panic!` string),
/// for surfacing an un-ported-stub abort as a recoverable [`KunaError`].
///
/// Takes the `catch_unwind` payload **by value**: a `&Box<dyn Any + Send>`
/// unsize-coerces to the *box itself* as the `Any`, so every `downcast` against
/// the payload types silently fails and the message is lost (the bug this
/// signature makes unwritable).
fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    match payload.downcast::<&'static str>() {
        Ok(s) => (*s).to_string(),
        Err(payload) => match payload.downcast::<String>() {
            Ok(s) => *s,
            Err(_) => "panic with non-string payload".to_string(),
        },
    }
}

/// Render `fd` to C text (C++ `IfcPrintC::execute` -> `print->docFunction(fd)`).
///
/// Drives [`PrintC::doc_function_full`] over the analyzed [`Funcdata`]: the
/// signature shell (recovered return type) plus the **structured-block body**
/// (the if/else hierarchy + per-statement RPN expressions) when `sblocks` is
/// present.
///
/// ## The W10 (`w10-structure-printbody`) closure
///
/// `ActionBlockStructure` now seeds `sblocks` (the cross-arena `build_copy` +
/// `CollapseStructure`), `ActionMarkExplicit`/`ActionMarkImplied` classify the
/// Varnodes, and the IR-coupled body driver
/// ([`PrintC::emit_function_body`](crate::printc::PrintC::emit_function_body))
/// walks the structured tree emitting real statements (`if (cond) { … }`,
/// assignments, `return`) through the ported RPN engine.  The remaining gap to
/// full byte-parity is the **next analysis layer**, not the printer:
///
///   * the recovered local **names** (`v1`) need Merge/HighVariable + the naming
///     pass (a Varnode with no bound Symbol falls back to its register / global
///     `dat_<addr>` name here — faithful `pushVnExplicit`);
///   * the **comparison/branch direction** (`dat_52 <= 10` vs the un-joined
///     `10 < dat_52`) needs `ActionNodeJoin`/`ConditionalJoin` + the
///     present-compare canonicalization to collapse the two-compare boolean
///     pattern into one `INT_LESSEQUAL`;
///   * the return-type / local-decl text needs the proto store + symbol scope.
///
/// The structure of the body — the if/else hierarchy, the statement sequence,
/// the operator expressions — is fully driven here and generalizes across the
/// corpus (real `if` statements now emit for boolless / ccmp / condconst /
/// condexesub / skipnext2 / promotecompare).
pub fn print_c(arch: &mut Architecture, fd: &Funcdata) -> String {
    let cookie_calls = exact_cookie_call_evidence(fd, arch);
    // Drive the IR-coupled body emitter (C++ `IfcPrintC::execute` ->
    // `print->docFunction(fd)`): the real signature (recovered return type) plus
    // the structured-block body (the if/else hierarchy + per-statement RPN
    // expressions) when `sblocks` is present.  `doc_function_full` needs both the
    // printer (`arch.print_mut()`) and the architecture (for register-name
    // resolution); `with_print` splits the borrows.
    arch.with_print(|printer, arch| {
        if cookie_calls.is_empty() {
            printer.doc_function_full(fd, arch)
        } else {
            let (out, mut markup) =
                printer.doc_function_full_with_statement_provenance(fd, arch);
            rewrite_cookie_literal_returns(out, &cookie_calls, &mut markup)
        }
    })
}

/// Inline the caller's literal return assignment across a checker call only
/// when P7 recorded that exact call occurrence as an MSVC `/GS` cookie check.
/// Return-tail duplication can render one shared p-code tail in several
/// structured leaves; the tied return register then prints as
/// `v = K; checker(); return v;` even though the exact call proof already
/// established that the checker preserves ABI output storage. Keeping the line
/// slot blank preserves line numbering, while moving the assignment line's
/// markup associations onto the return line keeps the synthesized literal tied
/// to the instruction that produced it.
///
/// This is deliberately a final presentation rule: the three adjacent lines,
/// the same local on assignment and return, a literal 0/1, a complete standalone
/// call statement, and that line's exact marked call `opref` must all agree. A
/// same-named unmarked call, trailing expression/statement, intervening
/// statement, non-literal value, or absent P7 evidence leaves the text
/// byte-for-byte unchanged.
fn exact_cookie_call_evidence(
    fd: &Funcdata,
    arch: &Architecture,
) -> BTreeMap<u64, BTreeSet<String>> {
    let mut calls = BTreeMap::<u64, BTreeSet<String>>::new();
    for i in 0..fd.num_calls() {
        let call = fd.get_call_specs(i);
        let Some(op) = fd.obank().get(call.get_op()) else { continue };
        if !fd.get_override().is_msvc_cookie_call(op.get_addr()) {
            continue;
        }
        let names = calls.entry(op.get_time() as u64).or_default();
        if !call.get_name().is_empty() {
            names.insert(call.get_name().to_string());
        }
        let printed = call.fspec_printed_name(arch.kuna_name_style());
        if !printed.is_empty() {
            names.insert(printed);
        }
    }
    calls.retain(|_, names| !names.is_empty());
    calls
}

/// True only for one complete call expression statement. A trailing `//`
/// printer annotation is harmless, but any expression or second statement
/// after the matching close parenthesis is a refusal.
fn is_exact_call_statement(line: &str, callee: &str) -> bool {
    let trimmed = line.trim();
    let code = match trimmed.split_once("//") {
        Some((before, _)) => before.trim_end(),
        None => trimmed,
    };
    let Some(expression) = code.strip_suffix(';').map(str::trim_end) else {
        return false;
    };
    let Some(rest) = expression.strip_prefix(callee) else {
        return false;
    };
    if !rest.starts_with('(') {
        return false;
    }

    let mut depth = 0usize;
    for (index, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                let Some(next_depth) = depth.checked_sub(1) else {
                    return false;
                };
                depth = next_depth;
                if depth == 0 && index + ch.len_utf8() != rest.len() {
                    return false;
                }
            }
            // Quotes and statement delimiters need a C parser to interpret
            // safely. The `/GS` checker arguments do not need them, so decline.
            '\'' | '"' | ';' | '{' | '}' => return false,
            _ => {}
        }
    }
    depth == 0
}

fn rewrite_cookie_literal_returns(
    text: String,
    calls: &BTreeMap<u64, BTreeSet<String>>,
    markup: &mut crate::prettyprint::MarkupProvenance,
) -> String {
    rewrite_cookie_literal_returns_with_edits(text, calls, markup).0
}

/// [`rewrite_cookie_literal_returns`], also returning each line pair it
/// rewrote so a token stream of the same render can follow
/// ([`crate::kuna_srcmap::apply_cookie_rewrites`]).
fn rewrite_cookie_literal_returns_with_edits(
    text: String,
    calls: &BTreeMap<u64, BTreeSet<String>>,
    markup: &mut crate::prettyprint::MarkupProvenance,
) -> (String, Vec<crate::kuna_srcmap::CookieRewrite>) {
    let mut edits = Vec::new();
    if calls.is_empty() {
        return (text, edits);
    }

    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    // The printer starts documents with `tag_line()`: the text sink contains
    // that initial newline, while both provenance emitters number the content
    // after it as line 1. Translate raw split positions back to emitter lines.
    let leading_sink_line = usize::from(text.starts_with('\n'));
    for i in 0..lines.len().saturating_sub(2) {
        let assignment = lines[i].trim();
        let Some((name, value)) = assignment.split_once(" = ") else { continue };
        if name.is_empty()
            || !name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
            || !matches!(value, "0;" | "1;")
        {
            continue;
        }
        let call_line_number = i + 2 - leading_sink_line;
        let exact_marked_call = markup
            .associations
            .iter()
            .filter(|association| association.line_number == call_line_number)
            .filter_map(|association| association.opref)
            .filter_map(|opref| calls.get(&opref))
            .flatten()
            .any(|callee| is_exact_call_statement(&lines[i + 1], callee));
        if !exact_marked_call {
            continue;
        }
        if lines[i + 2].trim() != format!("return {name};") {
            continue;
        }
        let literal = value.as_bytes()[0] as char;
        let indent: String = lines[i].chars().take_while(|c| c.is_whitespace()).collect();
        lines[i] = indent.clone();
        lines[i + 2] = format!("{indent}return {literal};");
        let assignment_line_number = i + 1 - leading_sink_line;
        let return_line_number = i + 3 - leading_sink_line;
        for association in &mut markup.associations {
            if association.line_number == assignment_line_number {
                association.line_number = return_line_number;
            }
        }
        edits.push(crate::kuna_srcmap::CookieRewrite {
            assignment_line: assignment_line_number,
            return_line: return_line_number,
            indent: indent.encode_utf16().count(),
            literal,
        });
    }
    let mut out = lines.join("\n");
    if trailing_newline {
        out.push('\n');
    }
    (out, edits)
}

/// Render the ordinary C text and independently collect the markup references
/// needed to map its lines back to machine instructions.
pub fn print_c_with_provenance(
    arch: &mut Architecture,
    fd: &Funcdata,
) -> (String, CodeProvenance) {
    let cookie_calls = exact_cookie_call_evidence(fd, arch);
    let (out, mut markup) = arch.with_print(|printer, arch| {
        (printer.doc_function_full(fd, arch), printer.doc_function_provenance(fd, arch))
    });
    let out = rewrite_cookie_literal_returns(out, &cookie_calls, &mut markup);
    align_markup_to_trimmed(&mut markup, &out);
    (
        out,
        resolve_markup_provenance(fd, &markup),
    )
}

/// Renumber markup lines to the text callers report, which is trimmed of its
/// leading breaks: the emitter counts from the first break, so a render that
/// opens with more than one (the Rust attribute line) numbers every line one
/// past the one it lands on. A line the trim removed maps to 0 (dropped).
fn align_markup_to_trimmed(markup: &mut crate::prettyprint::MarkupProvenance, untrimmed: &str) {
    let skip = untrimmed.len() - untrimmed.trim_start_matches('\n').len();
    if skip == 1 {
        return;
    }
    for association in &mut markup.associations {
        association.line_number = (association.line_number + 1).saturating_sub(skip);
    }
}

/// [`print_c_with_provenance`] whose markup pass also captures every token at
/// its place in the returned text ([`crate::kuna_srcmap`]). The text is the
/// plain render, byte for byte.
pub fn print_c_with_srcmap(
    arch: &mut Architecture,
    fd: &Funcdata,
) -> (String, CodeProvenance, Vec<crate::prettyprint::EmitToken>) {
    let cookie_calls = exact_cookie_call_evidence(fd, arch);
    let (out, (mut markup, mut tokens)) = arch.with_print(|printer, arch| {
        (printer.doc_function_full(fd, arch), printer.doc_function_tokens(fd, arch))
    });
    let (out, edits) = rewrite_cookie_literal_returns_with_edits(out, &cookie_calls, &mut markup);
    crate::kuna_srcmap::apply_cookie_rewrites(&mut tokens, &edits);
    align_markup_to_trimmed(&mut markup, &out);
    (out, resolve_markup_provenance(fd, &markup), tokens)
}

/// (kuna) Render every user-defined data-type in the architecture's type
/// factory as C definitions (the `PrintC::docTypeDefinitions` port,
/// [`crate::printc::PrintC::doc_type_definitions`]) — the type-definition
/// block of the `kuna decompile-project` `.h` artifact.  Same
/// [`Architecture::with_print`] split borrow as [`print_c`].
pub fn print_c_types(arch: &mut Architecture) -> String {
    arch.with_print(|printer, arch| printer.doc_type_definitions(arch))
}

/// (kuna) Render ONLY the decompiled function's prototype declaration —
/// `<ret> <name>(<params>);` — via
/// [`crate::printc::PrintC::doc_prototype`]: the `.h`-prototype half of the
/// `kuna decompile-project` prototype == definition-line contract (the emitted
/// text minus the trailing `;` appears char-for-char inside [`print_c`]'s
/// render of the same `Funcdata`).  A function whose prototype was never
/// recovered (no proto store) renders as `void <name>(void);`.
pub fn print_c_prototype(arch: &mut Architecture, fd: &Funcdata) -> String {
    arch.with_print(|printer, arch| printer.doc_prototype(fd, arch))
}

/// (kuna) The generated recompile prelude for a `kuna decompile-project` `.h`:
/// C typedefs for the architecture's interned **core** scalar types (`uint4`,
/// `int8`, `float8`, …, spelled per standard C — 8-byte integers always use
/// `long long` so the text is data-model independent) plus the fixed Ghidra
/// `undefined` family block (`undefined`, `undefined1..8` — 3/5/6/7 mapped to
/// the next larger unsigned integer with a sizeof note — `undefined16` as a
/// one-byte-aligned `unsigned __int128` where the compiler has one, so the
/// body's 16-byte arithmetic compiles and no record's layout moves, and
/// otherwise, like `undefined32`, as a byte-array struct; clang on Windows lays
/// a record out the Microsoft way, which keeps the 16-byte alignment, so it
/// takes the struct).  `bool` is covered
/// by `#include <stdbool.h>`; `char`/`void` are real C and emit nothing.
/// `<stdarg.h>` is no part of it: a recovered function may be named `va_start`,
/// which that header turns into a macro, so the project header includes it only
/// for an export whose printer emitted a folded AArch64 `va_start`, which names the
/// `va_list` it is printed on (`FuncResult::stdarg`, `varargsave`, `build_header`).
/// `NULL`, which the bodies print for a null pointer, is defined unless a
/// header already did: `<stddef.h>` itself would clash with a recovered
/// `typedef struct max_align_t max_align_t;`, and its `size_t` and `offsetof`
/// may be the names of recovered functions.
/// An image with the Windows API table's types (`wintypes`) also gets the
/// 2-byte `wchar_t` its wide-string typedefs name.
/// `KUNA_ANY_ARGS` is the parameter list of a helper the header declares
/// ([`crate::kuna_unitcalls`]): `...` where `()` means no parameters (C23,
/// and the c2x modes of gcc 13 and clang 16 on), and empty before.
/// Under `compactc on` it also defines `KUNA_BITCAST`, which the bodies print
/// for a bit reinterpretation ([`crate::kuna_compactc`]), and for AArch64
/// `KUNA_ENTRY_SP`, the stack pointer a function was entered with
/// ([`crate::kuna_callerstack`]).
/// Carmel's C compiler gets a separate prelude ([`crate::kuna_wordc`]).
pub fn print_c_recompile_prelude(arch: &Architecture) -> String {
    use crate::dtype::type_metatype::*;
    if arch.tasking_c && crate::kuna_wordc::applies(arch) {
        return crate::kuna_wordc::tasking_prelude(arch.carmel_dynamic_ecfg);
    }
    let mut out = String::new();
    out.push_str("/* kuna recompile prelude (generated): core scalar typedefs */\n");
    out.push_str("#include <stdbool.h>\n");
    out.push_str("#ifndef NULL\n#define NULL ((void *)0)\n#endif\n");
    out.push_str("#if defined(__STDC_VERSION__) && __STDC_VERSION__ > 201710L && (__STDC_VERSION__ >= 202311L || (defined(__clang__) && __clang_major__ >= 16) || (defined(__GNUC__) && !defined(__clang__) && __GNUC__ >= 13))\n#define KUNA_ANY_ARGS ...\n#else\n#define KUNA_ANY_ARGS\n#endif\n");
    if arch.print().options.compact_c.bitcast_macro() {
        out.push_str(crate::kuna_compactc::BITCAST_DEFINE);
    }
    if crate::kuna_callerstack::is_aarch64(arch) {
        out.push_str(crate::kuna_callerstack::ENTRY_SP_DEFINE);
    }
    // A recovered aggregate can hold target pointers, and a host that compiles
    // this header for a different data model sizes them differently and moves
    // every field after such a member -- which also moves what `p[1]` means in
    // the body.  Name the target's width, and the flag when it is not the
    // 64-bit host default.
    if let Some(bytes) = arch.manage().get_default_data_space().map(|s| s.get_addr_size()) {
        let flag = if bytes == 4 { " (`gcc -m32`)" } else { "" };
        out.push_str(&format!(
            "/* target pointers are {bytes} bytes: compile for that data model{flag}, or a\n   \
             `T *` member of a different width moves every field after it */\n"
        ));
    }
    out.push('\n');

    // Generated typedefs for the interned core types (dependent_order filtered
    // on is_core_type; sorted by name for a stable, readable block).
    let mut lines: Vec<String> = Vec::new();
    for ct in arch.types_impl().dependent_order() {
        if !ct.is_core_type() {
            continue;
        }
        let name = ct.get_name();
        // `void`/`char` are real C; `bool` comes from <stdbool.h> above.
        if name.is_empty() || matches!(name, "void" | "char" | "bool") {
            continue;
        }
        let size = ct.get_size();
        let (spelling, note): (&str, &str) = match ct.get_metatype() {
            TYPE_INT => match size {
                1 => ("signed char", ""),
                2 => ("short", ""),
                4 => ("int", ""),
                8 => ("long long", ""),
                _ => continue,
            },
            TYPE_UINT | TYPE_UNKNOWN => match size {
                1 => ("unsigned char", ""),
                2 => ("unsigned short", ""),
                4 => ("unsigned int", ""),
                8 => ("unsigned long long", ""),
                _ => continue,
            },
            TYPE_FLOAT => match size {
                4 => ("float", ""),
                8 => ("double", ""),
                10 | 16 => ("long double", " /* sizeof may differ */"),
                _ => continue,
            },
            // The pseudo "function body" type: only ever used as `code *`;
            // a 1-byte scalar keeps `sizeof(code)` meaningful too.
            TYPE_CODE => ("unsigned char", " /* pseudo (function body) type */"),
            _ => continue,
        };
        lines.push(format!("typedef {spelling} {name};{note}\n"));
    }
    lines.sort();
    lines.dedup();
    for l in &lines {
        out.push_str(l);
    }
    // (kuna `wintypes`) The table's wide strings (`LPCWSTR`, `BSTR`) are
    // `wchar_t *`, which no header included here defines: Windows's 2 bytes.
    if arch.image_sdk_types {
        out.push_str("#ifndef __cplusplus\ntypedef unsigned short wchar_t;\n#endif\n");
    }

    // The fixed Ghidra/kuna `undefined` family (the anonymous-unknown
    // rendering `undefined<N>`, printc.rs `declarator_parts`).
    out.push_str("\n/* the Ghidra/kuna `undefined` family */\n");
    out.push_str("typedef unsigned char undefined;\n");
    out.push_str("typedef unsigned char undefined1;\n");
    out.push_str("typedef unsigned short undefined2;\n");
    out.push_str("typedef unsigned int undefined3; /* 3 bytes in the decompiler; sizeof differs */\n");
    out.push_str("typedef unsigned int undefined4;\n");
    out.push_str("typedef unsigned long long undefined5; /* 5 bytes in the decompiler; sizeof differs */\n");
    out.push_str("typedef unsigned long long undefined6; /* 6 bytes in the decompiler; sizeof differs */\n");
    out.push_str("typedef unsigned long long undefined7; /* 7 bytes in the decompiler; sizeof differs */\n");
    out.push_str("typedef unsigned long long undefined8;\n");
    out.push_str("#if defined(__SIZEOF_INT128__) && !(defined(__clang__) && defined(_WIN32))\n__extension__ typedef unsigned __int128 undefined16 __attribute__((aligned(1)));\n#else\n");
    out.push_str("typedef struct { unsigned char b[16]; } undefined16;\n");
    out.push_str("#endif\n");
    out.push_str("typedef struct { unsigned char b[32]; } undefined32;\n");
    if crate::kuna_wordc::applies(arch) {
        return crate::kuna_wordc::prelude(&out);
    }
    out
}

/// A recovered variable surfaced for the machine-readable batch output
/// (`kuna decompile-all --json`) — the fields decbench's `type_match` metric
/// consumes from a decompiler's per-function variable list.
#[derive(Debug, Clone)]
pub struct VarInfo {
    /// Variable name as it appears in the decompiled C (`param_1`, `local_18`, a
    /// DWARF name on a `-g` binary, …).
    pub name: String,
    /// The C type string, rendered exactly as `print_c` would spell it
    /// (`int`, `char *`, `undefined8`, …) via [`crate::printc::type_to_c_string`].
    pub type_name: String,
    /// Signed frame-relative stack offset for a stack-resident variable; `None`
    /// for a register-resident parameter or local (ghidra
    /// `getStorage().getStackOffset()`).
    pub stack_offset: Option<i64>,
    /// Size in bytes (the variable's type size).
    pub size: i64,
    /// `true` for a formal parameter, `false` for a local; see [`VarInfo::kind`].
    pub is_param: bool,
    /// ABI parameter index (dense, source order) for parameters; `None` for locals.
    pub arg_index: Option<usize>,
    /// 1-based pseudocode lines containing markup-backed references to this variable.
    pub line_numbers: Vec<usize>,
    /// Machine instruction addresses associated with those pseudocode lines; for a
    /// line that shows a frame local only by address (`&v1`), the instruction the
    /// reference sits on when that instruction computes the address.
    pub addresses: Vec<u64>,
    /// (kuna `slotsplit`) A piece `slotsplit` cut from a wider frame row, other
    /// than the first piece of that row: the rows without it are the rows
    /// reported before the split.
    pub split_piece: bool,
}

impl VarInfo {
    /// The JSON `kind`: `arg` for a parameter, `stack` for a local with a frame
    /// offset, `register` for a local the C declares outside the frame
    /// ([`crate::kuna_reglocals`]).
    pub fn kind(&self) -> &'static str {
        if self.is_param {
            "arg"
        } else if self.stack_offset.is_some() {
            "stack"
        } else {
            "register"
        }
    }
}

/// A type definition surfaced for the machine-readable batch output
/// (`kuna decompile-all --json`'s per-function `types`) — the layout side of a
/// recovered function, so a consumer reads it without parsing C out of `code`.
///
/// Populated only under `option structdefs on`, whose preamble prints the same
/// set above the function; the key is always present (`[]` when off) so a
/// consumer can read it unconditionally.
#[derive(Debug, Clone)]
pub struct TypeInfo {
    /// The type's name as the factory holds it (`_IO_FILE`, `FILE`, `struct_0`).
    pub name: String,
    /// The definition text: the `struct <n> { … };` body for a complete
    /// composite, the enum block, the `typedef <base> <n>;` line, or the
    /// `typedef struct <n> <n>; /* opaque */` forward declaration for an
    /// incomplete one — the same line(s) the export's `.h` gives it.
    pub definition: String,
    /// The type's size in bytes as the factory holds it, which an incomplete
    /// (opaque) type also has: a `libctypes` shell is created at its ABI size
    /// and reports it (`FILE` is 216) even though no member is known, so a
    /// consumer testing for an opaque shell reads `definition` — the
    /// `/* opaque */` forward declaration — and never `size == 0`.
    pub size: i64,
}

/// The composite/enum/typedef definitions `fd`'s printed C names, in
/// definition-before-use order ([`crate::kuna_structdefs::referenced_types`]).
///
/// Empty unless `option structdefs on`: the JSON array and the printed preamble
/// are one decision, so a caller never sees a layout on one surface and not the
/// other.
pub fn extract_type_definitions(arch: &Architecture, fd: &Funcdata) -> Vec<TypeInfo> {
    if !arch.print().options.struct_defs() {
        return Vec::new();
    }
    // (kuna outlang) The definition text is C, and the printed preamble
    // declines for a non-C output language for that reason; the array and the
    // preamble are one decision, so it declines here too.
    if arch.print().out_lang() != crate::kuna_lang::OutLang::C {
        return Vec::new();
    }
    let rt = crate::printc::RealTypeCtx::from_arch(arch, arch.print().out_lang());
    let types = crate::kuna_structdefs::referenced_types(fd);
    crate::kuna_structdefs::dedup_by_name(&types)
        .iter()
        .map(|ct| TypeInfo {
            name: ct.get_name().to_string(),
            definition: crate::kuna_structdefs::definition_text(ct, rt.clone()),
            size: ct.get_size() as i64,
        })
        .collect()
}

/// (kuna `globalref`) A global the printed C names: by address (`&dat_2b080`),
/// or, for the header to check its declaration against, directly (`dat_2b080`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalInfo {
    /// The byte address the name stands for.
    pub address: u64,
    /// The printed name (`dat_2b080`, or `DAT_0002b080` in ghidra naming).
    pub name: String,
    /// The C declaration without `extern` or `;` (`struct_2 dat_2b080`).
    pub declaration: String,
    /// The declared object's size in bytes.
    pub size: i64,
    /// True when the function only ever used the address through `void *`, so
    /// the declared type is the unknown byte.
    pub unknown: bool,
    /// True for storage the body reads or writes directly rather than takes the
    /// address of; also true for whole mapped named objects, whose declarations
    /// retain their complete type and require independent storage.
    pub direct: bool,
    /// True when the declared type is a record or union: a scalar read or write
    /// of the name does not compile against it. (An array decays to a pointer,
    /// so a scalar compare against one would compile to something else.)
    pub aggregate: bool,
    /// (kuna `elemptr`) Direct storage the rule typed an element pointer
    /// (`char *dat_5068`): declared although no function takes its address,
    /// since a subscript of it reads the element its declaration names.
    pub elem: bool,
    /// True when the declared type is an integer. With `unknown`, a named
    /// object the function only addresses, reads part of, or reads and writes
    /// in ways any integer of its width serves, declared at its symbol's type.
    pub integer: bool,
    /// (kuna `globaltypes`) The declarations the batch's functions read the
    /// global at, when the batch declared it once by its bytes and cast each
    /// access to the type it reads: the header's comment names them. Empty
    /// otherwise. Only the batch pass sets it, after a `--jobs` pool has
    /// gathered its workers' results, so the result record does not carry it.
    pub read_as: Vec<String>,
    /// (kuna) The memory `address` is in, when it is not the one code is in:
    /// there another object can have the same address.
    pub space: Option<crate::kuna_dataspace::DataSpace>,
}

impl GlobalInfo {
    /// Where the global is. Equal addresses in two memories are two places.
    pub fn place(&self) -> (Option<&crate::kuna_dataspace::DataSpace>, u64) {
        (self.space.as_ref(), self.address)
    }
}

/// The globals the C `print_c` just rendered for `fd` names
/// ([`crate::kuna_globalref`]): every address it takes, and every piece of
/// unnamed program data it accesses directly, and whole mapped named objects.
/// Read from the printer, so it must
/// follow the `print_c` of the same function. Named symbols remain available
/// when the address-naming option is off.
pub fn extract_global_objects(arch: &Architecture) -> Vec<GlobalInfo> {
    let print = arch.print();
    let plan = print.globalref_plan();
    let rt = crate::printc::RealTypeCtx::from_arch(arch, print.out_lang());
    let manage = arch.manage();
    let apart = |space: i32| manage.get_space(space).and_then(|s| crate::kuna_dataspace::DataSpace::of(manage, s));
    let data = manage.get_default_data_space().map_or(-1, |s| s.get_index());
    let info = |space: i32,
                address: u64,
                ty: &std::rc::Rc<crate::dtype::Datatype>,
                unknown: bool,
                direct: bool,
                array: bool,
                elem: bool| {
        let name = match manage.get_space(space) {
            Some(space) => crate::printc::data_name_in(arch, space, address),
            None => crate::printc::global_data_name(arch, address),
        };
        use crate::dtype::type_metatype::{TYPE_STRUCT, TYPE_UNION};
        // (kuna `elemptr`) An indexed global is declared as an array of unknown
        // length, `T dat_4020[]`, which the header recognises by its suffix.
        let declarator = if array { format!("{name}[]") } else { name.clone() };
        GlobalInfo {
            address,
            declaration: crate::printc::declaration_text(ty, &declarator, rt.clone()),
            size: i64::from(ty.get_size()),
            name,
            unknown,
            direct,
            aggregate: matches!(ty.get_metatype(), TYPE_STRUCT | TYPE_UNION),
            elem,
            integer: !array && crate::kuna_namedglobals::is_integer(ty),
            read_as: Vec::new(),
            space: apart(space),
        }
    };
    let mut out: Vec<GlobalInfo> =
        plan.minted.iter().map(|(&address, m)| info(data, address, &m.decl_type, m.unknown, false, m.array, false)).collect();
    let direct = plan.direct_objects().map(|(address, ty, elem)| info(data, address, ty, false, true, false, elem));
    let separate =
        plan.separate_objects().iter().map(|o| info(o.space, o.start, &o.ty, o.agnostic, true, false, o.elem));
    for g in direct.chain(separate) {
        if !out.contains(&g) {
            out.push(g);
        }
    }
    for object in print.named_global_references().objects() {
        let crate::kuna_namedglobals::Object { space, address, name, ty, accessed } = object;
        use crate::dtype::type_metatype::{TYPE_STRUCT, TYPE_UNION};
        let unknown = accessed.is_empty() && crate::kuna_namedglobals::is_integer(ty);
        for decl_type in if accessed.is_empty() { vec![ty] } else { accessed } {
            let g = GlobalInfo {
                address,
                name: name.to_string(),
                declaration: crate::printc::declaration_text(decl_type, name, rt.clone()),
                size: i64::from(ty.get_size()),
                unknown,
                // Whole named objects must retain the independent-storage overlap guard.
                direct: true,
                aggregate: matches!(decl_type.get_metatype(), TYPE_STRUCT | TYPE_UNION),
                elem: false,
                integer: crate::kuna_namedglobals::is_integer(decl_type),
                read_as: Vec::new(),
                space: apart(space),
            };
            if !out.contains(&g) { out.push(g); }
        }
    }
    out
}

/// One 1-based pseudocode line and its associated machine instruction addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMapping {
    pub line_number: usize,
    pub addresses: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct VariableUseEvidence {
    line_numbers: Vec<usize>,
    addresses: Vec<u64>,
}

/// Provenance resolved from printer markup against a decompiled function's IR.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeProvenance {
    pub line_mappings: Vec<LineMapping>,
    variable_uses: BTreeMap<u64, VariableUseEvidence>,
}

impl CodeProvenance {
    /// Attach markup-backed use evidence to the corresponding reported variables.
    /// `arch`'s printer must hold the `print_c` of `fd` the markup came from.
    pub fn apply_to_variables(&self, arch: &Architecture, fd: &Funcdata, variables: &mut [VarInfo]) {
        self.apply_to_variables_with_refs(arch, fd, variables);
    }

    /// [`Self::apply_to_variables`], returning for each variable the varrefs
    /// its evidence came from (what a token map binds variable tokens by).
    pub fn apply_to_variables_with_refs(
        &self,
        arch: &Architecture,
        fd: &Funcdata,
        variables: &mut [VarInfo],
    ) -> Vec<BTreeSet<u64>> {
        let storage = kuna_varrefs::StorageIndex::new(fd, variables);
        let mut names = kuna_varrefs::NamedHighs::new(fd);
        let local_refs = crate::kuna_localrefs::LocalReferences::of(arch, fd);
        let mut declarations = None;
        variables
            .iter_mut()
            .map(|variable| {
                let refs = if variable.kind() == "register" {
                    declarations
                        .get_or_insert_with(|| crate::kuna_reglocals::DeclarationHighs::of(arch.print(), fd))
                        .varrefs(fd, &variable.name)
                } else {
                    self.variable_varrefs(fd, variable, &storage, &mut names)
                };
                let evidence = self.evidence_for_refs(&refs);
                variable.line_numbers = evidence.line_numbers;
                variable.addresses = evidence.addresses;
                let local = match (variable.is_param, variable.stack_offset) {
                    (false, Some(offset)) if variable.kind() != "register" => {
                        local_refs.for_frame_row(fd, offset, variable.size)
                    }
                    _ => &[],
                };
                if local.is_empty() {
                    return refs;
                }
                let mut lines: BTreeSet<usize> = variable.line_numbers.iter().copied().collect();
                let mut addresses: BTreeSet<u64> = variable.addresses.iter().copied().collect();
                crate::kuna_localrefs::extend_evidence(
                    local,
                    |varref| self.variable_uses.get(&varref).map(|e| e.line_numbers.clone()),
                    &mut lines,
                    &mut addresses,
                );
                variable.line_numbers = lines.into_iter().collect();
                variable.addresses = addresses.into_iter().collect();
                let mut refs = refs;
                refs.extend(local.iter().map(|&(varref, _)| varref));
                refs
            })
            .collect()
    }

    /// The varrefs whose uses are `variable`'s evidence: its storage, else the
    /// highs carrying its name, else its `&parameter` references -- the first
    /// set the rendered markup actually used.
    fn variable_varrefs(
        &self, fd: &Funcdata, variable: &VarInfo, storage: &kuna_varrefs::StorageIndex,
        names: &mut kuna_varrefs::NamedHighs<'_>,
    ) -> BTreeSet<u64> {
        let has_lines = |refs: &BTreeSet<u64>| {
            refs.iter().any(|id| self.variable_uses.get(id).is_some_and(|e| !e.line_numbers.is_empty()))
        };
        let storage_refs = storage.varrefs(fd, variable);
        if has_lines(&storage_refs) {
            return storage_refs;
        }
        let named_refs = names.varrefs(variable);
        if has_lines(&named_refs) {
            return named_refs;
        }
        // (kuna `paramrefdecl`) An ADDRESS-TAKEN parameter has no Varnode at its
        // own storage and no high carrying its `param_N` JSON name -- its only
        // appearance is the `&a0` reference, a PTRSUB offset constant bound to
        // the parameter's Symbol.  Both queries above miss it, so the surface
        // reported a parameter with no uses while the C showed one.
        parameter_reference_varrefs(fd, variable)
    }

    fn evidence_for_refs(&self, varrefs: &BTreeSet<u64>) -> VariableUseEvidence {
        let mut line_numbers = BTreeSet::new();
        let mut addresses = BTreeSet::new();
        for evidence in varrefs.iter().filter_map(|varref| self.variable_uses.get(varref)) {
            line_numbers.extend(evidence.line_numbers.iter().copied());
            addresses.extend(evidence.addresses.iter().copied());
        }
        VariableUseEvidence {
            line_numbers: line_numbers.into_iter().collect(),
            addresses: addresses.into_iter().collect(),
        }
    }
}

fn extend_high_varrefs(fd: &Funcdata, high_id: HighVariableId, varrefs: &mut BTreeSet<u64>) {
    let Some(high) = fd.high_bank().get(high_id) else { return };
    for index in 0..high.num_instances() {
        let Some(varnode) = fd.vbank().get(high.get_instance(index)) else { continue };
        varrefs.insert(varnode.get_create_index() as u64);
    }
}

fn select_storage_varrefs(
    fd: &Funcdata,
    matches: &[(u64, Option<HighVariableId>)],
    variable_name: &str,
) -> BTreeSet<u64> {
    let highs: BTreeSet<HighVariableId> = matches.iter().filter_map(|(_, high)| *high).collect();
    let selected_high = if highs.len() == 1 {
        highs.iter().next().copied()
    } else {
        let named: Vec<HighVariableId> = highs
            .iter()
            .copied()
            .filter(|high_id| {
                fd.high_bank()
                    .get(*high_id)
                    .and_then(|high| high.kuna_name())
                    == Some(variable_name)
            })
            .collect();
        (named.len() == 1).then(|| named[0])
    };

    let mut varrefs = BTreeSet::new();
    if let Some(high_id) = selected_high {
        extend_high_varrefs(fd, high_id, &mut varrefs);
    } else if highs.is_empty() {
        varrefs.extend(matches.iter().map(|(varref, _)| *varref));
    }
    varrefs
}

fn parameter_storage(fd: &Funcdata, arg_index: usize) -> Option<(Address, i64)> {
    let proto = fd.get_func_proto();
    let mut source_index = 0usize;
    for index in 0..proto.num_params() {
        let parameter = proto.get_param(index)?;
        if parameter.is_hidden_return() {
            continue;
        }
        if source_index == arg_index {
            return Some((parameter.get_address(), parameter.get_size() as i64));
        }
        source_index += 1;
    }
    None
}

#[cfg(test)]
fn variable_storage_varrefs(fd: &Funcdata, variable: &VarInfo) -> BTreeSet<u64> {
    let mut matches = Vec::new();
    if variable.is_param {
        let Some(arg_index) = variable.arg_index else { return BTreeSet::new() };
        let Some((address, size)) = parameter_storage(fd, arg_index) else {
            return BTreeSet::new();
        };
        for varnode_id in fd.vbank().iter_loc() {
            let Some(varnode) = fd.vbank().get(varnode_id) else { continue };
            if varnode.get_addr() == &address && varnode.get_size() as i64 == size {
                matches.push((
                    varnode.get_create_index() as u64,
                    varnode.get_high(),
                    varnode.is_input(),
                ));
            }
        }
        if matches.iter().any(|(_, _, is_input)| *is_input) {
            matches.retain(|(_, _, is_input)| *is_input);
        }
    } else if let (Some(stack_offset), Some(scope)) =
        (variable.stack_offset, fd.get_scope_local())
    {
        let stack_space = scope.get_space_id();
        for varnode_id in fd.vbank().iter_loc() {
            let Some(varnode) = fd.vbank().get(varnode_id) else { continue };
            let in_stack_space = varnode
                .get_addr()
                .get_space()
                .is_some_and(|space| space.get_index() == stack_space.get_index());
            if in_stack_space
                && signed_space_offset(stack_space, varnode.get_offset()) == stack_offset
                && varnode.get_size() as i64 == variable.size
            {
                matches.push((
                    varnode.get_create_index() as u64,
                    varnode.get_high(),
                    false,
                ));
            }
        }
    }

    let matches: Vec<(u64, Option<HighVariableId>)> = matches
        .into_iter()
        .map(|(varref, high, _)| (varref, high))
        .collect();
    select_storage_varrefs(fd, &matches, &variable.name)
}

/// The `&parameter` references of a reported parameter:
/// the varrefs of every high bound to the `function_parameter` Symbol that owns
/// the parameter's storage.  Empty for a local, and for a parameter whose storage
/// no Symbol claims.
fn parameter_reference_varrefs(fd: &Funcdata, variable: &VarInfo) -> BTreeSet<u64> {
    if !variable.is_param {
        return BTreeSet::new();
    }
    let Some(arg_index) = variable.arg_index else { return BTreeSet::new() };
    let Some((address, _size)) = parameter_storage(fd, arg_index) else {
        return BTreeSet::new();
    };
    crate::kuna_paramrefdecl::parameter_reference_varrefs(fd, &address)
}

fn high_matches_stack_variable(
    fd: &Funcdata,
    high_id: HighVariableId,
    variable: &VarInfo,
) -> bool {
    let (Some(stack_offset), Some(scope), Some(high)) = (
        variable.stack_offset,
        fd.get_scope_local(),
        fd.high_bank().get(high_id),
    ) else {
        return false;
    };
    let stack_space = scope.get_space_id();
    (0..high.num_instances()).any(|index| {
        let Some(varnode) = fd.vbank().get(high.get_instance(index)) else { return false };
        let Some(space) = varnode.get_addr().get_space() else { return false };
        let offset = signed_space_offset(stack_space, varnode.get_offset());
        // Constants represent `&aggregate`; their pointer width is not the
        // aggregate's width, so only the exact base address is meaningful.
        if space.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT {
            return offset == stack_offset;
        }
        space.get_index() == stack_space.get_index()
            && stack_storage_contains(
                stack_offset,
                variable.size,
                offset,
                varnode.get_size() as i64,
            )
    })
}

fn stack_storage_contains(
    aggregate_offset: i64,
    aggregate_size: i64,
    piece_offset: i64,
    piece_size: i64,
) -> bool {
    // Element highs count as aggregate uses, but a partial overlap would
    // attribute a neighbouring frame object's evidence to this variable.
    if aggregate_size <= 0 || piece_size <= 0 || piece_offset < aggregate_offset {
        return false;
    }
    let (Some(aggregate_end), Some(piece_end)) = (
        aggregate_offset.checked_add(aggregate_size),
        piece_offset.checked_add(piece_size),
    ) else {
        return false;
    };
    piece_end <= aggregate_end
}

fn resolve_markup_provenance(
    fd: &Funcdata,
    markup: &crate::prettyprint::MarkupProvenance,
) -> CodeProvenance {
    let op_addresses: BTreeMap<u64, u64> = fd
        .obank()
        .iter_all()
        .filter_map(|(_, op_id)| {
            let op = fd.obank().get(op_id)?;
            op.get_addr().get_space()?;
            Some((op.get_time() as u64, op.get_addr().get_offset()))
        })
        .collect();
    resolve_markup_provenance_with_addresses(markup, &op_addresses, &tested_by_branches(fd))
}

/// The addresses of the conditional branches that test the result of each op printed
/// as part of their condition, by the op's time. The branch itself prints no token,
/// so its line is that of the comparison.
fn tested_by_branches(fd: &Funcdata) -> BTreeMap<u64, Vec<u64>> {
    let mut tested: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (_, id) in fd.obank().iter_all() {
        let Some(branch) = fd.obank().get(id).filter(|op| op.code() == OpCode::CPUI_CBRANCH && !op.is_dead()) else {
            continue;
        };
        if branch.get_addr().get_space().is_none() {
            continue;
        }
        let mut condition = branch.get_in(1);
        // A condition that is not implied is a variable set on a line of its own.
        while let Some(def) = condition
            .and_then(|vn| fd.vbank().get(vn))
            .filter(|vn| vn.is_implied())
            .and_then(|vn| fd.obank().get(vn.get_def()?))
        {
            tested.entry(def.get_time() as u64).or_default().push(branch.get_addr().get_offset());
            condition = matches!(def.code(), OpCode::CPUI_BOOL_NEGATE | OpCode::CPUI_COPY)
                .then(|| def.get_in(0))
                .flatten();
        }
    }
    tested
}

fn resolve_markup_provenance_with_addresses(
    markup: &crate::prettyprint::MarkupProvenance,
    op_addresses: &BTreeMap<u64, u64>,
    branches: &BTreeMap<u64, Vec<u64>>,
) -> CodeProvenance {
    let mut line_addresses: BTreeMap<usize, BTreeSet<u64>> = BTreeMap::new();
    let mut variable_lines: BTreeMap<u64, BTreeSet<usize>> = BTreeMap::new();

    for association in &markup.associations {
        if association.line_number == 0 {
            continue;
        }
        if let Some(address) = association.opref.and_then(|opref| op_addresses.get(&opref)) {
            let line = line_addresses.entry(association.line_number).or_default();
            line.insert(*address);
            line.extend(association.opref.and_then(|opref| branches.get(&opref)).into_iter().flatten());
        }
        if let Some(varref) = association.varref {
            variable_lines.entry(varref).or_default().insert(association.line_number);
        }
    }

    let line_mappings: Vec<LineMapping> = line_addresses
        .iter()
        .map(|(&line_number, addresses)| LineMapping {
            line_number,
            addresses: addresses.iter().copied().collect(),
        })
        .collect();
    let variable_uses = variable_lines
        .into_iter()
        .map(|(varref, lines)| {
            let addresses = lines
                .iter()
                .flat_map(|line| line_addresses.get(line).into_iter().flatten().copied())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            (
                varref,
                VariableUseEvidence {
                    line_numbers: lines.into_iter().collect(),
                    addresses,
                },
            )
        })
        .collect();
    CodeProvenance { line_mappings, variable_uses }
}

/// Interpret a raw spacebase `off` as a signed frame offset for `space`
/// (negative locals wrap to the high end of the unsigned range): sign-extend from
/// the space's address bit-width via the codebase's canonical
/// [`kuna_base::address::sign_extend`] (the same idiom `varmap` uses, which also
/// masks off any bits above the sign bit).  Matches ghidra
/// `getStorage().getStackOffset()`, which the decbench `type_match` metric
/// calibrates per binary against DWARF.  Stack spaces are byte-addressed
/// (`word_size == 1`), so no `byte_to_address` scaling is needed.
pub(crate) fn signed_space_offset(space: &Rc<kuna_base::space::AddrSpace>, off: u64) -> i64 {
    kuna_base::address::sign_extend(off as i64, space.get_addr_size() as i32 * 8 - 1)
}

/// (kuna) Extract the recovered parameters + stack locals of a decompiled
/// [`Funcdata`] as a flat `Vec<VarInfo>` for the `kuna decompile-all --json`
/// surface (→ decbench `type_match`).
///
/// Mirrors how the decbench Ghidra backend reads the `HighFunction` local symbol
/// map: parameters come from the `FuncProto` in ABI order (`arg_index` = dense
/// source position, a register-passed param has `stack_offset == None`); stack
/// locals come from the function's `ScopeLocal` stack space, keeping only
/// `NO_CATEGORY` symbols (a `FUNCTION_PARAMETER` symbol is already emitted as a
/// parameter, the `emitScopeVarDecls(no_category)` split).  Reads the
/// already-computed `Funcdata` — no decompile re-run.
pub fn extract_variables(arch: &Architecture, fd: &Funcdata) -> Vec<VarInfo> {
    let stack_index = arch.manage().get_stack_space().map(|s| s.get_index());
    let mut out: Vec<VarInfo> = Vec::new();

    // 1) Parameters, in ABI order, off the FuncProto.
    let proto = fd.get_func_proto();
    let nparams = proto.num_params();
    let mut arg_pos = 0usize;
    for i in 0..nparams {
        let Some(p) = proto.get_param(i) else { continue };
        // A hidden return-storage pointer is a synthetic ABI slot, not a
        // source-level parameter (no DWARF formal-parameter to match), so skip it.
        if p.is_hidden_return() {
            continue;
        }
        let raw_name = p.get_name();
        let name = if raw_name.is_empty() {
            format!("param_{}", arg_pos + 1)
        } else {
            raw_name.to_string()
        };
        let type_name = p
            .get_type()
            .map(|t| crate::kuna_bytehonest::exported_type_name(arch, t))
            .unwrap_or_default();
        let size = p.get_size() as i64;
        let addr = p.get_address();
        let stack_offset = match (stack_index, addr.get_space()) {
            (Some(si), Some(sp)) if sp.get_index() == si => {
                Some(signed_space_offset(sp, addr.get_offset()))
            }
            _ => None,
        };
        out.push(VarInfo {
            name,
            type_name,
            stack_offset,
            size,
            is_param: true,
            arg_index: Some(arg_pos),
            line_numbers: Vec::new(),
            addresses: Vec::new(),
            split_piece: false,
        });
        arg_pos += 1;
    }

    let declared_slots = crate::kuna_slotreport::DeclaredSlots::of(arch, fd);
    let typed_slots = declared_slots.as_ref();
    // 2) Stack locals, off the ScopeLocal (NO_CATEGORY symbols only).
    if let Some(sl) = fd.get_scope_local() {
        let space = sl.get_space_id();
        let space_index = space.get_index() as usize;
        let specs = sl.database().scope_space_local_var_specs(sl.scope_id(), space_index);
        for (name, ct, addr, category) in specs {
            if category != crate::database::symbol_category::NO_CATEGORY {
                continue; // already emitted as a parameter above
            }
            // (kuna `libcnames`) A local printed under its library name is
            // reported under it too; its Symbol keeps the number.
            let name = fd
                .kuna_library_aliases()
                .iter()
                .find(|a| a.shown && a.number == name)
                .map_or(name, |a| a.alias.clone());
            let offset = signed_space_offset(space, addr.get_offset());
            let type_name = typed_slots
                .filter(|_| crate::kuna_slotreport::uncommitted(&ct))
                .and_then(|slots| slots.declared_type(&name, offset, ct.get_size() as i64))
                .unwrap_or_else(|| crate::kuna_bytehonest::exported_type_name(arch, &ct));
            out.push(VarInfo {
                name,
                type_name,
                stack_offset: Some(offset),
                size: ct.get_size() as i64,
                is_param: false,
                arg_index: None,
                line_numbers: Vec::new(),
                addresses: Vec::new(),
                split_piece: false,
            });
        }
    }

/// (kuna `framelayout`) How an exported stack slot's data type is spelled.
///
/// A slot the type system never committed to is carried internally as
/// `xunknown1[N]` (Ghidra's `undefined1[N]`) or a bare `TYPE_UNKNOWN`, and
/// `type_to_c_string` renders the array form as `char[N]` -- which asserts an
/// element type the recovery never established.  Report those as the width-only
/// `undefined<N>`, the same spelling Ghidra uses for the same fact, and leave every
/// committed type exactly as the printer spells it.
fn frame_slot_type_name(arch: &Architecture, dt: &std::rc::Rc<crate::dtype::Datatype>) -> String {
    use crate::dtype::type_metatype;
    let n = dt.get_size();
    let uncommitted = match dt.get_metatype() {
        type_metatype::TYPE_UNKNOWN => true,
        type_metatype::TYPE_ARRAY => dt
            .get_array_base()
            .map(|e| e.get_metatype() == type_metatype::TYPE_UNKNOWN)
            .unwrap_or(false),
        _ => false,
    };
    if uncommitted && n > 0 {
        return format!("undefined{n}");
    }
    crate::printc::type_to_c_string(arch, dt)
}

    // 3) (kuna framelayout) The frame slots an EARLIER restructure pass recovered
    // and the final one no longer has, because the dataflow folded the spill away.
    // The emitted C is right to drop them; the recovered frame still contains them,
    // and `variables` reports the frame. Only offsets no parameter or surviving
    // local already covers are added, so this can never contradict section 1 or 2.
    let covered: std::collections::BTreeSet<i64> =
        out.iter().filter_map(|v| v.stack_offset).collect();
    let first_slot = out.len();
    let mut declared = Vec::new();
    let mut width_only = Vec::new();
    for (off, slot) in fd.frame_slots() {
        if covered.contains(&off) {
            continue;
        }
        // `$$undefNNNNNNNN` is Ghidra's internal placeholder for an unnamed
        // symbol and must not surface on a public interface; name the slot the
        // way Ghidra's stack view does.
        let name = if crate::kuna_undefname::is_undefined_name(&slot.name) {
            if off < 0 {
                format!("local_{:x}", -off)
            } else {
                format!("stack_{off:x}")
            }
        } else {
            slot.name
        };
        let type_name = match typed_slots.and_then(|slots| slots.covering_type(off, slot.size as i64)) {
            Some(declared_type) => {
                declared.push(out.len());
                declared_type
            }
            None => {
                if crate::kuna_slotreport::uncommitted(&slot.dtype) {
                    width_only.push(out.len());
                }
                frame_slot_type_name(arch, &slot.dtype)
            }
        };
        out.push(VarInfo {
            name,
            type_name,
            stack_offset: Some(off),
            size: slot.size as i64,
            is_param: false,
            arg_index: None,
            line_numbers: Vec::new(),
            addresses: Vec::new(),
            split_piece: false,
        });
    }
    let typed = type_filler_slots_from_stores(arch, fd, &mut out, first_slot, &declared);
    width_only.retain(|i| !typed.contains(i));
    if let Some(slots) = declared_slots.as_ref() {
        crate::kuna_slotsplit::split_rows(slots, &mut out, &width_only);
    }

    // 4) (kuna reglocals) The locals the C declares outside the frame, read off
    // the printer, which has just printed `fd`.
    let locals = crate::kuna_reglocals::register_locals(arch, fd, &out);
    out.extend(locals);
    out
}

/// (kuna `slotptr`) Re-spell each `framelayout` filler slot (the rows from
/// `first_slot` on) whose stores agree on one pointer type, as long as its byte
/// range overlaps no other exported variable.
fn type_filler_slots_from_stores(
    arch: &Architecture,
    fd: &Funcdata,
    out: &mut [VarInfo],
    first_slot: usize,
    declared: &[usize],
) -> Vec<usize> {
    let mut typed = Vec::new();
    let ranges: Vec<(i64, i64)> = out
        .iter()
        .map(|v| v.stack_offset.map(|o| (o, o + v.size.max(1))).unwrap_or((0, 0)))
        .collect();
    for i in first_slot..out.len() {
        let (lo, hi) = ranges[i];
        if hi <= lo || declared.contains(&i) {
            continue;
        }
        let overlaps = ranges
            .iter()
            .enumerate()
            .any(|(j, &(a, b))| j != i && b > a && a < hi && lo < b);
        if overlaps {
            continue;
        }
        if let Ok(ty) = crate::kuna_slotptr::slot_pointer_type(fd, arch, lo, out[i].size as int4) {
            out[i].type_name = crate::printc::type_to_c_string(arch, &ty);
            typed.push(i);
        }
    }
    typed
}

/// Emit an injection payload's p-code (C++ `InjectPayloadSleigh::inject` vs
/// `InjectPayloadGhidra::inject`): the locally compiled SLEIGH template when
/// the library has one, otherwise a back-end fetch through the translator
/// seam, which is where a ghidra-mode session — no local `.sla`, so no
/// compiled template ever — gets its answer.
fn emit_inject(
    arch: &Architecture,
    injectid: int4,
    context: &mut crate::pcodeinject::InjectContext,
    emit: &mut dyn kuna_sleigh::translate::PcodeEmit,
) -> KunaResult<()> {
    let payload = arch.pcodeinjectlib.get_payload(injectid);
    match arch.pcodeinjectlib.get_tpl(injectid) {
        Some(tpl) => {
            // SleighInjectEngine over the arch's const/unique/default-code spaces.
            let engine = crate::inject_sleigh::SleighInjectEngine::new(
                Rc::clone(arch.manage().get_constant_space().expect("no constant space")),
                Rc::clone(arch.manage().get_unique_space().expect("no unique space")),
                Rc::clone(arch.manage().get_default_code_space().expect("no default code space")),
            );
            engine.emit_payload(payload, tpl, context, emit)
        }
        None => arch.translate().fetch_inject_pcode(
            payload.core().get_name(),
            payload.core().get_type(),
            context,
            emit,
        ),
    }
}

#[cfg(test)]
mod tests;

thread_local! {
    static FN_DEADLINE: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
    static FN_BUDGET_SITE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static FN_TABLE_AT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static FN_PROBES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static FN_SPENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FN_UNCHARGED: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

/// How many [`budget_probe`] calls between clock reads.
const PROBE_STRIDE: u32 = 256;

/// The wall-clock budget, in seconds, of a drive whose architecture sets none
/// (`decomp_dbg --max-fn-seconds N`, which `kuna decompile` passes); 0 arms none.
static DEFAULT_FN_BUDGET_SECS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// (kuna decompile-all watchdog) Give every drive of this process whose
/// architecture sets no budget a `secs`-second one (0 removes it).
pub fn set_default_fn_budget_secs(secs: u64) {
    DEFAULT_FN_BUDGET_SECS.store(secs, std::sync::atomic::Ordering::Relaxed);
}

/// The per-function budget a drive of `arch` arms.
fn fn_budget(arch: &Architecture) -> Option<std::time::Duration> {
    arch.kuna_fn_budget.or_else(|| {
        match DEFAULT_FN_BUDGET_SECS.load(std::sync::atomic::Ordering::Relaxed) {
            0 => None,
            secs => Some(std::time::Duration::from_secs(secs)),
        }
    })
}

/// (kuna decompile-all watchdog) Has the running drive's per-function budget
/// run out? For a long walk inside one pass, which no action or heritage loop
/// boundary interrupts, to give up early.
pub(crate) fn deadline_passed() -> bool {
    FN_DEADLINE.with(|d| d.get().is_some_and(budget_spent))
}

/// (kuna deobf) Take `spent` off the running drive's clock. A deobfuscator
/// that recovers a body runs under its own work budget, so the per-function
/// budget covers only the decompilation that follows it.
pub(crate) fn uncharge(arch: &mut Architecture, spent: std::time::Duration) {
    if let Some(deadline) = arch.kuna_fn_deadline.as_mut() {
        *deadline += spent;
    }
    FN_DEADLINE.with(|d| d.set(d.get().map(|at| at + spent)));
    FN_UNCHARGED.with(|u| u.set(u.get() + spent));
}

/// (kuna decompile-all watchdog) [`deadline_passed`] for a walk that recurses
/// or loops too often to read the clock at every step: every
/// [`PROBE_STRIDE`]th call reads it, and once one has seen the budget spent
/// every call answers `true` at once until the drive ends. It names no site;
/// the loop that drives the walk does.
#[inline(always)]
pub(crate) fn budget_probe() -> bool {
    if FN_SPENT.with(std::cell::Cell::get) {
        return true;
    }
    let n = FN_PROBES.with(|c| {
        let n = c.get().wrapping_add(1);
        c.set(n);
        n
    });
    n % PROBE_STRIDE == 0 && check_probe_budget()
}

#[cold]
fn check_probe_budget() -> bool {
    if !deadline_passed() {
        return false;
    }
    FN_SPENT.with(|s| s.set(true));
    true
}

/// [`deadline_passed`], naming `site` (see [`note_budget_site`]) when it has.
pub(crate) fn deadline_passed_in(site: &str) -> bool {
    let passed = deadline_passed();
    if passed {
        note_budget_site(|| site.to_string());
    }
    passed
}

/// (kuna decompile-all watchdog) Name `site` as where the running drive's
/// budget ran out, unless a probe already named one: the first probe to see
/// the expiry is the innermost polled loop, which the per-function error names.
pub(crate) fn note_budget_site(site: impl FnOnce() -> String) {
    FN_BUDGET_SITE.with(|s| {
        let mut s = s.borrow_mut();
        if s.is_none() {
            let mut text = site();
            if let Some(at) = FN_TABLE_AT.with(std::cell::Cell::get) {
                let during = if text.starts_with("jump-table") { "" } else { " during jump-table recovery" };
                text.push_str(&format!("{during} at {at:#x}"));
            }
            *s = Some(text);
        }
    });
}

/// (kuna decompile-all watchdog) Marks the drive as recovering the jump table
/// of the indirect jump at an address until dropped, for [`note_budget_site`].
pub(crate) struct JumpTableScope(Option<u64>);

impl JumpTableScope {
    pub(crate) fn enter(at: u64) -> Self {
        JumpTableScope(FN_TABLE_AT.with(|t| t.replace(Some(at))))
    }
}

impl Drop for JumpTableScope {
    fn drop(&mut self) {
        FN_TABLE_AT.with(|t| t.set(self.0));
    }
}

/// (kuna decompile-all watchdog) The one test every cooperative probe makes:
/// the clock passed `deadline`, or the drive went over its memory limit
/// ([`crate::kuna_fnmemory::over`]).
pub(crate) fn budget_spent(deadline: std::time::Instant) -> bool {
    let now = std::time::Instant::now();
    now >= deadline || crate::kuna_fnmemory::over(now)
}

/// How far out a drive armed only by a memory limit puts its deadline, so the
/// probes that ask about memory run without a wall-clock budget.
const MEMORY_ONLY_HORIZON: std::time::Duration = std::time::Duration::from_secs(365 * 24 * 3600);

/// (kuna decompile-all watchdog) The per-function error for a budgeted drive
/// whose memory limit tripped or whose deadline has passed: whatever the
/// cut-off pipeline left behind is never printed.
fn budget_error(arch: &Architecture) -> Option<KunaError> {
    let deadline = arch.kuna_fn_deadline?;
    if let Some(mib) = crate::kuna_fnmemory::tripped_limit_mib() {
        return Some(KunaError::lowlevel(format!("{MEMORY_EXCEEDED} ({mib} MiB)")));
    }
    if std::time::Instant::now() < deadline {
        return None;
    }
    let secs = fn_budget(arch).map(|b| b.as_secs()).unwrap_or(0);
    let site = FN_BUDGET_SITE.with(|s| s.borrow().clone());
    let at = site.map(|s| format!(" in {s}")).unwrap_or_default();
    Some(KunaError::lowlevel(format!("{BUDGET_EXCEEDED} ({secs} s){at}")))
}

const BUDGET_EXCEEDED: &str = "per-function decompile budget exceeded";
const MEMORY_EXCEEDED: &str = "per-function memory limit exceeded";

/// (kuna decompile-all watchdog) Bounds the rendering of a function by what
/// its drive left of the per-function budget ([`Funcdata::render_budget`]):
/// until dropped, that is the deadline the printer's probes read, counted from
/// when rendering starts. A function decompiled with no budget renders
/// unbounded.
pub struct RenderBudget {
    scope: Option<DeadlineScope>,
    secs: u64,
}

impl RenderBudget {
    pub fn enter(arch: &Architecture, fd: &Funcdata) -> Self {
        let deadline = fd.render_budget().map(|left| std::time::Instant::now() + left);
        RenderBudget {
            scope: deadline.map(|d| DeadlineScope::enter(Some(d))),
            secs: fn_budget(arch).map_or(0, |b| b.as_secs()),
        }
    }

    /// Has the budget run out? Names `site` when it has and no probe named one.
    pub fn spent_in(&self, site: &str) -> bool {
        self.scope.is_some() && deadline_passed_in(site)
    }

    /// The per-function error once rendering ran past the budget, naming
    /// where it ran out.
    pub fn error(&self) -> Option<KunaError> {
        if !self.spent_in("rendering C") {
            return None;
        }
        let site = FN_BUDGET_SITE.with(|s| s.borrow().clone()).unwrap_or_default();
        Some(KunaError::lowlevel(format!("{BUDGET_EXCEEDED} ({} s) in {site}", self.secs)))
    }
}

/// Publishes a drive's deadline to [`deadline_passed`], with no budget site
/// named yet and no [`budget_probe`] spent, and restores the ones before it
/// when the drive ends.
pub(crate) struct DeadlineScope(Option<std::time::Instant>, Option<String>, bool);

impl DeadlineScope {
    pub(crate) fn enter(deadline: Option<std::time::Instant>) -> Self {
        DeadlineScope(
            FN_DEADLINE.with(|d| d.replace(deadline)),
            FN_BUDGET_SITE.with(|s| s.borrow_mut().take()),
            FN_SPENT.with(|s| s.replace(false)),
        )
    }
}

impl Drop for DeadlineScope {
    fn drop(&mut self) {
        FN_DEADLINE.with(|d| d.set(self.0));
        FN_BUDGET_SITE.with(|s| *s.borrow_mut() = self.1.take());
        FN_SPENT.with(|s| s.set(self.2));
    }
}
