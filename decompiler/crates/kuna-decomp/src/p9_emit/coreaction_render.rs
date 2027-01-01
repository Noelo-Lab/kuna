//! Port of the **remaining** Action classes from `decompiler/cpp/coreaction.{cc,hh}`
//! — the S3/S5/S8/S9 analysis, local-recovery, type-inference, cast/render plane.
//!
//! # What this is
//!
//! This file is the W8 `w8-s9-coreaction-render` item.  Together with
//! [`coreaction_early`](crate::coreaction_early) (early S2/S3 setup + SSA wrappers),
//! [`coreaction_protos`](crate::coreaction_protos) (S4 prototype recovery), and
//! [`coreaction_cleanup`](crate::coreaction_cleanup) (S6/S7 merge + marking + casts),
//! it completes the **full set** of `Action` classes declared in `coreaction.hh`.
//!
//! Where the three sibling modules covered the setup / prototype / merge planes,
//! this file picks up every other concrete `Action` in `coreaction.hh` that those
//! modules left unported: the stack-pointer/lane/segment transforms, the
//! conditional-constant / dead-code / switch-normalization passes, the indirect
//! de-virtualization and global-pointer recovery, the local-variable / stack-frame
//! restructuring, the dynamic-symbol attachment, the prototype-warning and
//! internal-storage finalizers, and `ActionInferTypes` (the type-propagation
//! engine whose result the `casts` group renders).  Despite the `_render` name,
//! the residue spans S3 through S9 — the item's invariant is *completeness*, not a
//! single stage.
//!
//! Each is an [`Action`](crate::action::Action) trait impl per the `action.rs`
//! registration convention: it embeds an [`ActionBase`] (the engine-owned
//! name/group/flags/status/breakpoint/counter store), keeps the **exact**
//! `name()` string and group/flags the C++ constructor used, mirrors the C++
//! `reset(data)` override for the stateful actions, and a `clone_filtered`
//! mirroring the C++ `clone(grouplist)` group filter.  Change signalling is via
//! `base_mut().count += 1` (the C++ `count += 1`).
//!
//! # Class list (this item), in C++ definition order (`coreaction.hh`)
//!
//! | C++ class | `name()` | flags | extra state | C++ `apply` |
//! |---|---|---|---|---|
//! | `ActionStackPtrFlow` | `"stackptrflow"` | `0` | `stackspace`,`analysis_finished` | `coreaction.cc:496` |
//! | `ActionLaneDivide` | `"lanedivide"` | `rule_onceperfunc` | — | `coreaction.cc:600` |
//! | `ActionSegmentize` | `"segmentize"` | `0` | `localcount` | `coreaction.cc:639` |
//! | `ActionForceGoto` | `"forcegoto"` | `0` | — | `coreaction.cc:686` |
//! | `ActionMultiCse` | `"multicse"` | `0` | — | `coreaction.cc:894` |
//! | `ActionShadowVar` | `"shadowvar"` | `0` | — | `coreaction.cc:907` |
//! | `ActionConstantPtr` | `"constantptr"` | `0` | `localcount` | `coreaction.cc:1183` |
//! | `ActionDeindirect` | `"deindirect"` | `0` | — | `coreaction.cc:1235` |
//! | `ActionDirectWrite` | `"directwrite"` | `0` | `propagateIndirect` | `coreaction.cc:1366` |
//! | `ActionLikelyTrash` | `"likelytrash"` | `0` | — | `coreaction.cc:2198` |
//! | `ActionRestructureVarnode` | `"restructure_varnode"` | `0` | `numpass` | `coreaction.cc:2332` |
//! | `ActionMappedLocalSync` | `"mapped_local_sync"` | `0` | — | `coreaction.cc:2355` |
//! | `ActionDeadCode` | `"deadcode"` | `0` | — | `coreaction.cc:4146` |
//! | `ActionConditionalConst` | `"condconst"` | `0` | — | `coreaction.cc:4748` |
//! | `ActionSwitchNorm` | `"switchnorm"` | `0` | — | `coreaction.cc:4782` |
//! | `ActionUnjustifiedParams` | `"unjustparams"` | `0` | — | `coreaction.cc:5018` |
//! | `ActionDynamicMapping` | `"dynamicmapping"` | `0` | — | `coreaction.cc:5106` |
//! | `ActionDynamicSymbols` | `"dynamicsymbols"` | `rule_onceperfunc` | — | `coreaction.cc:5123` |
//! | `ActionInternalStorage` | `"internalstorage"` | `rule_onceperfunc` | — | `coreaction.cc:5192` |
//! | `ActionMapGlobals` | `"mapglobals"` | `rule_onceperfunc` | — | `data.mapGlobals()` (`coreaction.hh:900`) |
//! | `ActionInferTypes` | `"infertypes"` | `0` | `localcount` | `coreaction.cc:5630` |
//!
//! That is **twenty-one** live classes.  Three more `coreaction.hh` declarations
//! are **commented out upstream** and therefore not ported (they are dead code,
//! retained only as historical comments in the header):
//!
//! * `ActionCse` (`coreaction.hh:152`, the old whole-graph CSE — superseded by
//!   the `RuleSplitFlow`/`ActionMultiCse` line),
//! * `ActionParamShiftStart` (`coreaction.hh:787`),
//! * `ActionParamShiftStop` (`coreaction.hh:798`).
//!
//! With this file, the union
//! `coreaction_early ∪ coreaction_protos ∪ coreaction_cleanup ∪ coreaction_render`
//! covers **every** live `class Action* : public Action` in `coreaction.hh`.
//!
//! # Stubs (the `Funcdata` analysis/symbol/type surface is not in the merged tree)
//!
//! Like the other coreaction modules, every body here is gated on accessors that
//! the merged `Funcdata` does not yet expose — the call-spec list
//! (`getCallSpecs`/`numCalls`), the local/global scope surface
//! (`getScopeLocal`/`mapGlobals`/`spacebaseConstant`), the jump-table table
//! (`getJumpTable`/`findJumpTable`), the `Override` store (`getOverride`), the
//! lane-access map (`beginLaneAccess`), the `TypeFactory` propagation surface, the
//! Varnode consume/directwrite/ptrcheck flag bits, and the loc/def-set iterators
//! (`beginLoc`/`beginDef`/`beginOp`).  None of these are present, so — exactly as
//! in [`coreaction_cleanup`](crate::coreaction_cleanup) and
//! [`coreaction_protos`](crate::coreaction_protos) — each unrealized body:
//!
//! 1. transcribes the C++ `apply` (and the `reset` override, if any) as commented
//!    pseudocode, preserving iteration order, tie-breakers, and the `count += 1`
//!    points, then
//! 2. routes the unrealized mutation through a `// STUB(W8-funcdata)` note and
//!    returns `0` changes (the C++ contract: changes are signalled by `count`).
//!
//! The realized portion of each stateful action — the `localcount`/`numpass`/
//! `analysis_finished` early-return gating, the `reset` that zeroes that counter,
//! and the per-call `propagateIndirect`/`stackspace` configuration — **is** wired
//! and tested, since it binds only to fields this file owns.  Each unrealized stub
//! is reported in this item's `losses` so the owning wave finishes the wiring by
//! replaying the commented body against the real accessors.
//!
//! # Registration
//!
//! W8 assembles `universalAction`; this file's leaf constructors plug into it via
//! [`ActionGroup::add_action`](crate::action::ActionGroup::add_action).  The
//! constructor convention mirrors the C++ ctor: each type exposes `boxed(group)`
//! (the parameterized ones, `boxed(group, ss)` / `boxed(group, prop)`) returning
//! the boxed action.  There is no single C++ schedule slice that contains exactly
//! this set — these actions interleave with the early/protos/cleanup/blockaction
//! leaves throughout `universalAction` (`coreaction.cc:5722+`), so the W8 assembler
//! pulls individual constructors rather than a `*_actions()` bundle.  A
//! [`render_actions`] helper is provided for round-trip identity testing only.

use std::collections::HashSet;
use std::rc::Rc;

use kuna_base::address::{bit_transitions, Address};
use kuna_base::space::AddrSpace;
use kuna_base::types::uintb;
use kuna_base::error::{KunaError, KunaResult};

use crate::action::{ruleflags, Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::context::GlobalContainer;
use crate::subflow::LaneDivide;
use crate::transform::{LaneDescription, LanedRegister};

// =============================================================================
// ActionStackPtrFlow (coreaction.hh:89, coreaction.cc:496)
// =============================================================================

/// Analyze change to the stack pointer across sub-function calls (C++
/// `ActionStackPtrFlow`, `coreaction.hh:89`).
///
/// Holds the stack [`AddrSpace`] (may be absent) and an `analysis_finished` latch
/// that the C++ `reset` clears per function.  Constructed with `flags = 0`.
pub struct ActionStackPtrFlow {
    base: ActionBase,
    /// C++ `AddrSpace *stackspace` — stack space associated with the stack-pointer
    /// register (may be null).
    stackspace: Option<Rc<AddrSpace>>,
    /// C++ `bool analysis_finished` — true once analysis has been performed for
    /// the current function (cleared by `reset`).
    analysis_finished: bool,
    /// (kuna) The solve ran again for a clog behind a call it settled.
    solved_again: bool,
}

impl ActionStackPtrFlow {
    /// Construct in group `g` with stack space `ss` (C++
    /// `ActionStackPtrFlow::ActionStackPtrFlow(g,ss)`).
    pub fn boxed(g: impl Into<String>, ss: Option<Rc<AddrSpace>>) -> Box<dyn Action> {
        Box::new(ActionStackPtrFlow {
            base: ActionBase::new(0, "stackptrflow", g),
            stackspace: ss,
            analysis_finished: false,
            solved_again: false,
        })
    }
}

impl Action for ActionStackPtrFlow {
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
        // C++ clone keeps the same stackspace; analysis_finished starts unset.
        Some(Box::new(ActionStackPtrFlow {
            base: self.base.clone(),
            stackspace: self.stackspace.clone(),
            analysis_finished: false,
            solved_again: false,
        }))
    }
    /// C++ `ActionStackPtrFlow::reset`: `{ analysis_finished = false; }` (replaces
    /// `Action::reset`, does not chain).
    fn reset(&mut self, _data: &mut Funcdata) {
        self.analysis_finished = false;
        self.solved_again = false;
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:496 — ActionStackPtrFlow::apply
        if self.analysis_finished {
            return 0;
        }
        let stackspace = match &self.stackspace {
            Some(ss) => Rc::clone(ss),
            None => {
                self.analysis_finished = true; // No stack to do analysis on
                return 0;
            }
        };
        // checkClog: stack-pointer clog repair (LOAD->COPY).  spcbase index 0.
        let numchange = crate::coreaction_stackptr::check_clog(data, &stackspace, 0);
        let mut count = 0;
        if numchange > 0 {
            count += 1;
        }
        if numchange == 0 {
            // analyzeExtraPop: full linear solve + INT_ADD rewrite of the solution.
            let solved = crate::coreaction_stackptr::analyze_extra_pop(data, &stackspace, 0);
            let again = solved > 0
                && !self.solved_again
                && crate::coreaction_stackptr::clog_remains(data, &stackspace, 0);
            self.solved_again = again;
            self.analysis_finished = !again;
            count += int4::from(again);
        }
        count
    }
}

// =============================================================================
// ActionLaneDivide (coreaction.hh:113, coreaction.cc:600)
// =============================================================================

/// Find Varnodes with a vectorized lane scheme and split the lanes (C++
/// `ActionLaneDivide`, `coreaction.hh:113`).  Constructed `rule_onceperfunc`.
pub struct ActionLaneDivide {
    base: ActionBase,
}

impl ActionLaneDivide {
    /// Construct in group `g` (C++ `ActionLaneDivide::ActionLaneDivide`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionLaneDivide {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "lanedivide", g),
        })
    }
}

impl Action for ActionLaneDivide {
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
        Some(Box::new(ActionLaneDivide { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:600 — ActionLaneDivide::apply
        let mut count = 0;
        data.set_laned_reg_generated();
        // The C++ iterates the lanedMap directly; the map is not mutated during
        // the apply (only the Varnode bank is), so we snapshot the access list
        // once up front and replay it (each mode re-reads the same storage set).
        let lane_access = data.lane_access_snapshot();
        for mode in 0..3 {
            let mut all_storage_processed = true;
            for (addr, sz, laned_reg) in lane_access.iter() {
                let mut all_varnodes_processed = true;
                let mut viter: Vec<VarnodeId> =
                    data.vbank().iter_loc_size_addr(*sz, addr).collect();
                let mut failed = super::kuna_lanetrace::FailedTraces::default();
                let mut idx = 0;
                while idx < viter.len() {
                    let vn = viter[idx];
                    if data.vbank().get(vn).expect("ActionLaneDivide: stale vn").has_no_descend() {
                        idx += 1;
                        continue;
                    }
                    let split = if failed.holds(vn) {
                        Ok(false)
                    } else {
                        lane_divide_process_varnode(data, vn, laned_reg, mode, &mut failed)
                    };
                    match split {
                        Ok(true) => {
                            count += 1;
                            // Recalculate the loc bounds after a split.
                            viter = data.vbank().iter_loc_size_addr(*sz, addr).collect();
                            idx = 0;
                            all_varnodes_processed = true;
                        }
                        Ok(false) => {
                            idx += 1;
                            all_varnodes_processed = false;
                        }
                        Err(error) => {
                            data.clear_laned_access_map();
                            ctx.error = Some(error);
                            return -1;
                        }
                    }
                }
                if !all_varnodes_processed {
                    all_storage_processed = false;
                }
            }
            if all_storage_processed {
                break;
            }
        }
        data.clear_laned_access_map();
        count
    }
}

/// Determine if a putative lane size is plausible for a Varnode by examining the
/// local ops that read or write it, registering the candidate sizes (C++
/// `ActionLaneDivide::collectLaneSizes`, coreaction.cc:524). (kuna) A piece of a register that
/// is also read whole is skipped where only an undecided argument reads it ([`is_only_a_trial`]).
fn lane_divide_collect_lane_sizes(
    data: &Funcdata,
    vn: VarnodeId,
    allowed_lanes: &LanedRegister,
    check_lanes: &mut LanedRegister,
) {
    // The C++ walks `beginDescend()` (step 0), then the defining op (step 1).
    let descend: Vec<OpId> = data.descend_snapshot(vn);
    let read_whole = descend.iter().any(|&op| data.obank().get(op).is_some_and(|o| o.code() != OpCode::CPUI_SUBPIECE));
    // step 0: descendants
    for &op in descend.iter() {
        // A big register split into pieces.
        if data.obank().get(op).expect("collect_lane_sizes: stale op").code()
            != OpCode::CPUI_SUBPIECE
        {
            continue;
        }
        let out = data.obank().get(op).expect("collect_lane_sizes: stale op").get_out().expect("out");
        if read_whole && is_only_a_trial(data, out) {
            continue;
        }
        let cur_size = data.vbank().get(out).expect("collect_lane_sizes: stale out").get_size();
        if allowed_lanes.allowed_lane(cur_size) {
            check_lanes.add_lane_size(cur_size); // Register this possible size
        }
    }
    // step 1: the defining op
    let v = data.vbank().get(vn).expect("collect_lane_sizes: stale vn");
    if !v.is_written() {
        return;
    }
    let op = v.get_def().expect("collect_lane_sizes: written vn has def");
    // A big register formed from smaller pieces.
    if data.obank().get(op).expect("collect_lane_sizes: stale def op").code() != OpCode::CPUI_PIECE {
        return;
    }
    let in0 = data.obank().get(op).expect("collect_lane_sizes: stale def op").get_in(0).expect("in0");
    let in1 = data.obank().get(op).expect("collect_lane_sizes: stale def op").get_in(1).expect("in1");
    let mut cur_size = data.vbank().get(in0).expect("collect_lane_sizes: stale in0").get_size();
    let tmp_size = data.vbank().get(in1).expect("collect_lane_sizes: stale in1").get_size();
    if tmp_size < cur_size {
        cur_size = tmp_size;
    }
    if allowed_lanes.allowed_lane(cur_size) {
        check_lanes.add_lane_size(cur_size); // Register this possible size
    }
}

/// (kuna) Is `piece` read by nothing but calls whose arguments are not decided yet? Such a read
/// says nothing about the lanes of a register: any call may read `xmm0` before it is settled.
fn is_only_a_trial(data: &Funcdata, piece: VarnodeId) -> bool {
    data.descend_snapshot(piece).iter().all(|&op| crate::kuna_bejoin::undecided_input(data, op))
}

/// Search for a likely lane size and try to divide a single Varnode into those
/// lanes (C++ `ActionLaneDivide::processVarnode`, coreaction.cc:573).
///
/// `mode` selects the lane-size search strategy (0: putative sizes from local
/// ops; 1: same, allowing SUBPIECE downcasts; 2: default pointer-derived size).
/// Returns `true` if the Varnode (and its data-flow) was successfully split. A
/// split that fails part way has already rewritten the function, so the error
/// fails the function, as the C++ exception does. (kuna) A trace whose
/// transform `apply` would refuse before rewriting anything counts as a failed
/// trace. A failure is recorded in `failed`, and a split is reported to it
/// before it is applied ([`super::kuna_lanetrace::FailedTraces`]).
fn lane_divide_process_varnode(
    data: &mut Funcdata,
    vn: VarnodeId,
    laned_register: &LanedRegister,
    mode: int4,
    failed: &mut super::kuna_lanetrace::FailedTraces,
) -> KunaResult<bool> {
    let mut check_lanes = LanedRegister::new(); // Lanes we are going to try, no lanes initially
    let allow_downcast = mode > 0;
    if mode < 2 {
        lane_divide_collect_lane_sizes(data, vn, laned_register, &mut check_lanes);
    } else {
        let mut default_size = data
            .get_arch()
            .types()
            .expect("ActionLaneDivide: type factory available for default lane size")
            .get_size_of_pointer();
        if default_size != 4 {
            default_size = 8;
        }
        check_lanes.add_lane_size(default_size);
    }
    let whole_size = laned_register.get_whole_size();
    let sizes: Vec<int4> = check_lanes.iter_sizes().collect();
    let start = failed.start();
    for cur_size in sizes {
        let description = LaneDescription::uniform(whole_size, cur_size);
        let mut lane_divide = LaneDivide::new(data, vn, description, allow_downcast);
        let traced = lane_divide.do_trace(data);
        failed.reach(lane_divide.traced());
        if traced && lane_divide.check_free_fanout(data).is_ok() {
            failed.split(vn, start, |root, reached| {
                let mut read = crate::kuna_fasthash::FxHashSet::default();
                super::kuna_lanetrace::footprint(data, root, reached.iter().copied(), &mut read);
                read
            });
            lane_divide.apply(data).map_err(|e| {
                KunaError::lowlevel(format!("laned register split failed part way: {e}"))
            })?;
            return Ok(true); // Indicate a change was made
        }
    }
    failed.fail(vn, start);
    Ok(false)
}

// =============================================================================
// ActionSegmentize (coreaction.hh:128, coreaction.cc:639)
// =============================================================================

/// Convert user-defined segment p-code ops into the internal `CPUI_SEGMENTOP`
/// (C++ `ActionSegmentize`, `coreaction.hh:128`).  `flags = 0`; `localcount`
/// limits it to one application per function.
pub struct ActionSegmentize {
    base: ActionBase,
    /// C++ `int4 localcount` — times this Action has run on the function (reset to
    /// 0 each function; the body runs only when it is still 0).
    localcount: i32,
}

impl ActionSegmentize {
    /// Construct in group `g` (C++ `ActionSegmentize::ActionSegmentize`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionSegmentize {
            base: ActionBase::new(0, "segmentize", g),
            localcount: 0,
        })
    }
}

