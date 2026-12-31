//! Port of the **early S2/S3** Action classes from `decompiler/cpp/coreaction.{cc,hh}`.
//!
//! # What this is
//!
//! This file is the W5 `w5-s3-coreaction-early` item: the *early plane* of
//! [`Action`](crate::action::Action) classes that run before prototype recovery
//! begins.  These are the function-setup actions (`start`/`stop`/`startcleanup`/
//! `starttypes`), the SSA-construction wrappers (`constbase`/`spacebase`/
//! `heritage`/`nonzeromask`/`varnodeprops`), the basic-block-graph cleanup
//! actions (`unreachable`/`donothing`/`latedonothing`/`redundbranch`/
//! `determinedbranch`), and the normalization setup (`normalizesetup`).
//!
//! Each is an [`Action`] trait impl per the `action.rs` registration
//! convention: it embeds an [`ActionBase`] (the engine-owned name/group/flags/
//! status/breakpoint/counter store), keeps the **exact** `name()` string and
//! group/flags the C++ constructor used, and transcribes the `apply` body's
//! algorithm structure verbatim (same iteration order, tie-breakers, and change
//! signalling via `base_mut().count += 1`).
//!
//! # Boundary (where this item stops — drawn at a clean class line)
//!
//! Ported here, in **C++ definition order** (`coreaction.hh`):
//!
//! | C++ class | `name()` | group/flags | status |
//! |---|---|---|---|
//! | `ActionStart` | `"start"` | `0` | wrapper, STUB body |
//! | `ActionStop` | `"stop"` | `0` | wrapper, STUB body |
//! | `ActionStartCleanUp` | `"startcleanup"` | `0` | wrapper, STUB body |
//! | `ActionStartTypes` | `"starttypes"` | `0` | realized (`start_type_recovery`) |
//! | `ActionConstbase` | `"constbase"` | `0` | STUB body (W4 inject/track) |
//! | `ActionSpacebase` | `"spacebase"` | `0` | wrapper, STUB body |
//! | `ActionHeritage` | `"heritage"` | `0` | wrapper, STUB body (W4 driver) |
//! | `ActionNonzeroMask` | `"nonzeromask"` | `0` | wrapper, STUB body |
//! | `ActionVarnodeProps` | `"varnodeprops"` | `0` | STUB body (W3-vn/W4) |
//! | `ActionUnreachable` | `"unreachable"` | `0` | partial (read realized, surgery STUB) |
//! | `ActionDoNothing` | `"donothing"` | `rule_repeatapply` | partial (flags realized, surgery STUB) |
//! | `ActionLateDoNothing` | `"latedonothing"` | `0` | partial (flags realized, surgery STUB) |
//! | `ActionRedundBranch` | `"redundbranch"` | `0` | partial (splice realized, removeBranch STUB) |
//! | `ActionDeterminedBranch` | `"determinedbranch"` | `0` | realized (detect + `removeBranch`) |
//! | `ActionNormalizeSetup` | `"normalizesetup"` | `rule_onceperfunc` | realized `reset`, STUB body (W4 proto) |
//!
//! **The boundary** is the next class, [`ActionDeadCode`] (`coreaction.hh:565`,
//! `name() == "deadcode"`).  Its `apply` body needs `FuncCallSpecs` /
//! `Funcdata::getCallSpecs` / `markConsumedParameters` / `gatherConsumedReturn`
//! — the **prototype/call-spec analysis plane** (W6/W7).  `ActionDeadCode`,
//! `ActionConditionalConst`, `ActionSwitchNorm` and everything from
//! `ActionPrototypeTypes` onward are **left for the later coreaction items**
//! (W6/W7/W8), as the item brief directs.
//!
//! # Stubs (do NOT invent these behaviors)
//!
//! Several early-action `apply` bodies are a single call into a `Funcdata`
//! primitive that is itself stubbed to another wave and **not present in the
//! merged tree**:
//!
//! * SSA / processing primitives `startProcessing`, `stopProcessing`,
//!   `startCleanUp`, `spacebase`, `opHeritage`, `calcNZMask` (W3-op / W4 — the
//!   heritage driver itself is `// STUB(W4)` in `heritage.rs`).
//! * Block-graph surgery `removeUnreachableBlocks`, `removeBranch`,
//!   `removeDoNothingBlock`, and the predicates `BlockBasic::isDoNothing`,
//!   `unblockedMulti`, `hasNoImmediateCopy` (W3-block / `funcdata_block`).
//! * Varnode loc-set iteration `beginLoc`/`endLoc`, `getHeritagePass`, and the
//!   replace primitives `fillinReadOnly`/`replaceVolatile`/
//!   `totalReplaceConstant` (W3-vn / W4).
//! * Prototype / injection surface `getFuncProto().*`, `getArch()->context`,
//!   `pcodeinjectlib`, `doLiveInject` (W4 — `FuncProto` is an empty `Default`
//!   placeholder in `substrate/context.rs`).
//!
//! Where a primitive is **realized** the body calls it and is exercised by a
//! test.  Where it is **stubbed** the body transcribes the C++ structure and
//! routes the unrealized mutation through a `// STUB(...)`-noted private helper
//! that performs the realized read/predicate work and returns `0` changes (the
//! C++ contract: changes are signalled by incrementing `count`).  Every stub is
//! reported in this item's `losses` so the owning wave can finish the wiring.
//!
//! # Registration
//!
//! W8 assembles `universalAction` by constructing these leaf actions with
//! [`ActionGroup::add_action`](crate::action::ActionGroup::add_action).  The
//! constructor convention mirrors the C++ `Action(flags,name,group)` ctor: each
//! type exposes `new(group)` returning the boxed action.  [`early_actions`]
//! enumerates the full early set in C++ definition order for the W8 assembler.