impl Action for ActionSegmentize {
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
        Some(Box::new(ActionSegmentize { base: self.base.clone(), localcount: 0 }))
    }
    /// C++ `ActionSegmentize::reset`: `{ localcount = 0; }`.
    fn reset(&mut self, _data: &mut Funcdata) {
        self.localcount = 0;
    }
    /// C++ `ActionSegmentize::apply` (coreaction.cc:625): rewrite each live
    /// CALLOTHER of a segment op into `SEGMENTOP(spc, base, inner)`.  The table is
    /// the per-function snapshot, empty when the spec declares no segment op.
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        let glb = Rc::clone(data.get_arch());
        let numops = glb.num_segment_ops();
        if numops == 0 {
            return 0;
        }
        if self.localcount > 0 {
            return 0; // Only perform once
        }
        self.localcount = 1; // Mark as having performed once
        for i in 0..numops {
            let Some(segdef) = glb.get_segment_op(i) else { continue };
            let uindex = segdef.useropindex as uintb;
            let roots: Vec<OpId> = data.obank().iter_code(OpCode::CPUI_CALLOTHER).collect();
            for segroot in roots {
                let Some(op) = data.obank().get(segroot) else { continue };
                if op.is_dead() {
                    continue;
                }
                let Some(in0) = op.get_in(0) else { continue };
                if data.vbank().get(in0).map(|v| v.get_offset()) != Some(uindex) {
                    continue;
                }
                // SegmentOp::unify (userop.cc:189)
                if op.num_input() != 3 {
                    data.warning_header(&format!(
                        "Segment op in wrong form at {:#x}",
                        op.get_addr().get_offset()
                    ));
                    continue;
                }
                let (Some(in1), Some(in2)) = (op.get_in(1), op.get_in(2)) else { continue };
                let mut innervn = in1;
                let basevn = if segdef.baseinsize != 0 {
                    innervn = in2;
                    Some(constant_resized(data, in1, segdef.baseinsize))
                } else {
                    None
                };
                let innervn = constant_resized(data, innervn, segdef.innerinsize);
                let basevn = match basevn {
                    Some(b) if segdef.get_num_variable_terms() != 1 => b,
                    _ => data.new_constant(4, 0),
                };
                // Redefine the op as a segmentop
                data.op_set_opcode_code(segroot, OpCode::CPUI_SEGMENTOP);
                let spcvn = data.new_varnode_space(&segdef.spc);
                if data.op_set_input(segroot, spcvn, 0).is_err()
                    || data.op_set_input(segroot, basevn, 1).is_err()
                    || data.op_set_input(segroot, innervn, 2).is_err()
                {
                    continue;
                }
                let n = data.obank().get(segroot).map(|o| o.num_input()).unwrap_or(0);
                for j in (3..n).rev() {
                    data.op_remove_input(segroot, j); // Remove anything else
                }
                self.base_mut().count += 1;
            }
        }
        0
    }
}

/// `vn`, or a fresh constant of `size` bytes with its value when `vn` is a
/// constant (the `SegmentOp::unify` re-sizing of constant terms).
fn constant_resized(data: &mut Funcdata, vn: VarnodeId, size: i32) -> VarnodeId {
    match data.vbank().get(vn) {
        Some(v) if v.is_constant() => {
            let off = v.get_offset();
            data.new_constant(size, off)
        }
        _ => vn,
    }
}

// =============================================================================
// ActionForceGoto (coreaction.hh:141, coreaction.cc:686)
// =============================================================================

/// Apply any overridden forced gotos (C++ `ActionForceGoto`,
/// `coreaction.hh:141`).  `flags = 0`.
pub struct ActionForceGoto {
    base: ActionBase,
}

impl ActionForceGoto {
    /// Construct in group `g` (C++ `ActionForceGoto::ActionForceGoto`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionForceGoto { base: ActionBase::new(0, "forcegoto", g) })
    }
}

impl Action for ActionForceGoto {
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
        Some(Box::new(ActionForceGoto { base: self.base.clone() }))
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:686 — ActionForceGoto::apply
        //   data.getOverride().applyForceGoto(data);
        //   return 0;
        //
        // STUB(W8-funcdata): the `Override` store (`Funcdata::getOverride`) and
        // `Override::applyForceGoto` (which rewrites flow per user goto overrides)
        // are not in the merged tree.  Body transcribed; no change applied
        // (count stays 0 — the C++ `return 0` never bumps count either).
        0
    }
}

// =============================================================================
// ActionMultiCse (coreaction.hh:163, coreaction.cc:894)
// =============================================================================

/// Perform Common Sub-expression Elimination on `CPUI_MULTIEQUAL` ops (C++
/// `ActionMultiCse`, `coreaction.hh:163`).  `flags = 0`.
pub struct ActionMultiCse {
    base: ActionBase,
}

impl ActionMultiCse {
    /// Construct in group `g` (C++ `ActionMultiCse::ActionMultiCse`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionMultiCse { base: ActionBase::new(0, "multicse", g) })
    }
}

impl Action for ActionMultiCse {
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
        Some(Box::new(ActionMultiCse { base: self.base.clone() }))
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:894 — ActionMultiCse::apply
        //   bblocks = data.getBasicBlocks(); sz = bblocks.getSize();
        //   for (i = 0; i < sz; ++i):
        //       bl = bblocks.getBlock(i);
        //       while (processBlock(data, bl)) {}   // repeat until no change
        //   return 0;
        //
        // `processBlock` (coreaction.cc:846-892) scans a block for equivalent
        // MULTIEQUAL ops (via `findMatch`/`preferredOutput`) and folds the
        // redundant one, bumping `count` through the Funcdata edit surface.
        //
        // STUB(W8-funcdata): the block graph (`getBasicBlocks`) and the
        // MULTIEQUAL fold (`opSetOutput`/`totalReplace`/`opDestroy`) are not in the
        // merged tree.  Body transcribed; no change applied (count stays 0).
        0
    }
}

// =============================================================================
// ActionShadowVar (coreaction.hh:177, coreaction.cc:907)
// =============================================================================

/// Check for one `CPUI_MULTIEQUAL` input set defining more than one Varnode (C++
/// `ActionShadowVar`, `coreaction.hh:177`).  `flags = 0`.
pub struct ActionShadowVar {
    base: ActionBase,
}

impl ActionShadowVar {
    /// Construct in group `g` (C++ `ActionShadowVar::ActionShadowVar`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionShadowVar { base: ActionBase::new(0, "shadowvar", g) })
    }
}

impl Action for ActionShadowVar {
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
        Some(Box::new(ActionShadowVar { base: self.base.clone() }))
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:907 — ActionShadowVar::apply
        //   for (i = 0; i < bblocks.getSize(); ++i):                    // gather shadows
        //       vnlist.clear(); bl = bblocks.getBlock(i);
        //       startoffset = bl->getStart().getOffset();
        //       for (op in bl->beginOp()..endOp()):
        //           if (op->getAddr().getOffset() != startoffset) break;  // first-address ops only
        //           if (op->code() != CPUI_MULTIEQUAL) continue;
        //           vn = op->getIn(0);
        //           if (vn->isMark()) oplist.push_back(op);
        //           else { vn->setMark(); vnlist.push_back(vn); }
        //       for (v in vnlist): v->clearMark();
        //   for (op in oplist):                                        // resolve shadows
        //       for (op2 = op->previousOp(); op2; op2 = op2->previousOp()):
        //           if (op2->code() != CPUI_MULTIEQUAL) continue;
        //           if (all op->getIn(i) == op2->getIn(i)):            // every branch matches
        //               plist = [op2->getOut()];
        //               data.opSetOpcode(op, CPUI_COPY);               // collapse shadow to COPY
        //               data.opSetAllInput(op, plist);
        //               count += 1;
        //               break;
        //   return 0;
        //
        // STUB(W8-funcdata): the block graph, the MULTIEQUAL input-set comparison,
        // the Varnode mark bit, and the shadow->COPY collapse
        // (`opSetOpcode`/`opSetAllInput`) are not in the merged tree.  Body
        // transcribed; no change applied (count stays 0).
        0
    }
}

// =============================================================================
// ActionConstantPtr (coreaction.hh:188, coreaction.cc:1183)
// =============================================================================

/// Check for constants, with pointer type, that correspond to global symbols
/// (C++ `ActionConstantPtr`, `coreaction.hh:188`).  `flags = 0`; `localcount`
/// caps it at 4 passes per function.
pub struct ActionConstantPtr {
    base: ActionBase,
    /// C++ `int4 localcount` — passes made for this function (reset to 0; capped
    /// at 4 by the body's early-out).
    localcount: i32,
}

impl ActionConstantPtr {
    /// Construct in group `g` (C++ `ActionConstantPtr::ActionConstantPtr`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionConstantPtr {
            base: ActionBase::new(0, "constantptr", g),
            localcount: 0,
        })
    }
}

impl Action for ActionConstantPtr {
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
        Some(Box::new(ActionConstantPtr { base: self.base.clone(), localcount: 0 }))
    }
    /// C++ `ActionConstantPtr::reset`: `{ localcount = 0; }`.
    fn reset(&mut self, data: &mut Funcdata) {
        self.localcount = 0;
        data.kuna_global_array_anchor_passes = data.get_arch().global_array_anchor.then_some(0);
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1183 — ActionConstantPtr::apply
        if !data.has_type_recovery_started() {
            return 0;
        }
        if self.localcount >= 4 {
            // At most 4 passes (once type recovery starts)
            return 0;
        }
        self.localcount += 1;
        if data.get_arch().global_array_anchor {
            data.kuna_global_array_anchor_passes = Some(self.localcount as u8);
        }

        // C++ iterates `beginLoc(cspc)..endLoc(cspc)` (the constant space) with a
        // `if (!vn->isConstant()) break;` guard for inserts past enditer.  Snapshot
        // the constants present at the start of this pass: spacebaseConstant inserts
        // NEW constants (past enditer in C++, never re-entered), so the snapshot is
        // the faithful membership set.
        let cspc = match data.get_arch().manage().get_constant_space() {
            Some(s) => Rc::clone(s),
            None => return 0,
        };
        let cspc_index = cspc.get_index();
        let constants: Vec<VarnodeId> = data
            .vbank()
            .iter_loc()
            .filter(|&id| {
                data.vbank()
                    .get(id)
                    .map(|v| {
                        v.is_constant()
                            && v.get_addr().get_space().map(|s| s.get_index()) == Some(cspc_index)
                    })
                    .unwrap_or(false)
            })
            .collect();

        // (kuna) Which constant VALUES this function reads as numbers.  The
        // function-entry escape below suspends the `bit_transitions` guard for a
        // constant that lands on a function entry, and a round buffer size lands on
        // one whenever `.init` sits at a low offset; a value the function also
        // orders or divides is a number wherever else it appears.  Built once per
        // pass from the same snapshot the loop walks.
        let mut numeric: HashSet<uintb> = HashSet::new();
        for &c in &constants {
            let Some(off) = data.vbank().get(c).map(|v| v.get_offset()) else { continue };
            let Some(code) = data.lone_descend(c).and_then(|d| data.obank().get(d)).map(|o| o.code())
            else {
                continue;
            };
            if !crate::kuna_inferfuncentry::reads_as_integer(code) {
                continue;
            }
            numeric.insert(off);
            if crate::kuna_inferfuncentry::orders_its_constant(code) {
                numeric.insert(off.wrapping_sub(1));
            }
        }

        for vn in constants {
            // Re-read each Varnode (earlier iterations may have rewritten the IR).
            let (offset, is_ptr_check, has_no_descend, is_spacebase, size) = {
                let v = match data.vbank().get(vn) {
                    Some(v) => v,
                    None => continue,
                };
                if !v.is_constant() {
                    break; // New varnodes may get inserted (C++ enditer break)
                }
                (
                    v.get_offset(),
                    v.is_ptr_check(),
                    v.has_no_descend(),
                    v.is_spacebase(),
                    v.get_size(),
                )
            };
            if offset == 0 {
                continue; // Never make constant 0 into spacebase
            }
            if is_ptr_check || data.vbank().get(vn).unwrap().is_synthetic_literal() {
                continue; // Have we checked this variable before
            }
            if has_no_descend {
                continue;
            }
            if is_spacebase {
                continue; // Don't use constant 0 which is already spacebase
            }

            let op = match data.lone_descend(vn) {
                Some(o) => o,
                None => continue,
            };
            let rspc = match select_infer_space(data, vn, op) {
                Some(s) => s,
                None => continue,
            };
            let slot = data.obank().get(op).expect("constantptr: stale op").get_slot(vn);
            let opc = data.obank().get(op).expect("constantptr: stale op").code();
            if opc == OpCode::CPUI_INT_ADD {
                // Make sure the other side is not a spacebase already.
                let other = data
                    .obank()
                    .get(op)
                    .expect("constantptr: stale op")
                    .get_in(1 - slot)
                    .expect("constantptr: INT_ADD missing other input");
                if data.vbank().get(other).map(|v| v.is_spacebase()).unwrap_or(false) {
                    continue;
                }
            } else if opc == OpCode::CPUI_PTRSUB || opc == OpCode::CPUI_PTRADD {
                continue;
            }

            let mut full_encoding: uintb = 0;
            let resolved = is_pointer(data, &rspc, vn, op, slot, &numeric, &mut full_encoding);
            // Set check flag AFTER searching for the symbol.
            data.vbank_mut().get_mut(vn).expect("constantptr: stale vn").set_ptr_check();
            if let Some((entry, rampoint)) = resolved {
                // (kuna) A Swift string object lands 32 bytes before its literal.
                if crate::kuna_swiftstrobj::is_string_object(data, vn, &rampoint) {
                    continue;
                }
                // (kuna `kernlog`) The end of a table is no reference to the message behind it.
                if crate::kuna_kernlog::is_table_end(data, op, &rampoint) {
                    continue;
                }
                // (kuna) Mid-string char pointer. `is_pointer` admits a constant
                // that lands in the MIDDLE of a read-only character array (it
                // clears `needexacthit` for exactly that case), which is how a
                // compiler shares one literal's tail: `"coreutils"` at 0x68d8 is
                // the tail of `"GNU coreutils"` at 0x68d4, and `"%s"` at 0x6f0c the
                // tail of `"%s: %s"`. The spacebase reference built below cannot
                // survive for such a constant — it is `PTRSUB(spacebase, symaddr)`
                // plus an INT_ADD of the residual, and constant folding collapses
                // the pair straight back to the original bare constant, dropping
                // the type with it. The constant then reaches the printer as
                // `undefined8` and renders `bindtextdomain(0x68d8, ...)`.
                //
                // Upstream reaches the same end state by a different road: it keeps
                // the reference and lets `RulePtrsubCharConstant` rewrite it into a
                // constant carrying a char-pointer type, which the printer turns
                // into the literal. That rule is an un-ported stub here, so type the
                // constant directly — the same answer, one step earlier, and only
                // for the interior case. An exact hit still takes the reference path
                // below, unchanged.
                //
                // The type is the evidence: `push_ptr_char_constant_ir` re-proves
                // the address is read-only and reads to the NUL itself, and falls
                // back to the integer print if either fails. So the worst case is
                // today's output.
                if rampoint != entry.entry_addr {
                    if let Some(elem) = entry
                        .symbol_type
                        .as_ref()
                        .filter(|t| t.get_metatype() == type_metatype::TYPE_ARRAY)
                        .and_then(|t| t.get_array_base())
                        .filter(|e| e.is_char_print())
                    {
                        use crate::dtype::TypeFactory as _;
                        let charptr = data
                            .get_arch()
                            .types_rc()
                            .and_then(|t| t.get_type_pointer(size, elem, rspc.get_word_size()).ok());
                        if let Some(charptr) = charptr {
                            if let Some(v) = data.vbank_mut().get_mut(vn) {
                                v.update_type_locked(charptr, true, true);
                            }
                            self.base.count += 1;
                            continue;
                        }
                    }
                }
                // C++ `spacebaseConstant` never returns an error; the Rust signature
                // is fallible only for the can't-happen missing-factory/entry-type
                // paths (gated by is_pointer having returned a typed entry).  Skip
                // defensively on the impossible error rather than abort the function.
                if data
                    .spacebase_constant(op, slot, &entry, &rampoint, full_encoding, size)
                    .is_err()
                {
                    continue;
                }
                if opc == OpCode::CPUI_INT_ADD && slot == 1 {
                    data.op_swap_input(op, 0, 1);
                }
                self.base.count += 1;
            }
        }
        0
    }
}

/// C++ `ActionConstantPtr::searchForSpaceAttribute` (coreaction.cc:972): from a
/// constant, walk forward through INT_ADD/COPY/INDIRECT/MULTIEQUAL (up to 3 hops)
/// looking for a memory address or an explicit pointer space. On separate
/// code and data spaces an indirect transfer's target is a code address,
/// not a data pointer with the same numeric value.
fn search_for_space_attribute(data: &Funcdata, mut vn: VarnodeId, mut op: OpId) -> Option<Rc<AddrSpace>> {
    for _ in 0..3 {
        // If the Varnode is explicitly a pointer carrying a space attribute, use it.
        let dt = data.vbank().get(vn)?.get_type();
        if dt.get_metatype() == type_metatype::TYPE_PTR {
            if let Some(spc) = dt.get_pointer_space() {
                if spc.get_addr_size() as int4 == data.vbank().get(vn)?.get_size() {
                    return Some(spc);
                }
            }
        }
        let opc = data.obank().get(op)?.code();
        match opc {
            OpCode::CPUI_INT_ADD
            | OpCode::CPUI_COPY
            | OpCode::CPUI_INDIRECT
            | OpCode::CPUI_MULTIEQUAL => {
                vn = data.obank().get(op)?.get_out()?;
                // C++ `op = vn->loneDescend(); if (op == 0) break;` — a null
                // lone-descend ends the forward walk and FALLS THROUGH to the tail
                // descend scan below (so a multi-descendant Varnode is still scanned
                // for a direct LOAD/STORE reader).
                match data.lone_descend(vn) {
                    Some(next) => op = next,
                    None => break,
                }
            }
            OpCode::CPUI_LOAD | OpCode::CPUI_STORE => {
                let access = data.obank().get(op)?;
                if access.get_in(1) != Some(vn) {
                    return None;
                }
                return Some(space_from_const(data, access.get_in(0)?));
            }
            OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND if data.obank().get(op)?.get_in(0) == Some(vn) => {
                return data.get_arch().manage().get_default_code_space().cloned();
            }
            _ => return None,
        }
    }
    let mut code_target = false;
    for op in data.vbank().get(vn)?.descend_iter() {
        let access = data.obank().get(op)?;
        if matches!(access.code(), OpCode::CPUI_LOAD | OpCode::CPUI_STORE)
            && access.get_in(1) == Some(vn)
        {
            return Some(space_from_const(data, access.get_in(0)?));
        }
        if matches!(access.code(), OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND)
            && access.get_in(0) == Some(vn)
        {
            code_target = true;
        }
    }
    if code_target {
        return data.get_arch().manage().get_default_code_space().cloned();
    }
    None
}

/// Resolve `vn->getSpaceFromConst()`: the constant Varnode encodes a space-id in
/// its offset (C++ `Varnode::getSpaceFromConst`, the LOAD/STORE space argument).
fn space_from_const(data: &Funcdata, vn: VarnodeId) -> Rc<AddrSpace> {
    let idx = data.vbank().get(vn).expect("space_from_const: stale vn").get_offset() as int4;
    Rc::clone(
        data.get_arch()
            .manage()
            .get_space(idx)
            .expect("space_from_const: getSpaceFromConst out of range"),
    )
}

/// A CALL's implicit push to a separate hardware stack saves its continuation,
/// not a pointer to a peripheral at the same offset. The link can be encoded
/// in bytes even on a word-addressed target, so do not infer a pointer from it.
fn saves_hardware_link(data: &Funcdata, vn: VarnodeId, op: OpId) -> bool {
    let manage = data.get_arch().manage();
    let Some(stack) = manage.get_stack_space() else { return false };
    let Some(memory) = stack.get_contain() else { return false };
    if [manage.get_default_data_space(), manage.get_default_code_space()]
        .into_iter().flatten().any(|space| Rc::ptr_eq(space, memory))
    {
        return false;
    }
    let ops = data.obank();
    let Some(write) = ops.get(op) else { return false };
    let pushes = match write.code() {
        OpCode::CPUI_COPY => write.get_out().and_then(|id| data.vbank().get(id))
            .is_some_and(|out| out.get_space().get_index() == stack.get_index()),
        OpCode::CPUI_STORE => write.get_in(2) == Some(vn)
            && write.get_in(0).and_then(|id| data.vbank().get(id))
                .is_some_and(|space| space.get_offset() == memory.get_index() as u64),
        _ => false,
    };
    pushes && ops.iter_at(write.get_addr()).any(|(_, id)| {
        ops.get(id).is_some_and(|call| matches!(call.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
    })
}

/// C++ `ActionConstantPtr::selectInferSpace` (coreaction.cc:1020): pick the
/// AddrSpace in which the given constant is inferred to be a pointer.  If the
/// Varnode is already a TYPE_PTR with a space attribute matching its size, use
/// that.  Otherwise scan `glb->inferPtrSpaces`, filtering by the space's
/// minimum-pointer-size / address-size; on a second match, break the tie with
/// `searchForSpaceAttribute`.
fn select_infer_space(data: &Funcdata, vn: VarnodeId, op: OpId) -> Option<Rc<AddrSpace>> {
    let vn_size = data.vbank().get(vn)?.get_size();
    let dt = Rc::clone(data.vbank().get(vn)?.get_type());
    if dt.get_metatype() == type_metatype::TYPE_PTR {
        if let Some(spc) = dt.get_pointer_space() {
            if spc.get_addr_size() as int4 == vn_size {
                return Some(spc);
            }
        }
    }
    let mut res_space: Option<Rc<AddrSpace>> = None;
    for spc in data.get_arch().infer_ptr_spaces().iter() {
        let min_size = spc.get_minimum_ptr_size();
        if min_size == 0 {
            if vn_size != spc.get_addr_size() as int4 {
                continue;
            }
        } else if vn_size < min_size {
            continue;
        }
        if res_space.is_some() {
            // Second match: disambiguate with the syntax tree.
            if saves_hardware_link(data, vn, op) {
                return None;
            }
            if let Some(search_spc) = search_for_space_attribute(data, vn, op) {
                res_space = Some(search_spc);
            }
            break;
        }
        res_space = Some(Rc::clone(spc));
    }
    res_space
}

/// Whether a constant flowing into a slot declared with type `dt` may be inferred
/// as a pointer: `Some(true)` for a pointer or unknown (regardless of
/// `infer_pointers`), `Some(false)` for a scalar that cannot hold a data pointer
/// (a float, bool, enum, or an integer narrower than a pointer), `None` (defer to
/// `infer_pointers`) otherwise.  Upstream refuses every non-pointer type; kuna
/// keeps the pointer-wide integer (`(long)&table`) and the aggregate passed by
/// value (`(S)msg`).
fn declared_slot_infers(data: &Funcdata, dt: &Datatype) -> Option<bool> {
    if dt.is_enum_type() {
        return Some(false);
    }
    match dt.get_metatype() {
        type_metatype::TYPE_PTR | type_metatype::TYPE_UNKNOWN => Some(true),
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT => {
            let ptr_size = data.get_arch().types().map(|t| t.get_size_of_pointer())?;
            (dt.get_size() < ptr_size).then_some(false)
        }
        type_metatype::TYPE_FLOAT | type_metatype::TYPE_BOOL => Some(false),
        _ => None,
    }
}

/// C++ `ActionConstantPtr::checkCopy` (coreaction.cc:1042): a COPY whose lone
/// reader is the RETURN of a function with a locked output is judged by that
/// output's type ([`declared_slot_infers`]); every other COPY honors
/// `glb->infer_pointers`.
fn check_copy(data: &Funcdata, op: OpId) -> bool {
    let ret_op = data.obank().get(op).and_then(|o| o.get_out()).and_then(|out| data.lone_descend(out));
    let feeds_return =
        ret_op.and_then(|r| data.obank().get(r)).is_some_and(|r| r.code() == OpCode::CPUI_RETURN);
    let proto = data.get_func_proto();
    if feeds_return && proto.is_output_locked() {
        if let Some(verdict) = proto.get_output().get_type().and_then(|t| declared_slot_infers(data, t)) {
            return verdict;
        }
    }
    data.get_arch().infer_pointers()
}

/// The CALL/CALLIND arm of C++ `ActionConstantPtr::isPointer` (coreaction.cc:1089):
/// a constant passed in a parameter slot the callee's locked input list declares
/// is judged by that parameter's type ([`declared_slot_infers`]); any other call
/// input honors `glb->infer_pointers`.
fn check_call_input(data: &Funcdata, op: OpId, slot: int4) -> bool {
    let fc = data.get_call_specs_index(op).map(|i| data.get_call_specs(i));
    if let Some(fc) = fc.filter(|fc| fc.is_input_locked() && fc.proto().num_params() > slot - 1) {
        if let Some(verdict) =
            fc.proto().get_param(slot - 1).and_then(|p| p.get_type()).and_then(|t| declared_slot_infers(data, t))
        {
            return verdict;
        }
    }
    data.get_arch().infer_pointers()
}

/// Whether a constant in a word-addressed `spc` has neither an address use in
/// `spc` nor an exact function entry (accepted on the function-entry escape's
/// two readings).
fn lacks_word_address_use(
    data: &Funcdata,
    spc: &Rc<AddrSpace>,
    vn: VarnodeId,
    op: OpId,
    opc: OpCode,
    numeric: &HashSet<uintb>,
    op_addr: &Address,
) -> bool {
    let Some(constant) = data.vbank().get(vn) else {
        return false;
    };
    let (offset, size) = (constant.get_offset(), constant.get_size());
    search_for_space_attribute(data, vn, op).is_none_or(|access| access.get_index() != spc.get_index())
        && !(crate::kuna_inferfuncentry::entry_escape_applies(opc, numeric.contains(&offset))
            && kuna_const_is_function_entry(data, spc, offset, size, op_addr))
}

/// Whether `op` COPYs into the unlocked stack-base register. That register's
/// inferred pointer type is not by itself an address use.
fn copies_to_inferred_stack_base(data: &Funcdata, op: OpId) -> bool {
    let Some(copy) = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_COPY) else {
        return false;
    };
    let Some(out) = copy.get_out().and_then(|id| data.vbank().get(id)) else {
        return false;
    };
    let Some(base) = data.get_arch().manage().get_stack_space().and_then(|s| s.get_spacebase(0).ok()) else {
        return false;
    };
    !out.is_type_lock()
        && out.get_size() as u32 == base.size
        && out.get_offset() == base.offset
        && out.get_addr().get_space().zip(base.space.as_ref()).is_some_and(|(a, b)| a.get_index() == b.get_index())
}

/// C++ `ActionConstantPtr::isPointer` (coreaction.cc:1085): determine if the given
/// constant Varnode might be a pointer; if so return the global Symbol it points
/// to and the resolved Address (the C++ `rampoint`).  `full_encoding` receives the
/// full pointer encoding (the constant value for ordinary, non-near pointers).
fn is_pointer(
    data: &Funcdata,
    spc: &Rc<AddrSpace>,
    vn: VarnodeId,
    op: OpId,
    slot: int4,
    numeric: &HashSet<uintb>,
    full_encoding: &mut uintb,
) -> Option<(GlobalContainer, Address)> {
    let glb = Rc::clone(data.get_arch());
    let vn_offset = data.vbank().get(vn)?.get_offset();
    let vn_size = data.vbank().get(vn)?.get_size();
    let op_addr = data.obank().get(op)?.get_addr().clone();
    // Carmel compares LEA to the original fetch pair, not to a function
    // pointer. Relocating a coincident entry would change the loop count.
    if vn_size == 3 && glb.private_registers {
        use crate::p0_knowledge::database::DatabaseArch as _;
        let test = data.obank().get(op)?;
        if matches!(test.code(), OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL) {
            let other = data.vbank().get(test.get_in(1 - slot)?)?;
            if other.get_size() == 3 && glb.as_ref().translate().get_register_name(other.get_space(), other.get_offset(), 3) == "lea" {
                return None;
            }
        }
    }


    let mut needexacthit;
    let rampoint;
    let constant = data.vbank().get(vn)?;
    if constant.get_type_read_facing(op).get_metatype() == type_metatype::TYPE_PTR {
        if spc.get_word_size() != 1
            && !constant.is_type_lock()
            && copies_to_inferred_stack_base(data, op)
            && lacks_word_address_use(data, spc, vn, op, OpCode::CPUI_COPY, numeric, &op_addr)
        {
            return None;
        }
        // A pointer type that was only inferred makes no address of a bound.
        let opc = data.obank().get(op)?.code();
        if glb.tasking_c
            && !constant.is_type_lock()
            && matches!(opc, OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL | OpCode::CPUI_COPY)
            && !crate::unionresolve::looks_like_pointer(vn_offset, vn_size, spc.get_pointer_lower_bound(), spc.get_pointer_upper_bound())
            && lacks_word_address_use(data, spc, vn, op, opc, numeric, &op_addr)
        {
            return None;
        }
        rampoint = glb.resolve_constant(spc, vn_offset, vn_size, &op_addr, full_encoding).ok()?;
        needexacthit = false;
    } else {
        if data.vbank().get(vn)?.is_type_lock() {
            return None; // Locked as NOT a pointer
        }
        needexacthit = true;
        let opc = data.obank().get(op)?.code();
        match opc {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                if slot == 0 {
                    return None;
                }
            }
            OpCode::CPUI_COPY => {}
            // Pointers get concatenated in structures; comparisons against a
            // constant could be a pointer.
            OpCode::CPUI_PIECE
            | OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL => {
                if !glb.infer_pointers() {
                    return None;
                }
            }
            OpCode::CPUI_INT_ADD => {
                let outvn = data.obank().get(op)?.get_out()?;
                if data.vbank().get(outvn)?.get_type_def_facing().get_metatype()
                    == type_metatype::TYPE_PTR
                {
                    // Is there another pointer base in this expression?
                    let other = data.obank().get(op)?.get_in(1 - slot)?;
                    if data.vbank().get(other)?.get_type_read_facing(op).get_metatype()
                        == type_metatype::TYPE_PTR
                    {
                        return None; // If so, we are not a pointer
                    }
                    // FIXME (upstream): need to fully explore additive tree.
                    needexacthit = false;
                } else if !glb.infer_pointers() {
                    return None;
                }
            }
            OpCode::CPUI_STORE => {
                if slot != 2 {
                    return None;
                }
            }
            OpCode::CPUI_CALLOTHER => {
                let string = crate::kuna_strloop::input_type(data, op, slot).is_some();
                if !string && (!glb.rep_string || crate::kuna_repstring::input_type(data, op, slot).is_none()) {
                    return None;
                }
            }
            _ => return None,
        }
        // Make sure the constant is in the expected range for a pointer.
        // (kuna `blobs`) The first byte of an embedded file is an address even
        // in the low page a shared object's read-only data starts in, and
        // even when its value has the bit pattern of a mask.
        let blob_start = glb.blob_entries.contains(&vn_offset)
            && crate::kuna_inferfuncentry::entry_escape_applies(opc, numeric.contains(&vn_offset));
        if spc.get_pointer_lower_bound() > vn_offset && !blob_start {
            return None;
        }
        if spc.get_pointer_upper_bound() < vn_offset {
            return None;
        }
        // Check if the constant looks like a single bit or mask.  The kuna GH-6930
        // divergence keeps single-bit values that are EXACT function entries; reuse
        // kuna_is_function_entry (no re-special-casing).
        if bit_transitions(vn_offset, vn_size) < 3
            && !blob_start
            && !(crate::kuna_inferfuncentry::entry_escape_applies(
                opc,
                numeric.contains(&vn_offset),
            ) && kuna_const_is_function_entry(data, spc, vn_offset, vn_size, &op_addr))
        {
            return None;
        }
        // The declared-slot checks run after the cheap range filters: the
        // call-input one scans the call specs.
        let declared_ok = match opc {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => check_call_input(data, op, slot),
            OpCode::CPUI_COPY => check_copy(data, op),
            _ => true,
        };
        if !declared_ok {
            return None;
        }
        if spc.get_word_size() != 1 && lacks_word_address_use(data, spc, vn, op, opc, numeric, &op_addr) {
            return None;
        }
        rampoint = glb.resolve_constant(spc, vn_offset, vn_size, &op_addr, full_encoding).ok()?;
    }

    if rampoint.is_invalid() {
        return None;
    }
    // Since we are looking for a global address, assume it is address-tied and use
    // an empty usepoint.  C++ `data.getScopeLocal()->getParent()->queryContainer(
    // rampoint, 1, Address())` — routed through `glb`'s frozen global-scope snapshot.
    let invalid = Address::new_invalid();
    let entry = glb.query_container_global(&rampoint, 1, &invalid)?;
    if let Some(ptr_type) = entry.symbol_type.as_ref() {
        if ptr_type.get_metatype() == type_metatype::TYPE_ARRAY {
            if let Some(base) = ptr_type.get_array_base() {
                // In the special case of strings (character arrays) we allow the
                // constant pointer to refer to the middle of the string.
                if base.is_char_print() {
                    needexacthit = false;
                }
            }
        }
    }
    if needexacthit && entry.entry_addr != rampoint {
        return None;
    }
    Some((entry, rampoint))
}