use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::action::{ruleflags, Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::funcdata::Funcdata;

// =============================================================================
// Setup actions (coreaction.hh:34-86)
// =============================================================================

/// Gather raw p-code for a function (C++ `ActionStart`, `coreaction.hh:34`).
///
/// `apply` is `data.startProcessing(); return 0;`.
pub struct ActionStart {
    base: ActionBase,
}

impl ActionStart {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionStart { base: ActionBase::new(0, "start", g) })
    }
}

impl Action for ActionStart {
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
        Some(Box::new(ActionStart { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++: data.startProcessing(); return 0;
        // STUB(W3-op/W4): Funcdata::startProcessing (the per-function p-code
        // gather / processing-start bookkeeping) is not in the merged tree.
        crate::p4_calls::kuna_x87emptyreturn::capture(data);
        crate::p4_calls::kuna_x87free::annotate(data);
        crate::kuna_flagwidth::capture(data);
        0
    }
}

/// Do any post-processing after decompilation (C++ `ActionStop`,
/// `coreaction.hh:46`).
///
/// `apply` is `data.stopProcessing(); return 0;`.
pub struct ActionStop {
    base: ActionBase,
}

impl ActionStop {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionStop { base: ActionBase::new(0, "stop", g) })
    }
}

impl Action for ActionStop {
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
        Some(Box::new(ActionStop { base: self.base.clone() }))
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++: data.stopProcessing(); return 0;
        // STUB(W3-op/W4): Funcdata::stopProcessing not in the merged tree.
        0
    }
}

/// Start clean up after main transform phase (C++ `ActionStartCleanUp`,
/// `coreaction.hh:58`).
///
/// `apply` is `data.startCleanUp(); return 0;`.
pub struct ActionStartCleanUp {
    base: ActionBase,
}

impl ActionStartCleanUp {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionStartCleanUp { base: ActionBase::new(0, "startcleanup", g) })
    }
}

impl Action for ActionStartCleanUp {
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
        Some(Box::new(ActionStartCleanUp { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        data.start_clean_up();
        0
    }
}

/// Allow type recovery to start happening (C++ `ActionStartTypes`,
/// `coreaction.hh:74`).
///
/// `reset` marks the function for data-type analysis; `apply` flags that
/// analysis has started.  Both Funcdata hooks are **realized** in the merged
/// tree (`set_type_recovery` / `start_type_recovery`).
pub struct ActionStartTypes {
    base: ActionBase,
}

impl ActionStartTypes {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionStartTypes { base: ActionBase::new(0, "starttypes", g) })
    }
}

impl Action for ActionStartTypes {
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
        Some(Box::new(ActionStartTypes { base: self.base.clone() }))
    }
    /// C++ `ActionStartTypes::reset`: `{ data.setTypeRecovery(true); }`.
    ///
    /// Faithful: the C++ override *replaces* `Action::reset` and does **not**
    /// chain to it, so the base status/warning latch is intentionally left
    /// untouched here — only the function's type-recovery flag is set.
    fn reset(&mut self, data: &mut Funcdata) {
        data.set_type_recovery(true);
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        if data.start_type_recovery() {
            self.base.count += 1;
        }
        0
    }
}

// =============================================================================
// SSA-construction wrappers (coreaction.hh:259-301) + ActionVarnodeProps
// =============================================================================

/// Search for input Varnodes that have officially-provided constant values
/// (C++ `ActionConstbase`, `coreaction.hh:259`).
///
/// The C++ body injects `uponentry` p-code for the prototype model and lays
/// down COPY ops for every \e tracked register with a user-supplied constant.
pub struct ActionConstbase {
    base: ActionBase,
}

impl ActionConstbase {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionConstbase { base: ActionBase::new(0, "constbase", g) })
    }
}