/// The `ActionConstantPtr::isPointer` `bit_transitions < 3` kuna GH-6930 escape
/// (coreaction.cc:1159): a single-bit constant that resolves to an exact function
/// entry stays a pointer.  Wraps [`kuna_is_function_entry`](crate::
/// kuna_inferfuncentry::kuna_is_function_entry) — the function-entry query is the
/// global-scope `queryFunction(rampoint)`, reached through `glb`'s snapshot: a
/// covering global Symbol whose type is `TYPE_CODE` and whose entry address equals
/// `rampoint`.  For ordinary data constants (no function there) this is `false`, so
/// a single-bit data constant is never made a pointer (the switch-cluster guard).
fn kuna_const_is_function_entry(
    data: &Funcdata,
    spc: &Rc<AddrSpace>,
    vn_offset: uintb,
    vn_size: int4,
    op_addr: &Address,
) -> bool {
    let glb = data.get_arch();
    let mut full_encoding: uintb = 0;
    let rampoint = match glb.resolve_constant(spc, vn_offset, vn_size, op_addr, &mut full_encoding) {
        Ok(r) => r,
        Err(_) => return false,
    };
    // queryFunction(rampoint): a covering global function Symbol whose entry
    // address equals rampoint.  The frozen snapshot carries the Symbol type; a
    // function Symbol is TYPE_CODE.
    let invalid = Address::new_invalid();
    let function_entry = glb.query_container_global(&rampoint, 1, &invalid).and_then(|e| {
        let is_code = e
            .symbol_type
            .as_ref()
            .map(|t| t.get_metatype() == type_metatype::TYPE_CODE)
            .unwrap_or(false);
        if is_code && e.entry_addr == rampoint {
            Some(e.entry_addr)
        } else {
            None
        }
    });
    crate::kuna_inferfuncentry::kuna_is_function_entry(Some(&rampoint), function_entry.as_ref())
}

// =============================================================================
// ActionDeindirect (coreaction.hh:206, coreaction.cc:1235)
// =============================================================================

/// Eliminate locally constant indirect calls (C++ `ActionDeindirect`,
/// `coreaction.hh:206`).  `flags = 0`.
pub struct ActionDeindirect {
    base: ActionBase,
}

impl ActionDeindirect {
    /// Construct in group `g` (C++ `ActionDeindirect::ActionDeindirect`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionDeindirect { base: ActionBase::new(0, "deindirect", g) })
    }
}

impl Action for ActionDeindirect {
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
        Some(Box::new(ActionDeindirect { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1235 — ActionDeindirect::apply.  For each CALLIND whose
        // target Varnode resolves (through COPYs) to a known function — an external
        // reference or a constant code address — convert it to a direct CALL via
        // FuncCallSpecs::deindirect.  Otherwise, once type recovery has started, a
        // target typed as a pointer to a prototyped code type forces that
        // prototype onto a call site whose inputs are not yet locked
        // (FuncCallSpecs::force_set); that arm reports its change, as the C++
        // `count += 1` does, so the enclosing loop re-runs over the new inputs.
        let mut count: int4 = 0;
        let ncalls = data.num_calls();
        for i in 0..ncalls {
            let op = data.get_call_specs(i).get_op();
            if data.obank().get(op).map(|o| o.code()) != Some(OpCode::CPUI_CALLIND) {
                continue;
            }
            // Trace the call target back through COPYs.
            let mut vn = match data.obank().get(op).and_then(|o| o.get_in(0)) {
                Some(v) => v,
                None => continue,
            };
            loop {
                let def = data
                    .vbank()
                    .get(vn)
                    .filter(|v| v.is_written())
                    .and_then(|v| v.get_def());
                match def {
                    Some(d)
                        if data.obank().get(d).map(|o| o.code()) == Some(OpCode::CPUI_COPY) =>
                    {
                        match data.obank().get(d).and_then(|o| o.get_in(0)) {
                            Some(nv) => vn = nv,
                            None => break,
                        }
                    }
                    _ => break,
                }
            }

            if data.vbank().get(vn).is_some_and(|v| v.is_synthetic_literal()) { continue; }
            let v = match data.vbank().get(vn) {
                Some(v) => v,
                None => continue,
            };
            let glb = data.get_arch();

            // queryFunction/queryExternalRefFunction resolve a target address to the
            // global FunctionSymbol, returning its (name, entry, recovered proto).
            let resolved: Option<(String, Address, std::rc::Rc<crate::fspec::FuncProto>)> =
                if v.is_persist() && v.is_external_ref() {
                    // Check for a possible external reference.
                    glb.query_function(v.get_addr()).filter(|(_, _, proto)|
                        !proto.is_no_return() || crate::kuna_x86gotslot::can_bind_import(data, op, v.get_addr()))
                } else if v.is_constant() && !crate::p4_calls::kuna_loopkeep::holds_back(data) {
                    // Assume the function is in the same space as the calling function;
                    // convert the constant to a byte address in that space.
                    let sp = match data.get_address().get_space() {
                        Some(s) => std::rc::Rc::clone(s),
                        None => continue,
                    };
                    let mut offset = AddrSpace::address_to_byte(v.get_offset(), sp.get_word_size());
                    // If we know function pointers should be aligned, remove any
                    // encoding bits before querying for the function.
                    let align = glb.funcptr_align;
                    if align != 0 {
                        offset >>= align;
                        offset <<= align;
                    }
                    let codeaddr = Address::new(sp, offset);
                    glb.query_function(&codeaddr)
                } else {
                    None
                };

            if let Some((name, entry, proto)) = resolved {
                // fc->deindirect(data, newfd): splice the call spec out so it can be
                // mutated alongside `&mut data` (the op rewrite + override + proto
                // merge), then re-insert it at the same index to keep `qlst` ordering.
                let no_return = proto.is_no_return();
                let inline = proto.is_inline();
                // (kuna) A declaration the early slot query locked outranks the
                // symbol's recovered prototype.
                let proto = if data.get_call_specs(i).proto().is_input_locked() && !proto.is_input_locked() {
                    let mut declared = crate::fspec::FuncProto::new();
                    declared.copy(data.get_call_specs(i).proto());
                    std::rc::Rc::new(declared)
                } else if v.is_persist() && v.is_external_ref() && !proto.is_input_locked() {
                    crate::p4_calls::kuna_slotdeindirect::declared(data, i, &entry, &name)
                        .or_else(|| crate::p4_calls::kuna_slotdeindirect::bound_pop(data, &entry, &proto))
                        .unwrap_or(proto)
                } else {
                    proto
                };
                let mut fc = data.replace_call_specs(i);
                let mut restartlog = crate::kuna_restartlog::RestartLog::new();
                let r =
                    fc.deindirect(data, entry, &name, &proto, no_return, inline, &mut restartlog);
                data.restore_call_specs_at(i, fc);
                r.expect("ActionDeindirect: deindirect failed");
                count += 1;
                continue;
            }

            if data.has_type_recovery_started() && !data.get_call_specs(i).is_input_locked() {
                let code = data
                    .obank()
                    .get(op)
                    .and_then(|o| o.get_in(0))
                    .and_then(|target| data.vbank().get(target))
                    .map(|target| target.get_type_read_facing(op))
                    .filter(|ty| ty.get_metatype() == type_metatype::TYPE_PTR)
                    .and_then(|ty| ty.get_ptr_to());
                // (kuna `wintypes`) Not an API's declaration that only memory
                // gave the pointer (`kuna_procaddress::typed_by_memory`).
                let code = code.filter(|c| {
                    let target = data.obank().get(op).and_then(|o| o.get_in(0));
                    !target.is_some_and(|t| crate::kuna_procaddress::typed_by_memory(data, t, c))
                });
                let proto = code
                    .as_ref()
                    .and_then(|ty| ty.get_code_prototype().cloned())
                    .and_then(|proto| crate::kuna_typedcallabi::admit(data, proto));
                if let Some(proto) = proto {
                    let proto = crate::p4_calls::kuna_jnigetenv::specialized(data, op, &proto).unwrap_or(proto);
                    // (kuna `wintypes`) A pointer `GetProcAddress` returned
                    // for an API pops what the API's parameters take.
                    let purged = code.as_ref().and_then(|c| crate::kuna_procaddress::with_purge(data, c, &proto));
                    let proto = purged.clone().unwrap_or(proto);
                    let pending = data.has_restart_pending();
                    let mut fc = data.replace_call_specs(i);
                    let mut recovered = crate::fspec::FuncProto::new();
                    recovered.copy(fc.proto());
                    // The stack was laid out before the purge was known: redo
                    // it where the stack solver read another one off the code.
                    let misread = purged.as_ref().is_some_and(|p| {
                        let read = fc.get_effective_extra_pop();
                        fc.get_extra_pop() == crate::fspec::EXTRAPOP_UNKNOWN
                            && read != crate::fspec::EXTRAPOP_UNKNOWN
                            && read != p.get_extra_pop()
                    });
                    let mut restartlog = crate::kuna_restartlog::RestartLog::new();
                    let result = fc.force_set(data, &proto, &mut restartlog);
                    if misread {
                        data.set_restart_pending(true);
                    }
                    // (kuna `valuewitness`) A value witness slot learned this
                    // late, when the call's inputs no longer fit it, keeps the
                    // inputs already recovered rather than restart the function.
                    // See `kuna_valuewitness::call_prototype`.
                    if !pending
                        && data.has_restart_pending()
                        && code.is_some_and(|c| crate::kuna_valuewitness::is_slot_code(data.get_arch(), &c))
                    {
                        data.set_restart_pending(false);
                        fc.proto_mut().copy(&recovered);
                        fc.proto_mut().set_input_lock(true);
                    }
                    data.restore_call_specs_at(i, fc);
                    result.expect("ActionDeindirect: forceSet failed");
                    self.base.count += 1;
                }
            }
        }
        let _ = count;
        0
    }
}

// =============================================================================
// ActionDirectWrite (coreaction.hh:243, coreaction.cc:1366)
// =============================================================================

/// Mark Varnodes built out of legal parameters with the `directwrite` attribute
/// (C++ `ActionDirectWrite`, `coreaction.hh:243`).  `flags = 0`; carries the
/// `propagateIndirect` config (whether to taint through `CPUI_INDIRECT`).
pub struct ActionDirectWrite {
    base: ActionBase,
    /// C++ `bool propagateIndirect` — propagate the attribute through
    /// `CPUI_INDIRECT` ops (set by the ctor, never reset).
    propagate_indirect: bool,
}

impl ActionDirectWrite {
    /// Construct in group `g` with `propagateIndirect = prop` (C++
    /// `ActionDirectWrite::ActionDirectWrite(g,prop)`).
    pub fn boxed(g: impl Into<String>, prop: bool) -> Box<dyn Action> {
        Box::new(ActionDirectWrite {
            base: ActionBase::new(0, "directwrite", g),
            propagate_indirect: prop,
        })
    }
}

impl Action for ActionDirectWrite {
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
        // C++ clone passes propagateIndirect through.
        Some(Box::new(ActionDirectWrite {
            base: self.base.clone(),
            propagate_indirect: self.propagate_indirect,
        }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1366 — ActionDirectWrite::apply, transcribed faithfully.
        directwrite_apply(data, self.propagate_indirect)
    }
}

/// Mark Varnodes built out of legal parameters with the `directwrite` attribute
/// (C++ `ActionDirectWrite::apply`, `coreaction.cc:1366`).
///
/// The seed loop marks the auto-direct-writes (persist/spacebase inputs, legal
/// parameter inputs, persistent/non-COPY writes, real constants); the taint loop
/// flows the attribute forward through assignment ops.  `ActionDeadCode`'s clear
/// phase reads `isDirectWrite()` to decide whether to keep an `addrforce` mark:
/// `if (isAddrForce() && !isDirectWrite()) clearAddrForce()`.  The persist
/// RETURN-COPY (`guardReturns`) reads the persist global write, so the taint
/// flows directwrite onto it; without this seed/taint the COPY's `addrforce` is
/// cleared and the global store is dead-code-eliminated.
fn directwrite_apply(data: &mut Funcdata, propagate_indirect: bool) -> ApplyResult {
    let mut readers = Vec::new();
    let mut changes = Vec::new();
    // Seeds depend only on storage and definitions. Compute them in arena
    // order and finish resetting flags before following any reader.
    for (id, vn) in data.vbank().iter_unordered() {
        let mut propagate = true;
        let direct = if vn.is_input() {
            vn.is_persist() || vn.is_spacebase()
                || data.get_func_proto().possible_input_param(vn.get_addr(), vn.get_size())
                || crate::p4_calls::kuna_sharedslots::may_hold(data.get_func_proto(), vn.get_addr(), vn.get_size())
        } else if vn.is_written() {
            let op = data.obank().get(vn.get_def().expect("written vn has def")).expect("dw: stale def");
            if op.is_marker() {
                if !propagate_indirect && op.code() == OpCode::CPUI_INDIRECT {
                    // An active COPY or global at a call is marked locally.
                    let src = data.vbank().get(op.get_in(0).expect("INDIRECT in0")).expect("dw");
                    let out = data.vbank().get(op.get_out().expect("INDIRECT out")).expect("dw");
                    propagate = false;
                    src.get_addr() != out.get_addr() || out.is_persist()
                } else {
                    stores_marker(data, op, vn)
                }
            } else if vn.is_persist() {
                true
            } else if op.code() == OpCode::CPUI_COPY {
                vn.is_stack_store() && stack_copy_from_marker(data, op.get_in(0).expect("COPY in0"))
            } else {
                !matches!(op.code(), OpCode::CPUI_PIECE | OpCode::CPUI_SUBPIECE)
            }
        } else {
            vn.is_constant() && !vn.is_indirect_zero()
        };
        if direct != vn.is_direct_write() {
            changes.push((id, direct));
        }
        if direct && propagate {
            readers.extend(vn.descend_iter());
        }
    }
    for (id, direct) in changes {
        let vn = data.vbank_mut().get_mut(id).expect("dw: stale vn");
        if direct {
            vn.set_direct_write();
        } else {
            vn.clear_direct_write();
        }
    }

    // Each newly marked output adds its readers at most once. Keeping the
    // readers on one stack avoids allocating a list for every visited value.
    while let Some(id) = readers.pop() {
        let op = data.obank().get(id).expect("dw: stale descend op");
        let Some(out) = op.get_out() else { continue };
        let propagate = propagate_indirect || op.code() != OpCode::CPUI_INDIRECT || op.is_indirect_store();
        let vn = data.vbank_mut().get_mut(out).expect("dw: stale out");
        if !vn.is_direct_write() {
            vn.set_direct_write();
            if propagate {
                readers.extend(vn.descend_iter());
            }
        }
    }
    0
}

/// Does the marker `op` with the result `out` stand for a store into the frame? Copy propagation puts a
/// stored value into the marker that reads the slot, and the store itself goes. The value then comes
/// from another place than the slot.
fn stores_marker(data: &Funcdata, op: &crate::op::PcodeOp, out: &crate::varnode::Varnode) -> bool {
    let values = if op.code() == OpCode::CPUI_INDIRECT { 1 } else { op.num_input() };
    let moved = |id: &VarnodeId| data.vbank().get(*id).is_some_and(|value| value.get_addr() != out.get_addr());
    out.get_space().get_type() == spacetype::IPTR_SPACEBASE
        && (0..values).filter_map(|i| op.get_in(i)).filter(moved).any(|id| stack_copy_from_marker(data, id))
}

/// A stack-store COPY may read a marker directly or through one more COPY.
fn stack_copy_from_marker(data: &Funcdata, input: VarnodeId) -> bool {
    let definition = |vn| {
        let value = data.vbank().get(vn).expect("dw: stale input");
        value.get_def().filter(|_| value.is_written()).and_then(|id| data.obank().get(id))
    };
    let Some(op) = definition(input) else { return false };
    if op.code() == OpCode::CPUI_COPY {
        definition(op.get_in(0).expect("COPY in0")).is_some_and(|def| def.is_marker())
    } else {
        op.is_marker()
    }
}

// =============================================================================
// ActionLikelyTrash (coreaction.hh:848, coreaction.cc:2198)
// =============================================================================

/// Get rid of registers with trash values (C++ `ActionLikelyTrash`,
/// `coreaction.hh:848`).  `flags = 0`.
pub struct ActionLikelyTrash {
    base: ActionBase,
}

impl ActionLikelyTrash {
    /// Construct in group `g` (C++ `ActionLikelyTrash::ActionLikelyTrash`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionLikelyTrash { base: ActionBase::new(0, "likelytrash", g) })
    }
}

impl Action for ActionLikelyTrash {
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
        Some(Box::new(ActionLikelyTrash { base: self.base.clone() }))
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:2198 — ActionLikelyTrash::apply
        //   for (vdata in proto.trashBegin()..trashEnd()):
        //       vn = data.findCoveredInput(vdata.size, vdata.getAddr());
        //       if (!vn) continue;
        //       if (vn->isTypeLock() || vn->isNameLock()) continue;
        //       indlist.clear();
        //       if (!traceTrash(vn, indlist)) continue;
        //       for (op in indlist):
        //           if (op->code() == CPUI_INDIRECT):
        //               data.opSetInput(op, newConstant(out->getSize(),0), 0);  // truncate -> indirect creation
        //               data.markIndirectCreation(op, false);
        //           else if (op->code() == CPUI_INT_AND):
        //               data.opSetInput(op, newConstant(in1->getSize(),0), 1);
        //           count += 1;
        //   return 0;
        //
        // STUB(W8-funcdata): the proto trash list (`proto.trashBegin`),
        // `findCoveredInput`, `traceTrash` (coreaction.cc:2147-2196, the
        // COPY/AND/INDIRECT trash-flow walk), and `markIndirectCreation` are not in
        // the merged tree.  Body transcribed; no change applied (count stays 0).
        0
    }
}

// =============================================================================
// ActionRestructureVarnode (coreaction.hh:863, coreaction.cc:2332)
// =============================================================================

/// Create symbols that map out the local stack-frame for the function (C++
/// `ActionRestructureVarnode`, `coreaction.hh:863`).  `flags = 0`; `numpass`
/// counts passes (alias info is unreliable on pass 0).
pub struct ActionRestructureVarnode {
    base: ActionBase,
    /// C++ `int4 numpass` — passes performed for this function (reset to 0).
    numpass: i32,
}

impl ActionRestructureVarnode {
    /// Construct in group `g` (C++
    /// `ActionRestructureVarnode::ActionRestructureVarnode`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionRestructureVarnode {
            base: ActionBase::new(0, "restructure_varnode", g),
            numpass: 0,
        })
    }
}

impl Action for ActionRestructureVarnode {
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
        Some(Box::new(ActionRestructureVarnode { base: self.base.clone(), numpass: 0 }))
    }
    /// C++ `ActionRestructureVarnode::reset`: `{ numpass = 0; }`.
    fn reset(&mut self, _data: &mut Funcdata) {
        self.numpass = 0;
    }
    fn apply(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:2332 — ActionRestructureVarnode::apply
        let mut count = 0;
        // aliases are unreliable on the first pass.
        let aliasyes = self.numpass != 0;
        // l1->restructureVarnode(aliasyes): re-derive the stack-frame layout from
        // the live (stack, off) Varnodes that RuleLoad/StoreVarnode produced.
        count += data.restructure_varnode(aliasyes);
        // A layout that spoiled stack protection or allocation recovery must
        // restart without it before later actions can settle this analysis.
        if (data.stack_store_guard_spoiled()
            || (!data.stack_alloc_on() && data.stack_alloc_spoiled().is_some()))
            && !data.is_jumptable_recovery_on()
        {
            ctx.abandon = true;
        }
        // syncVarnodesWithSymbols(l1, /*updateDatatypes*/false, aliasyes): paint
        // mapped/addrtied flags onto the promoted Varnodes from the symbol map.
        if data.sync_varnodes_with_symbols(false, aliasyes) {
            count += 1;
        }
        // Only the inner jump-table-recovery clone has `jumptablerecovery_on`
        // set (Funcdata::stageJumpTable).  There, walk each BRANCHIND switch's
        // data-flow path and mark the earliest INDIRECT on a constant-origin
        // path `noIndirectCollapse`, so the indirect switch value survives the
        // RuleIndirectCollapse passes that the unmapped-unaliased `nolocalalias`
        // flip now lets fire.
        if data.is_jumptable_recovery_on() {
            data.protect_switch_paths();
        }
        self.numpass += 1;
        count
    }
}

// =============================================================================
// ActionMappedLocalSync (coreaction.hh:882, coreaction.cc:2355)
// =============================================================================

/// Do final synchronization of symbols in the local scope with Varnodes (C++
/// `ActionMappedLocalSync`, `coreaction.hh:882`).  `flags = 0`.
pub struct ActionMappedLocalSync {
    base: ActionBase,
}

impl ActionMappedLocalSync {
    /// Construct in group `g` (C++
    /// `ActionMappedLocalSync::ActionMappedLocalSync`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionMappedLocalSync {
            base: ActionBase::new(0, "mapped_local_sync", g),
        })
    }
}

impl Action for ActionMappedLocalSync {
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
        Some(Box::new(ActionMappedLocalSync { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:2355 — ActionMappedLocalSync::apply
        let mut count = 0;
        // Final sync: update datatypes (true) and run the unmapped-alias check.
        if data.sync_varnodes_with_symbols(true, true) {
            count += 1;
        }
        // STUB(W8-funcdata): the C++ `Funcdata::warningHeader("Could not reconcile
        // some variable overlaps")` on `hasOverlapProbems` is not modeled (a
        // diagnostic header, not output-determining).
        count
    }
}

// =============================================================================
// ActionMapGlobals (coreaction.hh:893)
// =============================================================================

/// Create symbols for any discovered global variables in the function (C++
/// `ActionMapGlobals`, `coreaction.hh:893`).  Constructed `rule_onceperfunc`;
/// the C++ body is the inline one-liner `data.mapGlobals(); return 0;`.
pub struct ActionMapGlobals {
    base: ActionBase,
}

impl ActionMapGlobals {
    /// Construct in group `g` (C++ `ActionMapGlobals::ActionMapGlobals`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionMapGlobals {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "mapglobals", g),
        })
    }
}

impl Action for ActionMapGlobals {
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
        Some(Box::new(ActionMapGlobals { base: self.base.clone() }))
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.hh:900 — ActionMapGlobals::apply (inline)
        //   data.mapGlobals(); return 0;
        //
        // STUB(W8-funcdata): `Funcdata::mapGlobals` (which promotes discovered
        // global Varnodes into the global scope) is not on the merged `Funcdata`.
        // Body transcribed; no change applied (the C++ `return 0` never bumps
        // count either).
        0
    }
}

// =============================================================================
// ActionDeadCode (coreaction.hh:565, coreaction.cc:4146)
// =============================================================================

/// Propagate the `consumed` property to eliminate dead code (C++
/// `ActionDeadCode`, `coreaction.hh:565`).  `flags = 0`.
pub struct ActionDeadCode {
    base: ActionBase,
    /// (kuna `narrowargs`) This pass, after `mainloop` settles, also narrows
    /// the function's register inputs ([`crate::kuna_narrowargs`]).
    narrow_inputs: bool,
}

impl ActionDeadCode {
    /// Construct in group `g` (C++ `ActionDeadCode::ActionDeadCode`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionDeadCode { base: ActionBase::new(0, "deadcode", g), narrow_inputs: false })
    }

    /// (kuna `narrowargs`) The `fullloop` pass that also narrows register inputs.
    pub fn boxed_narrowing(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionDeadCode { base: ActionBase::new(0, "deadcode", g), narrow_inputs: true })
    }
}