impl Action for ActionConstbase {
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
        Some(Box::new(ActionConstbase { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:693.
        if data.bblocks_get_size() == 0 {
            return 0; // No blocks
        }
        // Entry block (block 0) — constructed to have nothing falling into it.
        let bb = data.bblocks_get_block(0);
        let bb_start = data.bblocks_block_start(bb);

        if let Err(error) = crate::kuna_callmechanisms::apply_entry(data)
            .and_then(|_| crate::p4_calls::kuna_registerslots::apply(data))
        {
            data.kuna_call_mechanisms.failure = Some(error.to_string());
            return 0;
        }

        // C++ takes a copy; the per-function `glb` skeleton holds a snapshot of the
        // engine track base (taken at `build_arch_handle`), so clone the queried set
        // out before mutating the funcdata.
        let func_addr = data.get_address().clone();
        let arch = data.get_arch().clone();
        let trackset: Vec<kuna_sleigh::globalcontext::TrackedContext> =
            arch.get_tracked_set(&func_addr).clone();
        if trackset.is_empty() {
            return 0;
        }

        // For each tracked register: emit a `COPY #val` whose output is the
        // register storage, inserted at the start of the entry block.
        for ctx in &trackset {
            if crate::kuna_entryregister::returned_through(data, &ctx.loc) {
                continue;
            }
            let space = ctx
                .loc
                .space
                .as_ref()
                .expect("ActionConstbase: tracked register has null space")
                .clone();
            let addr = kuna_base::address::Address::new(space, ctx.loc.offset);
            let size = ctx.loc.size as int4;
            let properties = arch.query_global_properties(&addr, size, &bb_start);
            // A volatile read must sample the register. A seed COPY would
            // instead introduce a volatile write before the first instruction.
            if properties & crate::varnode::varnode_flags::volatil != 0 {
                continue;
            }
            let op = data.new_op(1, bb_start.clone());
            data.new_varnode_out(size, &addr, op).expect("ActionConstbase: newVarnodeOut");
            let vnin = data.new_constant(size, ctx.val);
            data.op_set_opcode_code(op, OpCode::CPUI_COPY);
            data.op_set_input(op, vnin, 0).expect("ActionConstbase: opSetInput");
            // An entry assumption about a global register isn't a write to it.
            if properties & crate::varnode::varnode_flags::persist != 0 {
                data.op_mark_non_printing_pub(op);
            }
            data.op_insert_begin(op, bb);
            crate::kuna_entryregister::mark(data, op, &ctx.loc);
        }
        0
    }
}

/// Mark Varnode objects that hold stack-pointer values and set up special
/// data-types (C++ `ActionSpacebase`, `coreaction.hh:270`).
///
/// `apply` is `data.spacebase(); return 0;`.
pub struct ActionSpacebase {
    base: ActionBase,
}

impl ActionSpacebase {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionSpacebase { base: ActionBase::new(0, "spacebase", g) })
    }
}

impl Action for ActionSpacebase {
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
        Some(Box::new(ActionSpacebase { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1648.
        data.spacebase();
        0
    }
}

/// Build the SSA representation for the function (C++ `ActionHeritage`,
/// `coreaction.hh:282`).
///
/// `apply` is `data.opHeritage(); return 0;` — one pass of the heritage driver.
pub struct ActionHeritage {
    base: ActionBase,
}

impl ActionHeritage {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionHeritage { base: ActionBase::new(0, "heritage", g) })
    }
}

impl Action for ActionHeritage {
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
        Some(Box::new(ActionHeritage { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.hh:289.
        // `opHeritage` drives the owned Heritage engine (heritage.rs), mutating
        // the live Funcdata into SSA form (reads linked to writes, MULTIEQUAL
        // phi-nodes placed at dominance frontiers).  The action always reports 0
        // changes (the C++ does too — heritage registers no change count, which
        // is why `break action heritage` never fires; see kuna/goldens.py B3).
        // (kuna decompile-all watchdog) thread the per-function deadline into
        // the heritage per-space loop; `None` everywhere but a budgeted drive.
        if let Err(error) = data.op_heritage_with_deadline(ctx.deadline) {
            ctx.error = Some(error);
            return -1;
        }
        if let Err(error) = crate::p2_lift::kuna_opendispatch::resolve_returns(data) {
            ctx.error = Some(error);
            return -1;
        }
        if data.get_arch().pass_through {
            crate::kuna_entryreads::capture(data);
        }
        if data.get_arch().call_target_c {
            crate::p4_calls::kuna_forwardedargs::capture(data);
        }
        // (kuna) Expand a frame `rep movs` with a known count before the stack's
        // first heritage (`kuna_repframecopy.rs`).
        crate::p3_dataflow::kuna_repframecopy::expand_all(data);
        crate::kuna_unoptimized::detect(data);
        crate::kuna_framealign::record(data);
        crate::p8_structure::kuna_o0returns::record(data);
        crate::p8_structure::kuna_o0select::record(data);
        crate::p2_lift::kuna_o0switch::record(data);
        crate::p8_structure::kuna_o0jumps::record(data);
        crate::p8_structure::kuna_o0gotos::record(data);
        // (kuna) Fold the x86-64 System V variadic register-save prologue
        // while the stack is not yet heritaged (`kuna_varargsave.rs`).
        crate::kuna_varargsave::fold(data);
        crate::kuna_homespill::record(data);
        crate::kuna_lockedcallargs::record(data);
        // (kuna) Repair any synthetic lowered-switch BRANCHIND whose input
        // heritage normalized away (see `kuna_repair_lowered_switch_inputs`).
        // A no-op unless a lowered-switch was installed this function, so it
        // never perturbs the datatest corpus.
        data.kuna_repair_lowered_switch_inputs();
        0
    }
}

/// Calculate the non-zero mask property on all Varnodes (C++ `ActionNonzeroMask`,
/// `coreaction.hh:293`).
///
/// `apply` is `data.calcNZMask(); return 0;`.
pub struct ActionNonzeroMask {
    base: ActionBase,
}

impl ActionNonzeroMask {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionNonzeroMask { base: ActionBase::new(0, "nonzeromask", g) })
    }
}