impl Action for ActionDeadCode {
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
        Some(Box::new(ActionDeadCode { base: self.base.clone(), narrow_inputs: self.narrow_inputs }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:4146 — ActionDeadCode::apply.
        let res = deadcode_apply(data);
        self.base.count += crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_carmelqueues::settle_modes(data);
        if self.narrow_inputs {
            self.base.count += crate::p4_calls::kuna_sharedslots::split_inputs(data);
            self.base.count += crate::p4_calls::kuna_pairslots::join_arguments(data);
            self.base.count += crate::p4_calls::kuna_pairslots::join_inputs(data);
            self.base.count += crate::kuna_narrowargs::narrow_inputs(data);
            self.base.count += crate::kuna_regnarrow::narrow_locals(data);
        }
        res
    }
}

// ---------------------------------------------------------------------------
// ActionDeadCode algorithm (coreaction.cc:3714-4290), transcribed faithfully.
//
// The C++ methods (`pushConsumed`/`propagateConsumed`/`neverConsumed`/
// `gatherConsumedReturn`/`lastChanceLoad`/`apply`) take a `Funcdata &` plus a
// `vector<Varnode *>` worklist; in Rust they are free functions over
// `&mut Funcdata` with a `Vec<VarnodeId>` worklist (the same shape, no
// borrow-conflict).  The consume bitfield + worklist markers, the loc-set
// iteration, the dead-removal gating and the bit-usage backward fixpoint are
// all ported here on the real, now-heritaged IR.
// ---------------------------------------------------------------------------

use crate::context::{OpId, VarnodeId};
use kuna_base::address::{calc_mask, coveringmask, leastsigbit_set, minimalmask};
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

/// C++ `ActionDeadCode::pushConsumed` (coreaction.cc:3714).
///
/// `newval = (val | vn->getConsume()) & calc_mask(size)`; if it is unchanged
/// and the Varnode is already consume-vacuous, nothing to do.  Otherwise mark
/// the Varnode consume-vacuous, add it to the worklist (if written and not
/// already listed), and store the new consume mask.
fn dc_push_consumed(data: &mut Funcdata, val: u64, vn: VarnodeId, worklist: &mut Vec<VarnodeId>) {
    let (newval, vacuous, listed, written) = {
        let v = data.vbank().get(vn).expect("pushConsumed: stale vn");
        let newval = (val | v.get_consume()) & calc_mask(v.get_size());
        (newval, v.is_consume_vacuous(), v.is_consume_list(), v.is_written())
    };
    {
        let v = data.vbank().get(vn).expect("pushConsumed: stale vn");
        if newval == v.get_consume() && vacuous {
            return;
        }
    }
    let vm = data.vbank_mut().get_mut(vn).expect("pushConsumed: stale vn");
    vm.set_consume_vacuous();
    if !listed {
        vm.set_consume_list();
    }
    vm.set_consume(newval);
    // The worklist push must happen after the in-list mark is set (the C++ adds
    // to the list only for written Varnodes; free/input Varnodes are seeds that
    // never propagate backward).
    if !listed && written {
        worklist.push(vn);
    }
}

/// C++ `ActionDeadCode::propagateConsumed` (coreaction.cc:3734): pop the top of
/// the worklist and propagate its consumed mask backward to the inputs of its
/// defining op.
pub(crate) fn dc_propagate_consumed(data: &mut Funcdata, worklist: &mut Vec<VarnodeId>) {
    let vn = worklist.pop().expect("propagateConsumed: empty worklist");
    let (outc, opid, vn_size) = {
        let v = data.vbank().get(vn).expect("propagateConsumed: stale vn");
        (v.get_consume(), v.get_def().expect("propagateConsumed: vn is written"), v.get_size())
    };
    data.vbank_mut().get_mut(vn).expect("propagateConsumed: stale vn").clear_consume_list();

    let opc = data.obank().get(opid).expect("propagateConsumed: stale op").code();
    // input accessor helper.
    let in_n = |data: &Funcdata, slot: i32| -> VarnodeId {
        data.obank().get(opid).expect("propagateConsumed: stale op").get_in(slot).expect("null in")
    };
    let in_is_const = |data: &Funcdata, slot: i32| -> bool {
        data.vbank().get(in_n(data, slot)).expect("stale in").is_constant()
    };
    let in_off = |data: &Funcdata, slot: i32| -> u64 {
        data.vbank().get(in_n(data, slot)).expect("stale in").get_offset()
    };
    let in_size = |data: &Funcdata, slot: i32| -> i32 {
        data.vbank().get(in_n(data, slot)).expect("stale in").get_size()
    };
    let in_nzmask = |data: &Funcdata, slot: i32| -> u64 {
        data.vbank().get(in_n(data, slot)).expect("stale in").get_nz_mask()
    };
    let usize_bits = (std::mem::size_of::<u64>()) as i32; // sizeof(uintb)

    match opc {
        OpCode::CPUI_INT_MULT => {
            let b = coveringmask(outc);
            let a;
            if in_is_const(data, 1) {
                let least_set = leastsigbit_set(in_off(data, 1));
                if least_set >= 0 {
                    let mut aa = calc_mask(vn_size) >> least_set;
                    aa &= b;
                    a = aa;
                } else {
                    a = 0;
                }
            } else {
                a = b;
            }
            let (i0, i1) = (in_n(data, 0), in_n(data, 1));
            dc_push_consumed(data, a, i0, worklist);
            dc_push_consumed(data, b, i1, worklist);
        }
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => {
            let a = coveringmask(outc);
            let (i0, i1) = (in_n(data, 0), in_n(data, 1));
            dc_push_consumed(data, a, i0, worklist);
            dc_push_consumed(data, a, i1, worklist);
        }
        OpCode::CPUI_SUBPIECE => {
            let sz = in_off(data, 1) as i32;
            let mut a = if sz >= usize_bits {
                0
            } else {
                outc.wrapping_shl((sz * 8) as u32)
            };
            if a == 0 && outc != 0 && in_size(data, 0) > usize_bits {
                let mut aa = !0u64;
                aa ^= aa >> 1;
                a = aa;
            }
            let b = if outc == 0 { 0 } else { !0u64 };
            let (i0, i1) = (in_n(data, 0), in_n(data, 1));
            dc_push_consumed(data, a, i0, worklist);
            dc_push_consumed(data, b, i1, worklist);
        }
        OpCode::CPUI_PIECE => {
            let sz = in_size(data, 1);
            let (a, b);
            if vn_size > usize_bits {
                if sz >= usize_bits {
                    a = !0u64;
                    b = outc;
                } else {
                    a = (outc >> (sz * 8)) ^ ((!0u64) << (8 * (usize_bits - sz)));
                    b = outc ^ (a << (sz * 8));
                }
            } else {
                a = outc >> (sz * 8);
                b = outc ^ (a << (sz * 8));
            }
            let (i0, i1) = (in_n(data, 0), in_n(data, 1));
            dc_push_consumed(data, a, i0, worklist);
            dc_push_consumed(data, b, i1, worklist);
        }
        OpCode::CPUI_INDIRECT => {
            let i0 = in_n(data, 0);
            dc_push_consumed(data, outc, i0, worklist);
            // The IOP-space inner block (getOpFromConst -> setIndirectSource /
            // characterizeOverlap) needs `IopSpace::getOpFromConst`
            // (op.cc), an un-ported W-later stub.  Faithful note: the outer
            // backward push above is the data-flow effect; the indirect-source
            // marking only influences later opDestroyRecursive pruning and is
            // skipped here (the conservative default — leave the source unmarked).
            let i1 = in_n(data, 1);
            let i1_is_iop = data
                .vbank()
                .get(i1)
                .and_then(|v| v.get_addr().get_space())
                .map(|s| s.get_type() == spacetype::IPTR_IOP)
                .unwrap_or(false);
            if i1_is_iop {
                // STUB(op-from-const): getOpFromConst not ported; indirect-source
                // marking skipped (does not affect boolless / the consume fixpoint).
            }
        }
        OpCode::CPUI_COPY | OpCode::CPUI_INT_NEGATE => {
            let i0 = in_n(data, 0);
            dc_push_consumed(data, outc, i0, worklist);
        }
        OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_OR => {
            let (i0, i1) = (in_n(data, 0), in_n(data, 1));
            dc_push_consumed(data, outc, i0, worklist);
            dc_push_consumed(data, outc, i1, worklist);
        }
        OpCode::CPUI_INT_AND => {
            if in_is_const(data, 1) {
                let val = in_off(data, 1);
                let (i0, i1) = (in_n(data, 0), in_n(data, 1));
                dc_push_consumed(data, outc & val, i0, worklist);
                dc_push_consumed(data, outc, i1, worklist);
            } else {
                let (i0, i1) = (in_n(data, 0), in_n(data, 1));
                dc_push_consumed(data, outc, i0, worklist);
                dc_push_consumed(data, outc, i1, worklist);
            }
        }
        OpCode::CPUI_MULTIEQUAL => {
            let n = data.obank().get(opid).expect("stale op").num_input();
            for i in 0..n {
                let ii = in_n(data, i);
                dc_push_consumed(data, outc, ii, worklist);
            }
        }
        OpCode::CPUI_INT_ZEXT => {
            let i0 = in_n(data, 0);
            dc_push_consumed(data, outc, i0, worklist);
        }
        OpCode::CPUI_INT_SEXT => {
            let b = calc_mask(in_size(data, 0));
            let mut a = outc & b;
            if outc > b {
                a |= b ^ (b >> 1);
            }
            let i0 = in_n(data, 0);
            dc_push_consumed(data, a, i0, worklist);
        }
        OpCode::CPUI_INT_LEFT => {
            if in_is_const(data, 1) {
                let mut sz = vn_size;
                let sa = in_off(data, 1) as i32;
                let a;
                if sz > usize_bits {
                    let mut aa;
                    if sa >= 8 * usize_bits {
                        aa = !0u64;
                    } else if sa == 0 {
                        aa = outc;
                    } else {
                        aa = (outc >> sa) ^ ((!0u64) << (8 * usize_bits - sa));
                    }
                    sz = 8 * sz - sa;
                    if sz < 8 * usize_bits {
                        let mut mask = !0u64;
                        mask <<= sz;
                        aa &= !mask;
                    }
                    a = aa;
                } else {
                    a = outc >> sa;
                }
                let b = if outc == 0 { 0 } else { !0u64 };
                let (i0, i1) = (in_n(data, 0), in_n(data, 1));
                dc_push_consumed(data, a, i0, worklist);
                dc_push_consumed(data, b, i1, worklist);
            } else {
                let a = if outc == 0 { 0 } else { !0u64 };
                let (i0, i1) = (in_n(data, 0), in_n(data, 1));
                dc_push_consumed(data, a, i0, worklist);
                dc_push_consumed(data, a, i1, worklist);
            }
        }
        OpCode::CPUI_INT_RIGHT => {
            if in_is_const(data, 1) {
                let sa = in_off(data, 1) as i32;
                let a = if sa >= 8 * usize_bits { 0 } else { outc << sa };
                let b = if outc == 0 { 0 } else { !0u64 };
                let (i0, i1) = (in_n(data, 0), in_n(data, 1));
                dc_push_consumed(data, a, i0, worklist);
                dc_push_consumed(data, b, i1, worklist);
            } else {
                let a = if outc == 0 { 0 } else { !0u64 };
                let (i0, i1) = (in_n(data, 0), in_n(data, 1));
                dc_push_consumed(data, a, i0, worklist);
                dc_push_consumed(data, a, i1, worklist);
            }
        }
        OpCode::CPUI_INT_LESS
        | OpCode::CPUI_INT_LESSEQUAL
        | OpCode::CPUI_INT_EQUAL
        | OpCode::CPUI_INT_NOTEQUAL => {
            let a = if outc == 0 { 0 } else { in_nzmask(data, 0) | in_nzmask(data, 1) };
            let (i0, i1) = (in_n(data, 0), in_n(data, 1));
            dc_push_consumed(data, a, i0, worklist);
            dc_push_consumed(data, a, i1, worklist);
        }
        OpCode::CPUI_INSERT => {
            let mut a = 1u64;
            a <<= in_off(data, 3) as i32;
            a -= 1;
            let i1 = in_n(data, 1);
            dc_push_consumed(data, a, i1, worklist);
            a <<= in_off(data, 2) as i32;
            let i0 = in_n(data, 0);
            dc_push_consumed(data, outc & !a, i0, worklist);
            let b = if outc == 0 { 0 } else { !0u64 };
            let (i2, i3) = (in_n(data, 2), in_n(data, 3));
            dc_push_consumed(data, b, i2, worklist);
            dc_push_consumed(data, b, i3, worklist);
        }
        OpCode::CPUI_ZPULL | OpCode::CPUI_SPULL => {
            let mut a = 1u64;
            a <<= in_off(data, 2) as i32;
            a -= 1;
            a &= outc;
            a <<= in_off(data, 1) as i32;
            let i0 = in_n(data, 0);
            dc_push_consumed(data, a, i0, worklist);
            let b = if outc == 0 { 0 } else { !0u64 };
            let (i1, i2) = (in_n(data, 1), in_n(data, 2));
            dc_push_consumed(data, b, i1, worklist);
            dc_push_consumed(data, b, i2, worklist);
        }
        OpCode::CPUI_POPCOUNT | OpCode::CPUI_LZCOUNT => {
            let mut a = 16 * in_size(data, 0) as u64 - 1;
            a &= outc;
            let b = if a == 0 { 0 } else { !0u64 };
            let i0 = in_n(data, 0);
            dc_push_consumed(data, b, i0, worklist);
        }
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
            // Call output doesn't indicate consumption of inputs.
        }
        OpCode::CPUI_FLOAT_INT2FLOAT => {
            let a = if outc != 0 { coveringmask(in_nzmask(data, 0)) } else { 0 };
            let i0 = in_n(data, 0);
            dc_push_consumed(data, a, i0, worklist);
        }
        _ => {
            let a = if outc == 0 { 0 } else { !0u64 };
            let n = data.obank().get(opid).expect("stale op").num_input();
            for i in 0..n {
                let ii = in_n(data, i);
                dc_push_consumed(data, a, ii, worklist);
            }
        }
    }
}

/// Native SVE CNTB and the scalar word broadcast only define their result.
fn dc_discardable_call(data: &Funcdata, op: OpId) -> bool {
    if crate::kuna_roundingops::is_pure_call(data, op) {
        return true;
    }
    let arch = data.get_arch();
    if arch.sve_cntb_userop.is_none() && arch.sve_dup_s_userop.is_none() {
        return false;
    }
    let o = data.obank().get(op).expect("deadcode: stale op");
    if o.code() != OpCode::CPUI_CALLOTHER {
        return false;
    }
    let Some(id) = o.get_in(0).and_then(|vn| data.vbank().get(vn)).filter(|vn| vn.is_constant()) else {
        return false;
    };
    let size = o.get_out().and_then(|vn| data.vbank().get(vn)).map(|vn| vn.get_size());
    let expected = match (o.num_input(), size) {
        (3, Some(8)) => arch.sve_cntb_userop,
        (2, Some(32)) if o.get_in(1).and_then(|vn| data.vbank().get(vn)).is_some_and(|vn| vn.get_size() == 4) => arch.sve_dup_s_userop,
        _ => None,
    };
    expected.map(u64::from) == Some(id.get_offset())
}

/// C++ `ActionDeadCode::neverConsumed` (coreaction.cc:3971): a Varnode none of
/// whose bits are consumed is eliminated — every reader's input is replaced
/// with a zero constant, and its defining op is destroyed (calls keep the op
/// but lose their output).  Returns true if the Varnode was eliminated.
fn dc_never_consumed(data: &mut Funcdata, vn: VarnodeId) -> bool {
    if data.vbank().get(vn).expect("neverConsumed: stale vn").get_size() > std::mem::size_of::<u64>() as i32 {
        return false; // Not enough precision to really tell
    }
    let size = data.vbank().get(vn).expect("neverConsumed: stale vn").get_size();
    // Replace vn with 0 wherever it is read.
    let readers: Vec<OpId> =
        data.vbank().get(vn).expect("neverConsumed: stale vn").descend_iter().collect();
    for op in readers {
        let slot = data.obank().get(op).map(|o| o.get_slot(vn)).unwrap_or(-1);
        if slot < 0 {
            continue;
        }
        let zero = data.new_constant(size, 0);
        data.op_set_input(op, zero, slot).expect("neverConsumed: opSetInput");
    }
    let op = data.vbank().get(vn).expect("neverConsumed: stale vn").get_def().expect("def");
    data.note_frame_write_removal(op);
    if data.obank().get(op).expect("neverConsumed: stale op").is_call() && !dc_discardable_call(data, op) {
        data.op_unset_output(op);
    } else {
        data.op_destroy(op);
    }
    true
}

/// C++ `ActionDeadCode::gatherConsumedReturn` (coreaction.cc:4033): the bit
/// mask of what the function's RETURN values consume.
fn dc_gather_consumed_return(data: &Funcdata) -> u64 {
    if data.get_func_proto().is_output_locked() || data.get_active_output().is_some() {
        return !0u64;
    }
    let mut consume_val = 0u64;
    for op in data.obank().iter_code(OpCode::CPUI_RETURN) {
        let o = data.obank().get(op).expect("gatherConsumedReturn: stale op");
        if o.is_dead() {
            continue;
        }
        if o.num_input() > 1 {
            let vn = o.get_in(1).expect("RETURN in1");
            let nz = data.vbank().get(vn).expect("RETURN in1 vn").get_nz_mask();
            consume_val |= minimalmask(nz)
                & crate::kuna_narrowext::implied_sign_extension(data, vn).unwrap_or(!0u64);
        }
    }
    let val = data.get_func_proto().get_return_bytes_consumed();
    if val != 0 {
        consume_val &= calc_mask(val);
    }
    consume_val
}

/// C++ `ActionDeadCode::markConsumedParameters` (coreaction.cc:4002).
///
/// For the call site `data.getCallSpecs(call_index)`, mark how each recovered
/// argument Varnode is consumed by the callee so that the data-flow defining the
/// argument is not removed as dead.
///
/// * `in0` (the fspec annotation) is always fully consumed.
/// * If the prototype is locked, or input recovery is still active, every
///   parameter is treated as fully consumed (the recovery hasn't finished
///   trimming, so nothing may be dropped yet).
/// * Otherwise each parameter consumes its non-zero-mask bits (or all bits if
///   auto-live), narrowed to `getInputBytesConsumed(i)` when the callee's body
///   analysis reported a smaller consumed footprint.
///
/// Ported as a free function over `&mut Funcdata`: the FuncCallSpecs reads
/// (`getOp`/`isInputLocked`/`isInputActive`/`getInputBytesConsumed`) are gathered
/// up front (a `&self` borrow of `qlst`), then released before the `&mut`
/// `dc_push_consumed` calls — the same borrow-splitting convention the rest of
/// this module uses.
fn dc_mark_consumed_parameters(data: &mut Funcdata, call_index: int4, worklist: &mut Vec<VarnodeId>) {
    // PcodeOp *callOp = fc->getOp();  plus the prototype flags.
    let (call_op, fully_consumed, slot_consumed) = {
        let fc = data.get_call_specs(call_index);
        let call_op = fc.get_op();
        let fully_consumed = fc.is_input_locked() || fc.is_input_active();
        // Gather getInputBytesConsumed(i) for each parameter slot while `fc`'s
        // borrow is live (only needed on the non-fully-consumed path).
        let n = data.obank().get(call_op).map(|o| o.num_input()).unwrap_or(0);
        let mut slot_consumed: Vec<int4> = Vec::new();
        if !fully_consumed {
            for i in 1..n {
                let stated = crate::kuna_narrowargs::stated_bytes_consumed(data, fc, (i - 1) as usize);
                slot_consumed.push(match (fc.get_input_bytes_consumed(i), stated) {
                    (0, s) => s,
                    (c, 0) => c,
                    (c, s) => c.min(s),
                });
            }
        }
        (call_op, fully_consumed, slot_consumed)
    };

    // In all cases the first operand (the fspec annotation) is fully consumed.
    if let Some(in0) = data.obank().get(call_op).and_then(|o| o.get_in(0)) {
        dc_push_consumed(data, !0u64, in0, worklist);
    }
    let n = data.obank().get(call_op).map(|o| o.num_input()).unwrap_or(0);
    if fully_consumed {
        // Locked or in active recovery: treat all parameters as fully consumed.
        for i in 1..n {
            if let Some(vn) = data.obank().get(call_op).and_then(|o| o.get_in(i)) {
                dc_push_consumed(data, !0u64, vn, worklist);
            }
        }
        return;
    }
    for i in 1..n {
        let vn = match data.obank().get(call_op).and_then(|o| o.get_in(i)) {
            Some(v) => v,
            None => continue,
        };
        let mut consume_val = {
            let v = data.vbank().get(vn).expect("markConsumedParameters: stale param vn");
            if v.is_auto_live() {
                !0u64
            } else {
                minimalmask(v.get_nz_mask())
                    & crate::kuna_narrowext::implied_sign_extension(data, vn).unwrap_or(!0u64)
            }
        };
        // cast: `i` is an int4 >= 1 (loop starts at 1), so `i - 1` is a
        // non-negative index into the slot_consumed vec gathered above (same `n`).
        let bytes_consumed = slot_consumed[(i - 1) as usize];
        if bytes_consumed != 0 {
            consume_val &= calc_mask(bytes_consumed);
        }
        dc_push_consumed(data, consume_val, vn, worklist);
    }
}

/// C++ `Varnode::isEventualConstant` (varnode.cc:873): does the Varnode (might)
/// collapse to a constant — copied/extended from a constant, the result of
/// arithmetic on constants, or loaded from a constant pointer.
///
/// Ported as a free function (the C++ method recurses through `op->getIn`, which
/// in the merged tree needs the op-bank — a `Funcdata`-level walk).
fn dc_is_eventual_constant(data: &Funcdata, vn: VarnodeId, max_binary: i32, max_load: i32) -> bool {
    let mut cur = vn;
    let mut max_load = max_load;
    loop {
        let v = data.vbank().get(cur).expect("isEventualConstant: stale vn");
        if v.is_constant() {
            return true;
        }
        if !v.is_written() {
            return false;
        }
        let op = v.get_def().expect("isEventualConstant: written vn has no def");
        let o = data.obank().get(op).expect("isEventualConstant: stale op");
        match o.code() {
            OpCode::CPUI_LOAD => {
                if max_load == 0 {
                    return false;
                }
                max_load -= 1;
                cur = o.get_in(1).expect("LOAD in1");
            }
            OpCode::CPUI_INT_ADD
            | OpCode::CPUI_INT_SUB
            | OpCode::CPUI_INT_XOR
            | OpCode::CPUI_INT_OR
            | OpCode::CPUI_INT_AND => {
                if max_binary == 0 {
                    return false;
                }
                let i0 = o.get_in(0).expect("binary in0");
                let i1 = o.get_in(1).expect("binary in1");
                if !dc_is_eventual_constant(data, i0, max_binary - 1, max_load) {
                    return false;
                }
                return dc_is_eventual_constant(data, i1, max_binary - 1, max_load);
            }
            OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_COPY => {
                cur = o.get_in(0).expect("unary in0");
            }
            OpCode::CPUI_INT_LEFT
            | OpCode::CPUI_INT_RIGHT
            | OpCode::CPUI_INT_SRIGHT
            | OpCode::CPUI_INT_MULT => {
                let i1 = o.get_in(1).expect("shift in1");
                if !data.vbank().get(i1).expect("stale in1").is_constant() {
                    return false;
                }
                cur = o.get_in(0).expect("shift in0");
            }
            _ => return false,
        }
    }
}

/// C++ `ActionDeadCode::lastChanceLoad` (coreaction.cc:4064): on heritage pass
/// 1, hold un-consumed LOADs from eventual-constant addresses alive. A LOAD
/// proven to read a volatile range is held on every pass, including one whose
/// readers consume none of its bits (which the sweep would otherwise delete as
/// never consumed), unless its instruction already reads that address.
fn dc_last_chance_load(data: &mut Funcdata, worklist: &mut Vec<VarnodeId>) -> bool {
    use crate::p3_dataflow::kuna_volatileload;
    if data.is_jumptable_recovery_on() {
        return false;
    }
    let consumed_load = |data: &Funcdata, load: OpId| {
        data.obank()
            .get(load)
            .and_then(|o| o.get_out())
            .and_then(|v| data.vbank().get(v))
            .is_some_and(|v| v.is_consume_vacuous() && v.get_consume() != 0)
    };
    let loads: Vec<OpId> = data.obank().iter_code(OpCode::CPUI_LOAD).collect();
    let mut memo = kuna_volatileload::Memo::new();
    let mut res = false;
    for op in loads {
        let o = data.obank().get(op).expect("lastChanceLoad: stale op");
        if o.is_dead() {
            continue;
        }
        let vn = match o.get_out() {
            Some(v) => v,
            None => continue,
        };
        let (vacuous, consumed) = {
            let v = data.vbank().get(vn).expect("lastChanceLoad: stale out");
            (v.is_consume_vacuous(), v.get_consume() != 0)
        };
        if vacuous && consumed {
            continue;
        }
        let ptr = o.get_in(1).expect("LOAD ptr");
        let volatile = kuna_volatileload::is_volatile_with(data, op, &mut memo);
        if volatile && kuna_volatileload::rereads(data, op, &mut memo, consumed_load) {
            continue;
        }
        let eventual = volatile
            || (!vacuous
                && data.get_heritage_pass() <= 1
                && dc_is_eventual_constant(data, ptr, 3, 1));
        if eventual {
            dc_push_consumed(data, !0u64, vn, worklist);
            data.vbank_mut().get_mut(vn).expect("lastChanceLoad: stale out").set_auto_live_hold();
            res = true;
        }
    }
    res
}

/// How many Varnodes the sweep of [`deadcode_apply`] visits between reads of
/// the per-function deadline.
const SWEEP_DEADLINE_STRIDE: usize = 256;

/// C++ `ActionDeadCode::apply` (coreaction.cc:4146).
///
/// (kuna decompile-all watchdog) The sweep gives up once the per-function
/// budget is spent: destroying an operation unlinks it from the reader list of
/// each input, which is linear in that list, so a function whose dead
/// operations all read one Varnode sweeps in quadratic time.
fn deadcode_apply(data: &mut Funcdata) -> ApplyResult {
    let mut worklist: Vec<VarnodeId> = Vec::new();

    // The C++ `startProcessing` builds the per-space heritage info list before
    // any action runs; `deadRemovalAllowed`/`seenDeadcode` index it by space.
    // The merged tree's `ActionStart` is a stub, so ensure it here (idempotent —
    // a real run already built it in `op_heritage`).
    data.ensure_heritage_info_list();

    let policy_changes = crate::kuna_stackalias::prepare(data);

    // 1. Clear consume flags on every Varnode; drop addrforce on non-directwrite.
    let all_locs: Vec<VarnodeId> = data.vbank().iter_loc().collect();
    let mut any_auto_live = false;
    for vn in all_locs {
        let hold_store = crate::kuna_stackalias::holds_store(data, vn);
        // One arena lookup, not three: none of the clears touch `addrforce` or
        // `directwrite`, so the two reads see what a re-fetch would.  This loop
        // runs over every Varnode in the function on every ActionDeadCode pass.
        let vm = data.vbank_mut().get_mut(vn).expect("deadcode: stale vn");
        if hold_store {
            vm.set_auto_live_hold();
        }
        vm.clear_consume_list();
        vm.clear_consume_vacuous();
        vm.set_consume(0);
        if vm.is_addr_force() && !vm.is_direct_write() {
            vm.clear_addr_force();
        }
        any_auto_live |= vm.is_auto_live();
    }

    // 2. Set pre-live registers (spaces that do deadcode but are NOT heritaged
    //    yet are treated as fully consumed).
    //
    // Collect the space handles up front: the C++ iterates `manage->getSpace(i)`
    // by index, but iterating through `data.get_arch().manage()` borrows `data`
    // immutably for the whole loop, conflicting with the `&mut data` pushes; the
    // Rc handles are cheap clones that decouple the borrow.
    let spaces: Vec<Rc<AddrSpace>> = {
        let manage = data.get_arch().manage();
        (0..manage.num_spaces()).filter_map(|i| manage.get_space(i).map(Rc::clone)).collect()
    };
    for spc in &spaces {
        let spc = Rc::clone(spc);
        if !spc.does_deadcode() {
            continue;
        }
        if data.dead_removal_allowed(&spc) {
            continue; // Mark consumed only if we have NOT heritaged
        }
        let ids = data.vbank().loc_space_ids(&spc);
        for vn in ids {
            dc_push_consumed(data, !0u64, vn, &mut worklist);
        }
    }

    // 3. Seed from each alive op.
    let return_consume = dc_gather_consumed_return(data);
    // Seeding changes flags and consume masks but never links or unlinks an op.
    let mut next = data.obank().iter_alive().next();
    while let Some(op) = next {
        next = data.obank().alive_next(op);
        data.obank_mut().get_mut(op).expect("deadcode: stale op").clear_indirect_source();
        let (is_call, is_assignment, opc, n) = {
            let o = data.obank().get(op).expect("deadcode: stale op");
            (o.is_call() && !dc_discardable_call(data, op), o.is_assignment(), o.code(), o.num_input())
        };
        if is_call {
            if data.obank().get(op).expect("stale op").is_call_without_spec() {
                for i in 0..n {
                    if let Some(ii) = data.obank().get(op).expect("stale op").get_in(i) {
                        dc_push_consumed(data, !0u64, ii, &mut worklist);
                    }
                }
            }
            if !is_assignment {
                continue;
            }
            if data.obank().get(op).expect("stale op").hold_output() {
                if let Some(out) = data.obank().get(op).expect("stale op").get_out() {
                    dc_push_consumed(data, !0u64, out, &mut worklist);
                }
            }
        } else if !is_assignment {
            if opc == OpCode::CPUI_RETURN {
                if let Some(i0) = data.obank().get(op).expect("stale op").get_in(0) {
                    dc_push_consumed(data, !0u64, i0, &mut worklist);
                }
                for i in 1..n {
                    if let Some(ii) = data.obank().get(op).expect("stale op").get_in(i) {
                        dc_push_consumed(data, return_consume, ii, &mut worklist);
                    }
                }
            } else if opc == OpCode::CPUI_BRANCHIND {
                let mask = match data.find_jump_table(op) {
                    Some(jt) => jt.get_switch_var_consume(),
                    None => !0u64,
                };
                if let Some(i0) = data.obank().get(op).expect("stale op").get_in(0) {
                    dc_push_consumed(data, mask, i0, &mut worklist);
                }
            } else {
                for i in 0..n {
                    if let Some(ii) = data.obank().get(op).expect("stale op").get_in(i) {
                        dc_push_consumed(data, !0u64, ii, &mut worklist);
                    }
                }
            }
            // Postpone setting consumption on RETURN input (the output handling
            // below is skipped for non-assignment ops).
            continue;
        } else if !any_auto_live {
            // Assignment operands can only seed consumption via an auto-live flag.
            continue;
        } else {
            for i in 0..n {
                let ii = match data.obank().get(op).expect("stale op").get_in(i) {
                    Some(v) => v,
                    None => continue,
                };
                if data.vbank().get(ii).expect("stale in").is_auto_live() {
                    dc_push_consumed(data, !0u64, ii, &mut worklist);
                }
            }
        }
        if let Some(out) = data.obank().get(op).expect("stale op").get_out() {
            if data.vbank().get(out).expect("stale out").is_auto_live() {
                dc_push_consumed(data, !0u64, out, &mut worklist);
            }
        }
    }

    // 4. Mark consumption of call parameters (coreaction.cc:4233-4235).  With the
    //    `qlst` of FuncCallSpecs now wired (w10-callsite-args), the recovered call
    //    arguments are marked consumed here, so the data-flow chain that DEFINES
    //    each argument (e.g. the COPY that loads `&i` into RDI) is not removed as
    //    dead.  Without this the call's argument Varnode loses its def, becomes
    //    free, and is re-created as a raw function-input register on the next
    //    heritage pass — so the call renders `f(RDI)` instead of `f(value)`.
    for i in 0..data.num_calls() {
        dc_mark_consumed_parameters(data, i, &mut worklist);
    }

    // 5. Propagate the consume flags (the backward bit-usage fixpoint).
    while !worklist.is_empty() {
        dc_propagate_consumed(data, &mut worklist);
    }
    if dc_last_chance_load(data, &mut worklist) {
        while !worklist.is_empty() {
            dc_propagate_consumed(data, &mut worklist);
        }
    }

    // 6. Sweep: remove dead ops, replace never-consumed values, reconcile.
    let mut total_change = policy_changes;
    let mut budget_spent = false;
    for spc in &spaces {
        let spc = Rc::clone(spc);
        if budget_spent || !spc.does_deadcode() {
            continue;
        }
        if !data.dead_removal_allowed(&spc) {
            continue; // Don't eliminate if we haven't heritaged
        }
        let ids = data.vbank().loc_space_ids(&spc);
        let mut changecount = 0i32;
        for (visited, vn) in ids.into_iter().enumerate() {
            if visited % SWEEP_DEADLINE_STRIDE == 0
                && crate::decompile_drive::deadline_passed_in("action deadcode")
            {
                budget_spent = true;
                break;
            }
            // The varnode may already be gone (a prior neverConsumed/opDestroy
            // in this loop removed it); skip stale ids.
            let written = match data.vbank().get(vn) {
                Some(v) => v.is_written(),
                None => continue,
            };
            if !written {
                continue;
            }
            let vacflag = data.vbank().get(vn).expect("sweep: stale vn").is_consume_vacuous();
            {
                let vm = data.vbank_mut().get_mut(vn).expect("sweep: stale vn");
                vm.clear_consume_list();
                vm.clear_consume_vacuous();
            }
            if !vacflag {
                // Not even vacuously consumed -> remove the defining op.
                let op = data.vbank().get(vn).expect("sweep: stale vn").get_def().expect("def");
                data.note_frame_write_removal(op);
                changecount += 1;
                if data.obank().get(op).expect("sweep: stale op").is_call() && !dc_discardable_call(data, op) {
                    data.op_unset_output(op);
                } else {
                    data.op_destroy(op);
                }
            } else if data.vbank().get(vn).expect("sweep: stale vn").get_consume() == 0
                && dc_never_consumed(data, vn)
            {
                changecount += 1;
            }
        }
        if changecount != 0 {
            data.seen_deadcode(&spc);
        }
        total_change += changecount;
    }

    data.clear_dead_varnodes().expect("clearDeadVarnodes");
    data.clear_dead_ops();
    let _ = total_change; // C++ ActionDeadCode::apply returns 0 regardless.
    0
}

// =============================================================================
// ActionConditionalConst (coreaction.hh:583, coreaction.cc:4748)
// =============================================================================

/// Propagate conditional constants (C++ `ActionConditionalConst`,
/// `coreaction.hh:583`).  `flags = 0`.
pub struct ActionConditionalConst {
    base: ActionBase,
}

impl ActionConditionalConst {
    /// Construct in group `g` (C++
    /// `ActionConditionalConst::ActionConditionalConst`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionConditionalConst { base: ActionBase::new(0, "condconst", g) })
    }
}