impl Action for ActionNonzeroMask {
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
        Some(Box::new(ActionNonzeroMask { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        data.calc_nz_mask();
        0
    }
}

/// Apply special properties (read-only / volatile) to Varnodes built out of
/// legal parameters (C++ `ActionVarnodeProps`, `coreaction.hh:222`).
///
/// The C++ walks the loc-set, clearing `AutoLiveHold` once heritage has run,
/// replacing read-only / volatile Varnodes with their image lookup / p-code, and
/// const-folding Varnodes whose consumed-bits and non-zero mask are disjoint.
pub struct ActionVarnodeProps {
    base: ActionBase,
}

impl ActionVarnodeProps {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionVarnodeProps { base: ActionBase::new(0, "varnodeprops", g) })
    }
}

impl Action for ActionVarnodeProps {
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
        Some(Box::new(ActionVarnodeProps { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1298.
        let cachereadonly = data.get_arch().readonly_propagate();
        let pass = data.get_heritage_pass();

        // The C++ advances the iterator before vn may be deleted/rewritten; the
        // faithful Rust mirror snapshots the loc-set order once (a vn only ever
        // loses descendants here, never gains them, so a snapshot is sound).
        let locs: Vec<crate::context::VarnodeId> = data.vbank().iter_loc().collect();
        for vn in locs {
            // The varnode may have been freed by an earlier replace (the C++
            // `*iter++` already moved past it; a freed-mid-loop vn is simply
            // skipped — its descend list is now empty).
            let info = match data.vbank().get(vn) {
                Some(v) => (
                    v.is_annotation(),
                    v.get_size(),
                    v.is_auto_live_hold(),
                    v.is_written(),
                    v.has_action_property(),
                    v.is_read_only(),
                    v.is_external_ref(),
                    v.is_volatile(),
                    v.get_nz_mask(),
                    v.get_consume(),
                    v.is_constant(),
                    v.has_no_descend(),
                    v.get_def(),
                ),
                None => continue,
            };
            let (
                is_annotation,
                vn_size,
                is_auto_live_hold,
                is_written,
                has_action_property,
                is_read_only,
                is_external_ref,
                is_volatile,
                nz_mask,
                consume,
                is_constant,
                has_no_descend,
                def,
            ) = info;

            if is_annotation {
                continue;
            }

            if is_auto_live_hold {
                if pass > 0 {
                    // The C++ skips clearing when the value is a LOAD through a
                    // constant/readonly pointer (possibly behind one COPY), so the
                    // hold survives until the LOAD has been resolved.
                    let mut skip = false;
                    if is_written {
                        let loadop = def.expect("varnodeprops: written vn has no def");
                        if data.obank().get(loadop).map(|o| o.code()) == Some(OpCode::CPUI_LOAD) {
                            let mut ptr = data.obank().get(loadop).and_then(|o| o.get_in(1));
                            if let Some(p) = ptr {
                                let (pc, pro, pw, pdef) = {
                                    let v = data.vbank().get(p).expect("varnodeprops: stale ptr");
                                    (v.is_constant(), v.is_read_only(), v.is_written(), v.get_def())
                                };
                                if pc || pro {
                                    skip = true;
                                } else if pw {
                                    let copyop = pdef.expect("varnodeprops: written ptr has no def");
                                    if data.obank().get(copyop).map(|o| o.code())
                                        == Some(OpCode::CPUI_COPY)
                                    {
                                        ptr = data.obank().get(copyop).and_then(|o| o.get_in(0));
                                        if let Some(p2) = ptr {
                                            let (c2, r2) = {
                                                let v = data
                                                    .vbank()
                                                    .get(p2)
                                                    .expect("varnodeprops: stale ptr2");
                                                (v.is_constant(), v.is_read_only())
                                            };
                                            if c2 || r2 {
                                                skip = true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    skip |= crate::kuna_stackalias::holds_store(data, vn);
                    skip |= data.kuna_stack_scope_holds.contains(&vn);
                    skip |= def.is_some_and(|op| crate::p3_dataflow::kuna_volatileload::is_volatile(data, op));
                    if !skip {
                        data.vbank_mut()
                            .get_mut(vn)
                            .expect("varnodeprops: stale vn")
                            .clear_auto_live_hold();
                        self.base.count += 1;
                    }
                }
            } else if has_action_property {
                // (kuna `dynrelocs`) `cachereadonly` is the program-wide `option
                // readonly`. A PT_GNU_RELRO-frozen dynamic-relocation slot folds
                // regardless: its value was computed by the linker and the range
                // is mprotected read-only before main, so the fold is a fact, not
                // a policy. The range list is empty on every non-ELF path.
                let dynreloc_fold = is_read_only
                    && !cachereadonly
                    && !data.get_arch().dynreloc_const.is_empty()
                    && data
                        .vbank()
                        .get(vn)
                        .is_some_and(|v| data.get_arch().dynreloc_const_contains(v.get_offset()));
                // (kuna `litpoolconst`) The same narrow exception for the
                // program's own instruction stream: an ARM immediate too wide to
                // encode is parked in a literal pool in `.text` and loaded
                // PC-relatively, and `r-x` memory cannot be written, so the word
                // in the image IS the run-time value. The range list is empty on
                // every path that has no object loader.
                let litpool_fold = is_read_only
                    && !cachereadonly
                    && data
                        .vbank()
                        .get(vn)
                        .is_some_and(|v| {
                            data.get_arch().litpool_const_contains(v.get_offset(), vn_size as u32)
                        });
                // (kuna) A float sign or magnitude mask a logical operation
                // reads is its constant whatever the policy; one too wide for
                // a constant folds slice by slice (`kuna_signmask`). A range
                // marked volatile is read every time.
                let signmask = is_read_only && !is_external_ref && !is_written && !is_volatile;
                let signmask_fold =
                    signmask && !cachereadonly && crate::p3_dataflow::kuna_signmask::folds(data, vn);
                if signmask
                    && vn_size > 8
                    && crate::p3_dataflow::kuna_signmask::fold_slices(data, vn)
                {
                    self.base.count += 1;
                }
                // A loader-resolved external reference's symbolic identity
                // outranks every policy for folding its on-disk bytes.
                if !is_external_ref
                    && (cachereadonly || dynreloc_fold || litpool_fold || signmask_fold)
                    && is_read_only
                {
                    if data.fillin_read_only(vn).unwrap_or(false) {
                        self.base.count += 1;
                    }
                } else if is_volatile {
                    if data.replace_volatile(vn).unwrap_or(false) {
                        self.base.count += 1;
                    }
                }
            } else if (nz_mask & consume) == 0 && (vn_size as usize) <= std::mem::size_of::<uintb>() {
                // FIXME: uintb should be arbitrary precision
                if is_constant {
                    continue; // Don't replace a constant
                }
                // Don't replace a COPY of a non-zero constant (let constant
                // propagation do COPY-0 -> 0, avoiding infinite recursion).
                if is_written {
                    let defop = def.expect("varnodeprops: written vn has no def");
                    if data.obank().get(defop).map(|o| o.code()) == Some(OpCode::CPUI_COPY) {
                        let in0 = data.obank().get(defop).and_then(|o| o.get_in(0));
                        if let Some(i0) = in0 {
                            let (i0_const, i0_off) = {
                                let v = data.vbank().get(i0).expect("varnodeprops: stale copy in");
                                (v.is_constant(), v.get_offset())
                            };
                            if i0_const && i0_off == 0 {
                                continue;
                            }
                        }
                    }
                }
                if !has_no_descend {
                    let _ = data.total_replace_constant(vn, 0);
                    self.base.count += 1;
                }
            }
        }
        0
    }
}

// =============================================================================
// Block-graph cleanup actions (coreaction.hh:492-545)
// =============================================================================

/// Remove unreachable blocks (C++ `ActionUnreachable`, `coreaction.hh:492`).
///
/// `apply` is `if (data.removeUnreachableBlocks(true,false)) count+=1; return 0;`.
pub struct ActionUnreachable {
    base: ActionBase,
}

impl ActionUnreachable {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionUnreachable { base: ActionBase::new(0, "unreachable", g) })
    }
}

impl Action for ActionUnreachable {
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
        Some(Box::new(ActionUnreachable { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:3560
        // The reachability sweep + block deletion is now realized: unreachable
        // blocks are collected from the entry's reachable set, severed, and
        // removed (stranded reads rewritten to 0xBADDEF via descend2Undef).  A
        // LowlevelError on the surgery path (C++ `throw`) surfaces as a panic.
        if data
            .remove_unreachable_blocks(true, false)
            .expect("ActionUnreachable: removeUnreachableBlocks")
        {
            self.base.count += 1;
        }
        0
    }
}

/// Remove blocks that do nothing (C++ `ActionDoNothing`, `coreaction.hh:503`).
///
/// `rule_repeatapply`: the C++ removes one do-nothing block per call and re-runs
/// until none remain.
pub struct ActionDoNothing {
    base: ActionBase,
}

impl ActionDoNothing {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionDoNothing {
            base: ActionBase::new(ruleflags::rule_repeatapply, "donothing", g),
        })
    }
}

impl Action for ActionDoNothing {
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
        Some(Box::new(ActionDoNothing { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:3569.
        // The `clearDelayedDonothing()` sweep runs on every block on every call,
        // independent of removal.  Then we walk for do-nothing blocks: the first
        // removable one is removed and we return (C++ removes one per call and
        // re-runs under `rule_repeatapply`).
        let size = data.bblocks_get_size();
        for i in 0..size {
            let bb = data.bblocks_get_block(i);
            data.bblocks_mut().block_mut(bb).clear_delayed_donothing();
        }
        let size = data.bblocks_get_size();
        for i in 0..size {
            let bb = data.bblocks_get_block(i);
            if !data.bb_is_do_nothing(bb) {
                continue;
            }
            // Infinite-loop do-nothing block: warn once, mark, leave in place.
            if data.bblocks_ref().block(bb).size_out() == 1
                && data.bblocks_ref().block(bb).get_out(0) == bb
            {
                if !data.bblocks_ref().block(bb).is_donothing_loop() {
                    data.bblocks_mut().block_mut(bb).set_donothing_loop();
                    // data.warning("Do nothing block with infinite loop", ...) -- W4
                    // warning facility; the mark is the realized side effect.
                }
            } else if data.bb_unblocked_multi(bb, 0) {
                if data.is_normalization_on() || data.bb_has_no_immediate_copy(bb, 0) {
                    if data.remove_do_nothing_block(bb).is_ok() {
                        self.base.count += 1;
                        return 0;
                    }
                } else {
                    // Immediate COPYs but otherwise removable -> defer to
                    // ActionLateDoNothing (after the COPYs are trimmed).
                    data.bblocks_mut().block_mut(bb).set_delayed_donothing();
                }
            }
        }
        0
    }
}

/// Remove blocks that do nothing after variable merging (C++ `ActionLateDoNothing`,
/// `coreaction.hh:514`).
pub struct ActionLateDoNothing {
    base: ActionBase,
}

impl ActionLateDoNothing {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionLateDoNothing { base: ActionBase::new(0, "latedonothing", g) })
    }

    /// Does removing the given block create a redundant branch point?
    /// (C++ `ActionLateDoNothing::removingCreatesRedundancy`, coreaction.cc:3604).
    ///
    /// For each in-edge of `bl`, if every *other* out-edge of that predecessor
    /// already leads to `bl`'s single successor (`outbl`, possibly via `bl`),
    /// removing `bl` would create a redundant edge.  Pure block-graph read; all
    /// accessors (`size_out`/`size_in`/`get_out`/`get_in`) are realized.
    fn removing_creates_redundancy(data: &Funcdata, bl: crate::context::BlockId) -> bool {
        let graph = data.bblocks_ref();
        let outbl = graph.block(bl).get_out(0);
        let size_in = graph.block(bl).size_in();
        for i in 0..size_in {
            let inbl = graph.block(bl).get_in(i);
            if graph.block(inbl).size_out() == 1 {
                continue;
            }
            let inbl_size_out = graph.block(inbl).size_out();
            let mut count = 0;
            while count < inbl_size_out {
                let curbl = graph.block(inbl).get_out(count);
                // Check if this edge goes to outbl (possibly via bl)
                if curbl != bl && curbl != outbl {
                    break;
                }
                count += 1;
            }
            if count == inbl_size_out {
                // All edges lead to outbl
                return true;
            }
        }
        false
    }
}

impl Action for ActionLateDoNothing {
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
        Some(Box::new(ActionLateDoNothing { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:3623.
        // Collect the removable delayed-do-nothing blocks, then remove them.
        let size = data.bblocks_get_size();
        let mut remove_list: Vec<crate::context::BlockId> = Vec::new();
        for i in 0..size {
            let bb = data.bblocks_get_block(i);
            if !data.bblocks_ref().block(bb).is_delayed_donothing() {
                continue;
            }
            if !data.bb_is_do_nothing(bb) {
                continue;
            }
            if data.bblocks_ref().block(bb).size_out() == 1
                && data.bblocks_ref().block(bb).get_out(0) == bb
            {
                // Infinite loop: warn once, mark, leave in place.
                if !data.bblocks_ref().block(bb).is_donothing_loop() {
                    data.bblocks_mut().block_mut(bb).set_donothing_loop();
                    // data.warning("Do nothing block with infinite loop", ...) -- W4
                }
            } else if data.bb_unblocked_multi(bb, 0) {
                remove_list.push(bb);
            }
        }
        for bb in remove_list {
            // (kuna) Asked as each block goes: of two empty arms the second one stays, or their branch
            // would lead twice to one block, and an `if` around it could not be structured.
            if ActionLateDoNothing::removing_creates_redundancy(data, bb) {
                continue;
            }
            if data.remove_do_nothing_block(bb).is_ok() {
                self.base.count += 1;
            }
        }
        0
    }
}

/// Get rid of redundant branches: duplicate edges between the same input and
/// output block (C++ `ActionRedundBranch`, `coreaction.hh:526`).
pub struct ActionRedundBranch {
    base: ActionBase,
}

impl ActionRedundBranch {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionRedundBranch { base: ActionBase::new(0, "redundbranch", g) })
    }
}

impl Action for ActionRedundBranch {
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
        Some(Box::new(ActionRedundBranch { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:3650.
        // The single-out **splice** path is realized (Funcdata::splice_block_basic
        // exists, though it itself `Err`s on a trailing branch op — STUB(W3-op));
        // the n-way `removeBranch` is a funcdata_block stub.
        // (kuna) A chain of blocks is spliced one by one, so its ops are numbered once at its
        // end, and loops and dominators once after all chains. Only the first splice can
        // change the block order that this scan follows.
        let mut ordered = false;
        let mut stale = false;
        let mut grown = None;
        let mut i: i32 = 0;
        while i < data.bblocks_get_size() {
            let bb = data.bblocks_get_block(i);
            let size_out = data.bblocks_ref().block(bb).size_out();
            if size_out == 0 {
                i += 1;
                continue;
            }
            let bl = data.bblocks_ref().block(bb).get_out(0);
            if size_out == 1 {
                let bl_size_in = data.bblocks_ref().block(bl).size_in();
                let bl_is_entry = data.bblocks_ref().block(bl).is_entry_point();
                let bb_is_switch = data.bblocks_ref().block(bb).is_switch_out();
                // Do not splice a block coming from a single-exit switch — this
                // prevents possible second-stage recovery.
                if bl_size_in == 1 && !bl_is_entry && !bb_is_switch {
                    // splice_block_basic Errs when the spliced block ends in a
                    // branch op (STUB(W3-op)); a successful splice counts as a
                    // change and resets the scan, exactly as C++ `i = -1`.
                    if let Some(done) = grown.take_if(|b| *b != bb) {
                        data.bb_set_order(done);
                    }
                    if data.splice_block_only(bb).is_ok() {
                        grown = Some(bb);
                        if ordered {
                            stale = true;
                        } else {
                            data.structure_reset();
                            ordered = true;
                        }
                        self.base.count += 1;
                        i = -1; // This removed one block, so reset i
                    }
                }
                i += 1;
                continue;
            }
            // Are all exits to the same block (bl)?
            let mut j = 1;
            while j < size_out {
                if data.bblocks_ref().block(bb).get_out(j) != bl {
                    break;
                }
                j += 1;
            }
            if j != size_out {
                i += 1;
                continue;
            }
            if let Some(done) = grown.take() {
                data.bb_set_order(done);
            }
            if std::mem::take(&mut stale) {
                data.structure_reset();
            }
            ordered = false; // Removing an edge can change the order
            // All exits go to `bl`, so the
            // branch decision is redundant: sever the duplicate edge (and drop the
            // now-decisionless CBRANCH).  C++ does NOT reset the scan here (unlike
            // the splice path), it just continues with `++i`.
            if crate::p3_dataflow::kuna_retbranch::split(data, bb, data.get_arch().ret_branch) {
                self.base.count += 1;
                i += 1;
                continue;
            }
            self.base.count += data.remove_branch(bb, 1).map(|_| 1).unwrap_or(0);
            i += 1;
        }
        if let Some(done) = grown {
            data.bb_set_order(done);
        }
        if stale {
            data.structure_reset();
        }
        0 // Indicate full rule was applied
    }
}

/// Remove conditional branches if the condition is constant (C++
/// `ActionDeterminedBranch`, `coreaction.hh:537`).
pub struct ActionDeterminedBranch {
    base: ActionBase,
}

impl ActionDeterminedBranch {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionDeterminedBranch { base: ActionBase::new(0, "determinedbranch", g) })
    }
}

impl Action for ActionDeterminedBranch {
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
        Some(Box::new(ActionDeterminedBranch { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:3688.
        // The last op of each block is a CBRANCH on a constant condition; the dead
        // edge `num` is severed by `removeBranch`, collapsing the conditional into
        // an unconditional branch.  `removeBranch` (funcdata_block) is now ported
        // (used by `ActionUnreachable` above), so this is a complete transcription.
        // `branchRemoveInternal` only severs an out-edge — it never removes a block
        // — so `bblocks_get_size()` is stable across the loop (matching the C++
        // `for(i=0;i<graph.getSize();++i)`).
        let size = data.bblocks_get_size();
        for i in 0..size {
            let bb = data.bblocks_get_block(i);
            let cbranch = match data.bb_op_tail(bb) {
                Some(op) => op,
                None => continue,
            };
            let (code, nin, is_flip) = {
                let cbranch_op = data.obank().get(cbranch).expect("determinedbranch: cbranch");
                (cbranch_op.code(), cbranch_op.num_input(), cbranch_op.is_boolean_flip())
            };
            if code != OpCode::CPUI_CBRANCH {
                continue;
            }
            // A valid CBRANCH always has 2 inputs; a transient sub-2-input op (e.g.
            // mid-conversion) is not a determined branch — skip it (C++ `getIn(1)`
            // assumes the canonical form, which `bb_op_tail` may briefly violate).
            if nin < 2 {
                continue;
            }
            let cond_vn_id = data.obank().get(cbranch).expect("determinedbranch: cbranch").get_in(1);
            let cond_vn_id = match cond_vn_id {
                Some(v) => v,
                None => continue,
            };
            let val: uintb = {
                let cond_vn = data.vbank().get(cond_vn_id).expect("determinedbranch: cond vn");
                if !cond_vn.is_constant() {
                    continue;
                }
                cond_vn.get_offset()
            };
            let num: kuna_base::types::int4 = if (val != 0) != is_flip { 0 } else { 1 };
            self.base.count += data.remove_branch(bb, num).map(|_| 1).unwrap_or(0);
        }
        0
    }
}

// =============================================================================
// Normalize setup (coreaction.hh:642)
// =============================================================================

/// Prepare function prototypes for the "normalize" simplification style (C++
/// `ActionNormalizeSetup`, `coreaction.hh:642`).
///
/// `reset` marks the function as being normalized (realized via
/// `set_normalization`); `apply` strips input/output/model locks from the
/// prototype.
pub struct ActionNormalizeSetup {
    base: ActionBase,
}

impl ActionNormalizeSetup {
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionNormalizeSetup {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "normalizesetup", g),
        })
    }
}

impl Action for ActionNormalizeSetup {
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
        Some(Box::new(ActionNormalizeSetup { base: self.base.clone() }))
    }
    /// C++ `ActionNormalizeSetup::reset`: `{ data.setNormalization(true); }`.
    ///
    /// Faithful: the C++ override *replaces* `Action::reset` (does not chain to
    /// it), so the base status/warning latch is intentionally left untouched
    /// here — only the function's normalization flag is set.
    fn reset(&mut self, data: &mut Funcdata) {
        data.set_normalization(true);
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:4801
        //   FuncProto &fp(data.getFuncProto());
        //   fp.clearInput();
        //   fp.setModelLock(false);   // forces model re-evaluation
        //   fp.setOutputLock(false);
        //   return 0;
        // STUB(W4): FuncProto is an empty Default placeholder in substrate/context.rs;
        // clearInput / setModelLock / setOutputLock are W4 prototype surfaces.
        // The realized `reset` already flips the function into normalization mode;
        // the lock-stripping is deferred to the prototype wave (no change count).
        0
    }
}

// =============================================================================
// W8 registration hook
// =============================================================================

/// Construct the full early-action set in **C++ definition order**
/// (`coreaction.hh`), all bound to `group`.
///
/// W8 assembles `universalAction` by pushing these into the appropriate
/// [`ActionGroup`](crate::action::ActionGroup) via
/// [`add_action`](crate::action::ActionGroup::add_action).  The real
/// `universalAction` interleaves these with actions from other coreaction items
/// (and assigns each its own group string); this helper just enumerates the
/// classes this item owns so the assembler has a single ordered source.
pub fn early_actions(group: &str) -> Vec<Box<dyn Action>> {
    vec![
        ActionStart::boxed(group),
        ActionStop::boxed(group),
        ActionStartCleanUp::boxed(group),
        ActionStartTypes::boxed(group),
        ActionConstbase::boxed(group),
        ActionSpacebase::boxed(group),
        ActionHeritage::boxed(group),
        ActionNonzeroMask::boxed(group),
        ActionVarnodeProps::boxed(group),
        ActionUnreachable::boxed(group),
        ActionDoNothing::boxed(group),
        ActionLateDoNothing::boxed(group),
        ActionRedundBranch::boxed(group),
        ActionDeterminedBranch::boxed(group),
        ActionNormalizeSetup::boxed(group),
    ]
}

#[cfg(test)]
mod tests;