impl Action for ActionConditionalConst {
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
        Some(Box::new(ActionConditionalConst { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:4748 — ActionConditionalConst::apply.  The full
        // algorithm (apply/findConstCompare/propagateConstant/handlePhiNodes/
        // placeCopy/collectReachable/flowTogether/pushConstant) lives in
        // [`crate::condconst`]; it returns the `count` delta this action records.
        self.base.count += crate::condconst::condconst_apply(data);
        0
    }
}

// =============================================================================
// ActionSwitchNorm (coreaction.hh:621, coreaction.cc:4782)
// =============================================================================

/// Normalize jump-table construction (C++ `ActionSwitchNorm`,
/// `coreaction.hh:621`).  `flags = 0`.
pub struct ActionSwitchNorm {
    base: ActionBase,
}

impl ActionSwitchNorm {
    /// Construct in group `g` (C++ `ActionSwitchNorm::ActionSwitchNorm`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionSwitchNorm { base: ActionBase::new(0, "switchnorm", g) })
    }
}

impl Action for ActionSwitchNorm {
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
        Some(Box::new(ActionSwitchNorm { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:4782 — ActionSwitchNorm::apply
        let n = data.num_jump_tables();
        for i in 0..n {
            // Skip a table whose BRANCHIND is gone: model recovery walks the op's
            // inputs, and a destroyed op has none (the `install_switch_defaults`
            // guard, `funcdata_block.cc:706`).
            let live = match data.get_jump_table(i).get_indirect_op() {
                None => false,
                Some(indop) => match data.obank().get(indop) {
                    None => false,
                    Some(o) => !o.is_dead() && o.get_parent().is_some(),
                },
            };
            if !live {
                continue;
            }
            // Take the table out of the function so it can be mutated against
            // `&mut Funcdata` (the recover/fold helpers read/write the IR).
            let placeholder = crate::jumptable::JumpTable::new(
                data.get_address().clone(),
            );
            let mut jt = std::mem::replace(data.get_jump_table_mut(i), placeholder);
            if !jt.is_labelled() {
                // matchModel / recoverLabels / foldInNormalization.  Any low-level
                // error here (an un-recovered model on a stale table) is a no-op
                // for that table — keep the run alive (C++ would have thrown only
                // on a programming error; the recovered corpus tables succeed).
                if jt.match_model(data).is_ok() {
                    let _ = jt.recover_labels(data);
                    let _ = jt.fold_in_normalization(data);
                    self.base_mut().count += 1;
                }
            }
            let folded = jt.fold_in_guards(data).unwrap_or(false);
            // Store the (mutated) table back.
            *data.get_jump_table_mut(i) = jt;
            if folded {
                // data.getStructure().clear(): force a re-structure so the folded
                // guard's new default edge is picked up.
                data.sblocks_clear();
                self.base_mut().count += 1;
            }
        }
        0
    }
}

// =============================================================================
// ActionUnjustifiedParams (coreaction.hh:933, coreaction.cc:5018)
// =============================================================================

/// Adjust improperly justified parameters (C++ `ActionUnjustifiedParams`,
/// `coreaction.hh:933`).  `flags = 0`.
pub struct ActionUnjustifiedParams {
    base: ActionBase,
}

impl ActionUnjustifiedParams {
    /// Construct in group `g` (C++
    /// `ActionUnjustifiedParams::ActionUnjustifiedParams`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionUnjustifiedParams { base: ActionBase::new(0, "unjustparams", g) })
    }
}

impl Action for ActionUnjustifiedParams {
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
        Some(Box::new(ActionUnjustifiedParams { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:5018 — ActionUnjustifiedParams::apply
        //
        // (w10-mixfloatint) The input def-set iteration, `unjustifiedInputParam`,
        // the GH-9218 forward-absorb, and
        // `adjustInputVarnodes` are now ported.  This recombines a register pair
        // that an earlier heritage `refinement` split into two contiguous
        // sub-size input pieces (e.g. an xmm0 float8 read whose halves split
        // because the return-register lane COPYs made the disjoint range's max
        // write size 4) back into one whole input — fixing Mixed float/int #1.
        use kuna_num::pcoderaw::VarnodeData;
        // The unjustified-param query reads the prototype model; a model-less
        // fixture (no ActionPrototypeTypes seed) has nothing to adjust.  The
        // unlocked-recovery merged-tree proto carries a model but no W4 symbol
        // store, so the query routes through the model-level ParamList
        // (`ProtoModel::unjustifiedInputParam`) — faithful, since for an unlocked
        // proto C++'s FuncProto::unjustifiedInputParam falls through to the model
        // anyway.  A locked-input proto IS handled by the store path; defer it to
        // the W4 store wave (the recovery path that motivates this is unlocked).
        if !data.get_func_proto().has_model() || data.get_func_proto().is_input_locked() {
            return 0;
        }
        // The def-set is Address-then-size ordered.
        // Snapshot the input list once; `adjustInputVarnodes` rewrites it, so we
        // re-seek (C++ resets the iterator after each adjustment).
        loop {
            let inputs: Vec<crate::context::VarnodeId> =
                data.vbank().iter_def_flag(crate::varnode::varnode_flags::input).collect();
            let mut adjusted = false;
            'scan: for (idx, &vn) in inputs.iter().enumerate() {
                let (vn_addr, vn_size) = {
                    let v = match data.vbank().get(vn) {
                        Some(v) => v,
                        None => continue,
                    };
                    (v.get_addr().clone(), v.get_size())
                };
                let mut vdata = VarnodeData::default();
                if !data
                    .get_func_proto()
                    .model()
                    .unjustified_input_param(&vn_addr, vn_size, &mut vdata)
                {
                    continue;
                }
                let vspace = match vdata.space.clone() {
                    Some(s) => s,
                    None => continue,
                };
                // Widen the container to absorb overlapping inputs.
                loop {
                    let mut overlaps = false;
                    // Backward scan: widen DOWNWARD over earlier inputs that overlap.
                    for &ovn in inputs[..idx].iter().rev() {
                        let v = match data.vbank().get(ovn) {
                            Some(v) => v,
                            None => continue,
                        };
                        if v.get_addr().get_space().map_or(true, |s| !Rc::ptr_eq(s, &vspace)) {
                            continue;
                        }
                        let ooff = v.get_addr().get_offset();
                        let last = ooff.wrapping_add((v.get_size() - 1) as u64);
                        if last >= vdata.offset && ooff < vdata.offset {
                            overlaps = true;
                            let endpoint = vdata.offset.wrapping_add(vdata.size as u64);
                            vdata.offset = ooff;
                            vdata.size = (endpoint.wrapping_sub(vdata.offset)) as u32;
                        }
                    }
                    // (kuna GH-9218) forward scan UPWARD: absorb an input
                    // that overlaps the container and extends above its end.
                    for &fvn in inputs[idx..].iter() {
                        let v = match data.vbank().get(fvn) {
                            Some(v) => v,
                            None => continue,
                        };
                        if v.get_addr().get_space().map_or(true, |s| !Rc::ptr_eq(s, &vspace)) {
                            continue;
                        }
                        let foff = v.get_addr().get_offset();
                        if foff >= vdata.offset.wrapping_add(vdata.size as u64) {
                            break; // past the container; def-set is address-ordered
                        }
                        let flast = foff.wrapping_add((v.get_size() - 1) as u64);
                        if flast >= vdata.offset.wrapping_add(vdata.size as u64) {
                            overlaps = true;
                            vdata.size = (flast + 1).wrapping_sub(vdata.offset) as u32;
                        }
                    }
                    if !overlaps {
                        break;
                    }
                    // Container may no longer be justified after widening.
                    let waddr = Address::new(Rc::clone(&vspace), vdata.offset);
                    if !data.get_func_proto().model().unjustified_input_param(
                        &waddr,
                        vdata.size as int4,
                        &mut vdata,
                    ) {
                        break;
                    }
                }
                let cont_addr = Address::new(Rc::clone(&vspace), vdata.offset);
                if data
                    .adjust_input_varnodes(&cont_addr, vdata.size as int4)
                    .is_ok()
                {
                    self.base.count += 1;
                    adjusted = true;
                    break 'scan;
                }
            }
            if !adjusted {
                break;
            }
        }
        0
    }
}

// =============================================================================
// ActionDynamicMapping (coreaction.hh:1038, coreaction.cc:5106)
// =============================================================================

/// Attach dynamically mapped symbols to Varnodes in time for data-type
/// propagation (C++ `ActionDynamicMapping`, `coreaction.hh:1038`).  `flags = 0`.
pub struct ActionDynamicMapping {
    base: ActionBase,
}

impl ActionDynamicMapping {
    /// Construct in group `g` (C++
    /// `ActionDynamicMapping::ActionDynamicMapping`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionDynamicMapping { base: ActionBase::new(0, "dynamicmapping", g) })
    }
}

impl Action for ActionDynamicMapping {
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
        Some(Box::new(ActionDynamicMapping { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:5106 — ActionDynamicMapping::apply
        let entries = match data.get_scope_local() {
            Some(lm) => lm.database().dynamic_entries(lm.scope_id()),
            None => Vec::new(),
        };
        for entry in entries {
            match data.attempt_dynamic_mapping(&entry) {
                Ok(true) => self.base.count += 1,
                Ok(false) => {}
                Err(_) => {}
            }
        }
        0
    }
}

// =============================================================================
// ActionDynamicSymbols (coreaction.hh:1049, coreaction.cc:5123)
// =============================================================================

/// Make final attachments of dynamically mapped symbols to Varnodes (C++
/// `ActionDynamicSymbols`, `coreaction.hh:1049`).  Constructed `rule_onceperfunc`.
pub struct ActionDynamicSymbols {
    base: ActionBase,
}

impl ActionDynamicSymbols {
    /// Construct in group `g` (C++
    /// `ActionDynamicSymbols::ActionDynamicSymbols`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionDynamicSymbols {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "dynamicsymbols", g),
        })
    }
}

impl Action for ActionDynamicSymbols {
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
        Some(Box::new(ActionDynamicSymbols { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:5123 — ActionDynamicSymbols::apply
        // (the harness's `count` is the per-apply work tally; the body always
        // returns 0 / the action never re-schedules — `rule_onceperfunc`.)
        let entries = match data.get_scope_local() {
            Some(lm) => lm.database().dynamic_entries(lm.scope_id()),
            None => Vec::new(),
        };
        for entry in entries {
            match data.attempt_dynamic_mapping_late(&entry) {
                Ok(true) => self.base.count += 1,
                Ok(false) => {}
                Err(_) => {} // a search/warning failure is non-fatal (C++ returns false)
            }
        }
        0
    }
}

// =============================================================================
// ActionInternalStorage (coreaction.hh:1073, coreaction.cc:5192)
// =============================================================================

/// Mark constants written to the stack from internal-storage registers so their
/// stack location is not addressable (C++ `ActionInternalStorage`,
/// `coreaction.hh:1073`).  Constructed `rule_onceperfunc`.
pub struct ActionInternalStorage {
    base: ActionBase,
}

impl ActionInternalStorage {
    /// Construct in group `g` (C++
    /// `ActionInternalStorage::ActionInternalStorage`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionInternalStorage {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "internalstorage", g),
        })
    }
}

impl Action for ActionInternalStorage {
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
        Some(Box::new(ActionInternalStorage { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:5192 — ActionInternalStorage::apply (marking only, no
        // count bump).
        //
        // An <internal_storage> register (e.g. MIPS `gp`, saved to the stack across
        // a call) that holds an eventual-constant is marked so the STORE of it gets
        // unmapped (RuleStoreVarnode -> ScopeLocal::markNotMapped).  Unmapping the
        // slot breaks alias propagation through it so markUnaliased can flag it
        // `nolocalalias` and RuleIndirectCollapse can drop the per-call INDIRECT
        // guarding the saved-register stack slot — letting the constant forward.

        // C++ `data.getFuncProto()` always has a model; the rust stub/empty-Funcdata
        // test fixtures do not, and `FuncProto::internal_list()` -> `model()` would
        // panic.  No model means no internal-storage list, so bail (matches an empty
        // `internalBegin()..internalEnd()` range).
        if !data.get_func_proto().has_model() {
            return 0;
        }
        // Snapshot the internal-storage (size, addr) list before borrowing the
        // varnode/op banks (the proto borrow must not alias the bank reads).
        let internals: Vec<(int4, Address)> = data
            .get_func_proto()
            .internal_list()
            .iter()
            .filter_map(|vd| {
                let space = vd.space.clone()?;
                Some((vd.size as int4, Address::new(space, vd.offset)))
            })
            .collect();

        // Collect the STORE ops to mark; isEventualConstant reads the banks
        // immutably, so do the marking in a second pass.
        let mut to_mark: Vec<OpId> = Vec::new();
        for (sz, addr) in internals {
            let vns: Vec<VarnodeId> = data.vbank().iter_loc_size_addr(sz, &addr).collect();
            for vn in vns {
                let descend: Vec<OpId> = match data.vbank().get(vn) {
                    Some(v) => v.descend_iter().collect(),
                    None => continue,
                };
                for op in descend {
                    let is_store =
                        data.obank().get(op).map(|o| o.code()) == Some(OpCode::CPUI_STORE);
                    if !is_store {
                        continue;
                    }
                    if dc_is_eventual_constant(data, vn, 3, 0) {
                        to_mark.push(op);
                    }
                }
            }
        }
        for op in to_mark {
            if let Some(o) = data.obank_mut().get_mut(op) {
                o.set_store_unmapped();
            }
        }
        0
    }
}

// =============================================================================
// ActionInferTypes (coreaction.hh:975, coreaction.cc:5630)
// =============================================================================

/// Infer and propagate data-types (C++ `ActionInferTypes`,
/// `coreaction.hh:975`).  `flags = 0`; `localcount` caps the propagation
/// fixpoint at 7 passes and emits the "not settling" warning on the 7th.
pub struct ActionInferTypes {
    base: ActionBase,
    /// C++ `int4 localcount` — passes performed for this function (reset to 0;
    /// the empirically-chosen ceiling is 7).
    localcount: i32,
}

impl ActionInferTypes {
    /// Construct in group `g` (C++ `ActionInferTypes::ActionInferTypes`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionInferTypes {
            base: ActionBase::new(0, "infertypes", g),
            localcount: 0,
        })
    }
}

impl Action for ActionInferTypes {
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
        Some(Box::new(ActionInferTypes { base: self.base.clone(), localcount: 0 }))
    }
    /// C++ `ActionInferTypes::reset`: `{ localcount = 0; }`.
    fn reset(&mut self, _data: &mut Funcdata) {
        self.localcount = 0;
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:5630 — ActionInferTypes::apply
        if !data.has_type_recovery_started() {
            return 0;
        }
        // The empirical settle ceiling is 7 passes.
        if self.localcount >= 7 {
            if self.localcount == 7 {
                // C++: warningHeader("Type propagation algorithm not settling").
                data.set_type_recovery_exceeded();
                self.localcount += 1;
            }
            return 0;
        }
        // Run the bounded bidirectional type lattice (the engine ported in
        // `coreaction_infertypes`): buildLocaltypes -> propagateOneType (DFS) ->
        // propagateAcrossReturns -> writeBack.  `writeBack` returning a change
        // bumps `localcount` (it is deliberately NOT counted as a data-flow change,
        // so `count` is left untouched).
        // (kuna `structsynth`) `count` is deliberately not bumped, so nothing in
        // the schedule can observe that propagation has stopped moving.  A pass
        // that needs a decided lattice reads this plateau flag instead: set once
        // a full pass has run and changed nothing.  A function whose first pass
        // is already at the fixpoint is settled too -- a lattice that never
        // needed to move is still decided.
        if crate::kuna_floatreg::with_moved_memo(|| crate::coreaction_infertypes::run_infer_types(data)) {
            self.localcount += 1;
            data.set_kuna_infertypes_settled(false);
        } else {
            data.set_kuna_infertypes_settled(true);
        }
        0
    }
}

// =============================================================================
// Enumeration (round-trip identity testing only)
// =============================================================================

/// Every Action class ported in this module, each constructed in group `g`
/// (the parameterized actions use placeholder configuration: no stack space, and
/// `propagateIndirect = true`).
///
/// Unlike the sibling modules' `*_actions` helpers there is **no** contiguous C++
/// `universalAction` slice that is exactly this set — these actions interleave
/// with the early/protos/cleanup/blockaction leaves throughout the schedule, so
/// the W8 assembler pulls individual `boxed` constructors.  This helper exists
/// only so a test can round-trip the full set's identity (name/group/flags).
pub fn render_actions(g: &str) -> Vec<Box<dyn Action>> {
    vec![
        ActionStackPtrFlow::boxed(g, None),
        ActionLaneDivide::boxed(g),
        ActionSegmentize::boxed(g),
        ActionForceGoto::boxed(g),
        ActionMultiCse::boxed(g),
        ActionShadowVar::boxed(g),
        ActionConstantPtr::boxed(g),
        ActionDeindirect::boxed(g),
        ActionDirectWrite::boxed(g, true),
        ActionLikelyTrash::boxed(g),
        ActionRestructureVarnode::boxed(g),
        ActionMappedLocalSync::boxed(g),
        ActionMapGlobals::boxed(g),
        ActionDeadCode::boxed(g),
        ActionConditionalConst::boxed(g),
        ActionSwitchNorm::boxed(g),
        ActionUnjustifiedParams::boxed(g),
        ActionDynamicMapping::boxed(g),
        ActionDynamicSymbols::boxed(g),
        ActionInternalStorage::boxed(g),
        ActionInferTypes::boxed(g),
    ]
}

#[cfg(test)]
mod tests;
