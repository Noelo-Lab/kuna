//! Port of the **S4 prototype-recovery** Action classes from
//! `decompiler/cpp/coreaction.{cc,hh}`.
//!
//! # What this is
//!
//! This file is the W6 `w6-s4-coreaction-protos` item: the *prototype/call-spec
//! analysis plane* of [`Action`](crate::action::Action) classes.  Where
//! [`coreaction_early`](crate::coreaction_early) stops at the clean class line
//! `ActionDeadCode` (the first action needing `FuncCallSpecs` /
//! `Funcdata::getCallSpecs`), this file picks up the S4 actions that set up,
//! drive, and finalize sub-function parameter/return recovery and the function's
//! own input/output prototype.
//!
//! Each is an [`Action`] trait impl per the `action.rs` registration
//! convention: it embeds an [`ActionBase`] (the engine-owned name/group/flags/
//! status/breakpoint/counter store), keeps the **exact** `name()` string and
//! group/flags the C++ constructor used, and a `clone_filtered` that mirrors the
//! C++ `clone(grouplist)` group filter.  Change signalling is via
//! `base_mut().count += 1` (the C++ `count += 1`).
//!
//! # Class list (this item), in C++ definition order (`coreaction.hh`)
//!
//! | C++ class | `name()` | flags | C++ `apply` |
//! |---|---|---|---|
//! | `ActionPrototypeTypes` | `"prototypetypes"` | `rule_onceperfunc` | `coreaction.cc:4843` |
//! | `ActionDefaultParams` | `"defaultparams"` | `rule_onceperfunc` | `coreaction.cc:2369` |
//! | `ActionExtraPopSetup` | `"extrapopsetup"` | `rule_onceperfunc` | `coreaction.cc:1452` |
//! | `ActionFuncLink` | `"funclink"` | `rule_onceperfunc` | `coreaction.cc:1619` |
//! | `ActionFuncLinkOutOnly` | `"funclink_outonly"` | `rule_onceperfunc` | `coreaction.cc:1632` |
//! | `ActionParamDouble` | `"paramdouble"` | `0` | `coreaction.cc:1641` |
//! | `ActionActiveParam` | `"activeparam"` | `0` | `coreaction.cc:1769` |
//! | `ActionActiveReturn` | `"activereturn"` | `0` | `coreaction.cc:1817` |
//! | `ActionReturnRecovery` | `"returnrecovery"` | `0` | `coreaction.cc:1954` |
//! | `ActionRestrictLocal` | `"restrictlocal"` | `0` | `coreaction.cc:2003` |
//! | `ActionInputPrototype` | `"inputprototype"` | `rule_onceperfunc` | `coreaction.cc:4941` |
//! | `ActionOutputPrototype` | `"outputprototype"` | `rule_onceperfunc` | `coreaction.cc:4999` |
//! | `ActionPrototypeWarnings` | `"prototypewarnings"` | `rule_onceperfunc` | `coreaction.cc:5140` |
//!
//! # Boundary (where this item stops)
//!
//! This item owns the S4 *prototype-recovery* leaf actions above.  The remaining
//! prototype-adjacent actions are explicitly **left for W7/W8**:
//!
//! * `ActionLikelyTrash`, `ActionRestructureVarnode`, `ActionMappedLocalSync`,
//!   `ActionMapGlobals` — local-variable / stack-frame restructuring
//!   (`coreaction.hh:848-901`), the S5 local-recovery plane.
//! * `ActionUnjustifiedParams`, `ActionInternalStorage`, the cast/typecast
//!   actions (`ActionSetCasts`, ...) — later type/prototype finalization.
//! * `ActionDeadCode`, `ActionConditionalConst`, `ActionSwitchNorm` — the
//!   dead-code / switch-normalization actions that also reach call-specs but
//!   belong to other stage items.
//!
//! W8 assembles `universalAction`; this file's leaf constructors plug into it
//! via [`ActionGroup::add_action`](crate::action::ActionGroup::add_action).
//!
//! # Boundaries (the `Funcdata` <-> call-spec/proto bridge is not in the merged tree)
//!
//! Every body in this file is gated on the **sub-function call-spec list**
//! (`Funcdata::qlst`, the C++ `vector<FuncCallSpecs *>`) and/or the function's
//! own recovered prototype (`Funcdata::funcp`) and output param-active
//! (`Funcdata::activeoutput`).  In the merged tree:
//!
//! * `Funcdata` has **no** `numCalls`/`getCallSpecs` accessors — the `qlst`
//!   field is boundary-noted out (`funcdata.rs` struct docs: "`activeoutput`,
//!   ... `qlst` are boundary-noted and omitted until their waves").
//! * `Funcdata::funcp` is the **placeholder** [`context::FuncProto`](crate::context)
//!   (an empty `struct FuncProto;`), *not* the real W6
//!   [`fspec::FuncProto`](crate::fspec) that the merged dependency added — the
//!   bridge that rewires `Funcdata` onto the real prototype object is a later
//!   wave and lives in `funcdata.rs`/`seams.rs`, which this item does not own.
//! * `Funcdata::getActiveOutput` / `initActiveOutput` / `clearActiveOutput`
//!   (the function-level output recovery) are likewise absent.
//!
//! The real [`FuncCallSpecs`](crate::fspec::FuncCallSpecs),
//! [`FuncProto`](crate::fspec::FuncProto), [`ProtoModel`](crate::fspec::ProtoModel),
//! [`ParamActive`](crate::fspec::ParamActive) types **do** exist in the merged
//! `fspec.rs`; what is missing is the `Funcdata` plumbing that hands them to an
//! action.  Following the established `coreaction_early` convention for an
//! action whose `apply` is a single call into an unrealized `Funcdata`
//! primitive, each body here:
//!
//! 1. transcribes the C++ `apply` structure verbatim **as commented pseudocode**
//!    (same iteration order, tie-breakers, and `count += 1` points), and
//! 2. routes the unrealized mutation through a `// STUB(W7/W8-funcdata)` note
//!    and returns `0` changes.
//!
//! Each boundary is reported in this item's `losses` so the owning wave can finish
//! the wiring by replaying the commented body against the real accessors.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};

use kuna_num::opcodes::OpCode;

use crate::action::{ruleflags, Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::funcdata::Funcdata;

#[cfg(test)]
fn exact_indirect_target_slot(
    data: &Funcdata,
    call_op: crate::context::OpId,
) -> Option<(Address, int4)> {
    indirect_target_slot(data, call_op).map(|(slot, size, _)| (slot, size))
}

/// Resolve only a literal memory slot feeding `CALLIND`.
///
/// SLEIGH may spell the dereference either as `LOAD(slot) -> CALLIND` or as an
/// unwritten memory Varnode directly in input 0, and x86's `call [slot]` as a
/// temporary its own instruction fills from the slot before heritage links it.
/// No other COPY chasing or pointer arithmetic is accepted here: those shapes
/// need type recovery and the later de-indirection restart contract.  This
/// early query exists for import veneers whose complete body is one exact
/// load+jump, and for calls through an import slot.
///
/// The flag says the slot was read through the call's own instruction
/// ([`crate::p4_calls::kuna_slotargs`]).
pub(super) fn indirect_target_slot(
    data: &Funcdata,
    call_op: crate::context::OpId,
) -> Option<(Address, int4, bool)> {
    let call = data.obank().get(call_op)?;
    if call.code() != OpCode::CPUI_CALLIND {
        return None;
    }
    let target = call.get_in(0)?;
    let target_vn = data.vbank().get(target)?;
    let Some(load_id) = target_vn.get_def() else {
        if target_vn.is_constant() || target_vn.is_written() {
            return None;
        }
        if target_vn.get_space().get_type() == kuna_base::space::spacetype::IPTR_INTERNAL {
            let slot = crate::kuna_msvcimportcall::loaded_slot(data, call_op, target_vn.get_addr().clone(), target_vn.get_size())?;
            return Some((slot, target_vn.get_size(), true));
        }
        return Some((target_vn.get_addr().clone(), target_vn.get_size(), false));
    };
    let load = data.obank().get(load_id)?;
    if load.code() != OpCode::CPUI_LOAD || load.get_out() != Some(target) {
        return None;
    }
    let space_id = data.vbank().get(load.get_in(0)?)?;
    let pointer = data.vbank().get(load.get_in(1)?)?;
    if !space_id.is_constant() || !pointer.is_constant() {
        return None;
    }
    let index = space_id.get_offset();
    let manager = data.get_arch().manage();
    if index >= manager.num_spaces() as u64 {
        return None;
    }
    let space = Rc::clone(manager.get_space(index as int4)?);
    let offset = space.wrap_offset(pointer.get_offset());
    Some((Address::new(space, offset), target_vn.get_size(), false))
}

// =============================================================================
// ActionPrototypeTypes (coreaction.hh:658, coreaction.cc:4843)
// =============================================================================

/// Set up the data-types of input/output forced Varnodes (C++
/// `ActionPrototypeTypes`, `coreaction.hh:658`).
///
/// Builds forced input/output Varnodes and extends them as appropriate, sets
/// types on output forced Varnodes, and initializes the output recovery process.
pub struct ActionPrototypeTypes {
    base: ActionBase,
}

impl ActionPrototypeTypes {
    /// Construct in group `g` (C++ `ActionPrototypeTypes::ActionPrototypeTypes`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionPrototypeTypes {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "prototypetypes", g),
        })
    }
}

impl Action for ActionPrototypeTypes {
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
        Some(Box::new(ActionPrototypeTypes { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        let evalfp = crate::kuna_callmechanisms::evaluation_model(data);
        if let Some(evalfp) = evalfp {
            if !data.get_func_proto().is_model_locked()
                && !data.get_func_proto().has_matching_model(&evalfp)
            {
                data.get_func_proto_mut().set_model(Some(evalfp));
            }
        }
        // (kuna) Establish the local-variable discovery window from the (now-set)
        // proto model's stack ranges.  C++ runs `localmap->resetLocalWindow()` at
        // `Funcdata` construction (via `funcp.setScope`, funcdata.cc:70), where the
        // default proto model is already attached; the merged tree defers the model
        // assignment to this action (the model only becomes available here), so the
        // window — `ScopeLocal`'s range tree, which `restructureVarnode`'s
        // `MapState::addRange` gates every stack hint against (varmap.cc:1409) — is
        // populated at the equivalent point in the schedule, before the first
        // `ActionRestructureVarnode`.  Without it the scope range tree is empty and
        // every gathered stack RangeHint is dropped, so no stack local is recovered.
        //
        // The sized-stack-Varnode typing boundary this used to be gated on is now
        // CLOSED: `ScopeLocal::restructureVarnode` clears the unlocked auto-recovered
        // stack Symbols at the head of every pass (`clearUnlockedCategory(-1)`,
        // funcdata_spacebase.rs / varmap.cc:1259), so the first-pass open-array hint
        // formed before `RuleStoreVarnode` folds the STORE into a sized stack COPY no
        // longer survives to compete with the scalar `Fixed int4` hint the converted
        // Varnode supplies on the next pass.  A scalar stack local now types as
        // `int4` (NOT a spurious `xunknown1 [N]` array — verified on condconst_conn)
        // and is named `vN` (`resolve_default_name`, coreaction.cc:3087).
        //
        // The downstream boundary that USED to hold this env-gated — the addr-tied
        // return-register COPY collapse — is now CLOSED too.  After typing,
        // condconst_conn is `v2(stack) = x; ...; v1(eax) = COPY(v2); return v1;`;
        // the C++ oracle emits the single `v1 = x; ... return v1;` because the eax
        // return-register COPY is IMPLIED, not merged: the eax register is written
        // by a single return-value COPY, so it is never a whole-function local and
        // C++ (`database.cc:1155` / `syncVarnodesWithSymbols`) leaves it un-tied.
        // `mark_output_storage_addr_tied` (coreaction_cleanup.rs) replicates that
        // structural rule — a single-COPY return register stays un-tied,
        // `baseExplicit` marks it IMPLIED, and the printer collapses the round-trip
        // to `return v2`.  With the collapse in place the window-reset is a strict
        // win, so it now runs UNCONDITIONALLY (matching C++ `funcp.setScope`'s
        // `resetLocalWindow` at funcdata.cc:70).
        data.reset_local_window();
        // funcp.hasThisPointer() -> prepareThisPointer(): STUB(W4) — the default
        // models in the recovery path have no `this` pointer.

        // Strip the indirect register from all RETURN ops (so the compiler's
        // return-address mechanism does not appear in the high-level output).
        let return_ops: Vec<crate::context::OpId> = data.obank().iter_code(OpCode::CPUI_RETURN).collect();
        for op in &return_ops {
            let in0 = match data.obank().get(*op).and_then(|o| o.get_in(0)) {
                Some(v) => v,
                None => continue,
            };
            let is_const = data.vbank().get(in0).map(|v| v.is_constant()).unwrap_or(false);
            if !is_const {
                let sz = data.vbank().get(in0).map(|v| v.get_size()).unwrap_or(1);
                let c = data.new_constant(sz, 0);
                let _ = data.op_set_input(*op, c, 0);
                self.base.count += 1;
            }
        }

        if data.get_func_proto().is_output_locked() {
            let (out_size, out_addr, out_type) = {
                let outparam = data.get_func_proto().get_output();
                (
                    outparam.get_size(),
                    outparam.get_address(),
                    outparam.get_type().cloned(),
                )
            };
            let is_void = out_type
                .as_ref()
                .map(|t| t.get_metatype() == crate::dtype::type_metatype::TYPE_VOID)
                .unwrap_or(true);
            if !is_void {
                let out_type = out_type.expect("non-void output has a type");
                for op in &return_ops {
                    let halt = data
                        .obank()
                        .get(*op)
                        .map(|o| o.is_dead() || o.get_halt_type() != 0)
                        .unwrap_or(true);
                    if halt {
                        continue;
                    }
                    let numin = data.obank().get(*op).map(|o| o.num_input()).unwrap_or(0);
                    let vn = data.new_varnode(out_size, &out_addr, None);
                    let _ = data.op_insert_input(*op, vn, numin);
                    data.vbank_mut()
                        .get_mut(vn)
                        .expect("prototypetypes: stale forced output")
                        .update_type_locked(Rc::clone(&out_type), true, true);
                    self.base.count += 1;
                }
            }
        } else {
            data.init_active_output();
            self.base.count += 1;
        }

        let stack = data.get_arch().manage().get_stack_space().cloned();
        if let Some(stack) = stack {
            if data.bblocks_get_size() > 0 {
                let top = data.bblocks_get_block(0);
                for i in 0..stack.num_spacebase() {
                    let full = stack.get_spacebase_full(i).expect("stack base register");
                    let narrow = stack.get_spacebase(i).expect("logical stack base register");
                    if full.size <= narrow.size {
                        continue;
                    }
                    let input = data.new_varnode(narrow.size as int4, &narrow.get_addr(), None);
                    let input = data.set_input_varnode(input).expect("stack base input");
                    let high_addr = if full.get_addr().is_big_endian() {
                        full.get_addr()
                    } else {
                        &full.get_addr() + i64::from(narrow.size)
                    };
                    let high = data.new_varnode((full.size - narrow.size) as int4, &high_addr, None);
                    let high = data.set_input_varnode(high).expect("physical stack upper input");
                    let op = data.new_op(2, data.bblocks_block_start(top));
                    data.new_varnode_out(full.size as int4, &full.get_addr(), op)
                        .expect("full stack base output");
                    data.op_set_opcode_code(op, OpCode::CPUI_PIECE);
                    data.op_set_input(op, high, 0).expect("physical stack upper bits");
                    data.op_set_input(op, input, 1).expect("logical stack address");
                    data.op_insert_begin(op, top);
                    self.base.count += 1;
                }
            }
        }

        // Force locked inputs to exist as Varnodes.  Needed so a big locked input
        // exists even when only part is used (SUBPIECE can then be built off it).
        if data.get_func_proto().is_input_locked() {
            let ptr_size = data.get_arch().manage().get_default_code_space()
                .filter(|s| s.is_truncated())
                .map(|s| s.get_addr_size() as int4);
            let topbl = if data.bblocks_get_size() > 0 {
                Some(data.bblocks_get_block(0))
            } else {
                None
            };
            let numparams = data.get_func_proto().num_params();
            for i in 0..numparams {
                let (psize, paddr, ptype) = {
                    let param = match data.get_func_proto().get_param(i) {
                        Some(p) => p,
                        None => continue,
                    };
                    (param.get_size(), param.get_address(), param.get_type().cloned())
                };
                // Varnode *vn = data.newVarnode(size,addr); vn = setInputVarnode(vn);
                let vn = data.new_varnode(psize, &paddr, None);
                let vn = match data.set_input_varnode(vn) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                {
                    let v = data
                        .vbank_mut()
                        .get_mut(vn)
                        .expect("prototypetypes: stale locked input");
                    v.set_locked_input();
                    // C++ binds the locked input Varnode's type via the W4 ScopeLocal
                    // parameter Symbol (read back by `ActionInferTypes::buildLocaltypes`'s
                    // type-locked SymbolEntry `getExactPiece` seed — a documented W4/W8
                    // boundary, LOSS-138).  That symbol-scope binding is not on the merged
                    // tree, so the param's declared type is set + locked on the forced
                    // input Varnode directly here: the same end state (a type-locked
                    // input Varnode carrying the parameter type), which `getLocalType`'s
                    // `isTypeLock()` arm then reads and `ActionInferTypes` propagates
                    // FROM (the type-plane seed for type-heavy functions).
                    if let Some(ptype) = ptype.as_ref() {
                        if ptype.get_metatype() == crate::dtype::type_metatype::TYPE_PTR
                            && Some(ptype.get_size()) == ptr_size
                        {
                            v.set_ptr_flow();
                        }
                        if ptype.get_metatype() != crate::dtype::type_metatype::TYPE_UNKNOWN {
                            v.update_type_locked(Rc::clone(ptype), true, true);
                        }
                    }
                }
                // extendInput(data, vn, param, topbl): build any assumed extension.
                if let (Some(topbl), Some(ptype)) = (topbl, ptype) {
                    extend_input(data, vn, &paddr, psize, &ptype, topbl);
                }
                self.base.count += 1;
            }
        }
        0
    }
}

/// Build an extension P-code op for a forced/locked input Varnode, if the
/// prototype model assumes one (C++ `ActionPrototypeTypes::extendInput`,
/// coreaction.cc:4824).
///
/// `assumedInputExtension` reports `COPY` (no extension), `PIECE` (extend per
/// the parameter type's metatype: INT → INT_SEXT, else INT_ZEXT), or a concrete
/// `INT_SEXT`/`INT_ZEXT`.  When an extension is wanted, a new op is inserted at
/// the top block writing the full-size container from `invn`.
fn extend_input(
    data: &mut Funcdata,
    invn: crate::context::VarnodeId,
    in_addr: &kuna_base::address::Address,
    in_size: int4,
    param_type: &Rc<crate::dtype::Datatype>,
    topbl: crate::context::BlockId,
) {
    use kuna_num::pcoderaw::VarnodeData;
    let mut vdata = VarnodeData::default();
    let (mut res, stated) = crate::kuna_narrowext::or_model(
        data.get_arch().narrow_ext.input,
        data.get_func_proto().model().input(),
        in_addr,
        in_size,
        Some(param_type),
        &mut vdata,
    );
    if res == OpCode::CPUI_COPY {
        return; // no extension
    }
    if res == OpCode::CPUI_PIECE {
        // Extend based on the parameter's metatype.
        res = if param_type.get_metatype() == crate::dtype::type_metatype::TYPE_INT {
            OpCode::CPUI_INT_SEXT
        } else {
            OpCode::CPUI_INT_ZEXT
        };
    }
    let ext_addr = vdata.get_addr();
    let ext_size = vdata.size as int4;
    let start = data.bblocks_block_start(topbl);
    let op = data.new_op(1, start);
    let _ = data.new_varnode_out(ext_size, &ext_addr, op);
    data.op_set_opcode_code(op, res);
    let _ = data.op_set_input(op, invn, 0);
    data.op_insert_begin(op, topbl);
    if stated {
        crate::kuna_narrowext::mark(data, op);
    }
}

// =============================================================================
// ActionDefaultParams (coreaction.hh:674, coreaction.cc:2369)
// =============================================================================

/// Find a prototype for each sub-function (C++ `ActionDefaultParams`,
/// `coreaction.hh:674`).
///
/// Loads prototype information for each sub-function if it exists, selects a
/// default otherwise, and injects `uponreturn` p-code where the model specifies.
pub struct ActionDefaultParams {
    base: ActionBase,
}

impl ActionDefaultParams {
    /// Construct in group `g` (C++ `ActionDefaultParams::ActionDefaultParams`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionDefaultParams {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "defaultparams", g),
        })
    }
}

impl Action for ActionDefaultParams {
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
        Some(Box::new(ActionDefaultParams { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:2369 — ActionDefaultParams::apply: give every
        // sub-function call a prototype model (the callee's if known, else the
        // evaluation/default model).
        //   evalfp = getArch()->evalfp_called ?: getArch()->defaultfp;
        let evalfp = match data.get_arch().eval_fp_called().cloned() {
            Some(m) => m,
            // No default model registered (hand-built fixture): nothing to set.
            None => return 0,
        };
        let void_ty = match data.get_arch().types().map(|t| t.get_type_void()) {
            Some(Ok(t)) => t,
            _ => return 0,
        };
        // Clone the arch handle (Rc bump) so the callee-proto query/build below can
        // borrow the architecture's declared-callee map / type factory / space
        // manager while `data`'s call specs are mutated.
        let arch = data.get_arch().clone();
        let witness_tables = crate::kuna_valuewitness::tables(&arch);
        let mut ordered: Option<Vec<crate::context::OpId>> = None;
        let size = data.num_calls();
        for i in 0..size {
            // (kuna `gottailcall`) A PLT stub's own tail call to the export the
            // image binds it to is a call to that function, and takes its
            // whole prototype where that is proven: its arguments are the
            // stub's, which nothing else states. The stub, a pure thunk,
            // takes the same prototype as its own. An unproven one is left to
            // recovery and warned about (`note_unproven`). This holds however the
            // call got its prototype: flow already gave one to a call whose
            // callee's symbol carries a locked prototype (an `--assert
            // prototype` at the export, `FlowInfo::build_call_specs`), and the
            // call keeps it; only a call without one is given it below.
            let bound_tail = match crate::kuna_gottailcall::bound_tail_pieces(data, i).and_then(|pieces| {
                if let Some(export) = &pieces {
                    crate::kuna_gottailcall::take_export_prototype(data, i, &export.pieces)?;
                }
                Ok(pieces)
            }) {
                Ok(bound) => bound.map(|bound| {
                    data.get_call_specs_mut(i).set_bound_tail_doubt(bound.doubt);
                    bound.pieces
                }),
                Err(why) => {
                    data.get_call_specs_mut(i).set_bound_tail_doubt(Some(why));
                    None
                }
            };
            if !data.get_call_specs(i).proto().has_model() {
                // C++ `coreaction.cc:2382-2390`.
                // The callee's locked `FuncProto` is re-built here from the source-
                // declared prototype pieces parked on its global FunctionSymbol by
                // `Architecture::set_function_prototype_pieces` (the kuna stand-in for
                // the C++ callee `Funcdata`'s lazily-built `FuncProto`).
                let has_funcdata = data.get_call_specs(i).has_funcdata() || bound_tail.is_some();
                let indirect_slot = if has_funcdata {
                    None
                } else {
                    let op = data.get_call_specs(i).get_op();
                    indirect_target_slot(data, op).and_then(|(slot, size, own)| {
                        let usepoint = data
                            .obank()
                            .get(op)
                            .map(|call| call.get_addr().clone())
                            .unwrap_or_default();
                        arch.query_indirect_slot_type(&slot, size, &usepoint)
                            .map(|slot_type| (slot, slot_type, own))
                    })
                };
                let slot_proto = match &indirect_slot {
                    Some((_, crate::context::IndirectSlotType::Prototype(proto), false)) => {
                        Some(Rc::clone(proto))
                    }
                    _ => None,
                };
                // (kuna `valuewitness`) A call through a Swift value witness
                // table slot takes the slot's prototype, locked, now rather than
                // in type recovery. See `kuna_valuewitness::call_prototype`.
                let witness_proto = match (&slot_proto, &witness_tables, has_funcdata) {
                    (None, Some(tables), false) => {
                        let ops = ordered.get_or_insert_with(|| crate::kuna_valuewitness::ordered_ops(data));
                        crate::kuna_valuewitness::call_prototype(data, data.get_call_specs(i).get_op(), ops, tables)
                    }
                    _ => None,
                };
                let locks_inputs = witness_proto.is_some();
                let slot_proto = slot_proto.or(witness_proto);
                let own_slot = matches!(indirect_slot, Some((_, crate::context::IndirectSlotType::FunctionCode, true)));
                let pieces_entry = if has_funcdata {
                    Some(data.get_call_specs(i).get_entry_address().clone())
                } else {
                    match &indirect_slot {
                        Some((slot, crate::context::IndirectSlotType::FunctionCode, _)) => {
                            Some(slot.clone())
                        }
                        _ => None,
                    }
                };
                let (callee_pieces, callee_model, bound_model) = if let Some(entry) = pieces_entry {
                    // (kuna, Phase 3) A host-declared prototype model rides the
                    // locked pieces (ghidra-mode `<prototype model=…>`); `None`
                    // on the standalone path, keeping the default-model seed.
                    let pieces = arch.callee_proto_pieces(&entry);
                    // (kuna) An ELF code import's GOT slot is the import, as
                    // its PLT stub is, and takes the whole declaration.
                    let input_only = own_slot && !arch.loader_call_imports.contains(&entry);
                    (
                        if input_only { pieces.map(crate::p4_calls::kuna_slotargs::input_only) } else { pieces },
                        arch.callee_proto_model(&entry),
                        arch.bound_proto_model(&entry),
                    )
                } else {
                    (None, None, None)
                };
                // (kuna `gottailcall`) A PLT stub's own tail call takes the whole
                // proven prototype of the export it is bound to.
                let callee_pieces = bound_tail.or(callee_pieces);
                // (kuna) An *output-only* callee pieces (no declared inputs / void
                // outtype, but a custom locked output) is what the console
                // `map return <addr>` parks: in C++ `map return` locks only the
                // callee's output, leaving its inputs to be recovered by the model.
                // Detect that here so the input recovery stays default-model-driven
                // (set_internal) while the custom locked output is applied verbatim
                // — distinct from a full `parse line` prototype, which input-locks.
                let custom_output_only = match &callee_pieces {
                    Some(pieces) => {
                        let out_only = pieces.intypes.is_empty()
                            && pieces.outtype.is_none()
                            && pieces.output_storage.is_some();
                        if out_only { pieces.output_storage.clone() } else { None }
                    }
                    None => None,
                };
                let callee_proto = if slot_proto.is_some() {
                    slot_proto
                } else if custom_output_only.is_some() {
                    None
                } else {
                    // The host-declared model wins over defaultfp when present
                    // (Phase 3); a storage assignment that fails falls back to
                    // the default-model recovery for this call site.
                    callee_pieces.and_then(|pieces| {
                        let seed = |pieces: &_, model| crate::p4_calls::kuna_slotdeindirect::seed(data, i, pieces, model);
                        let mut fp = seed(&pieces, callee_model.clone())?;
                        let op = data.get_call_specs(i).get_op();
                        if has_funcdata && arch.is_stated_entry(data.get_call_specs(i).get_entry_address()) {
                            fp = crate::p4_calls::kuna_statedcall::at_call(data, i, &pieces, fp, |p| seed(p, callee_model))?;
                        }
                        (!own_slot || crate::p4_calls::kuna_slotargs::backed(data, op, &fp)).then(|| Rc::new(fp))
                    })
                };
                let fast_model = data.get_call_specs(i).is_fast_call().then(|| arch.fast_call_fp.clone()).flatten();
                match callee_proto {
                    Some(calleeproto) => {
                        let model = crate::kuna_armfloatreturn::helper_model(&arch, data.get_call_specs(i).get_name())
                            .or_else(|| fast_model.clone())
                            .unwrap_or_else(|| evalfp.clone());
                        data.get_call_specs_mut(i).proto_mut().copy(&calleeproto);
                        let fc = data.get_call_specs(i);
                        if !fc.proto().is_model_locked() && !fc.proto().has_matching_model(&model) {
                            data.get_call_specs_mut(i).proto_mut().set_model(Some(model));
                        }
                        if locks_inputs {
                            data.get_call_specs_mut(i).proto_mut().set_input_lock(true);
                        }
                    }
                    None => {
                        // No source-declared callee prototype (a symbol with no
                        // Funcdata): set the default-model internal proto.  The
                        // register-parameter datatests resolve here.  (kuna) A
                        // throwing Swift call, or a callee the analysis tier
                        // bound to a model without a signature, has its
                        // arguments recovered under that model.
                        let virtual_model = crate::kuna_calleereginputs::virtual_call(data, data.get_call_specs(i).get_op());
                        let model = crate::kuna_armfloatreturn::helper_model(&arch, data.get_call_specs(i).get_name())
                            .or_else(|| fast_model.clone())
                            .or_else(|| crate::kuna_swiftcall::throwing_call(data, data.get_call_specs(i).get_op()))
                            .or(bound_model)
                            .or_else(|| crate::kuna_swiftcall::indirect_call(data, data.get_call_specs(i).get_op()))
                            .or_else(|| virtual_model.clone())
                            .or_else(|| data.get_call_specs(i).callee_reg_model().cloned())
                            .unwrap_or_else(|| evalfp.clone());
                        if virtual_model.as_ref().is_some_and(|v| Rc::ptr_eq(v, &model)) {
                            data.get_call_specs_mut(i).set_callee_reg_model(virtual_model);
                        }
                        data.get_call_specs_mut(i).proto_mut().set_internal(model, void_ty.clone());
                        // (kuna) A console `map return <addr>`-only callee: keep the
                        // model-driven input recovery just established, but lock the
                        // custom return storage on top (the C++ `map return` locks
                        // only the output).  This sets the typed output Varnode at
                        // the (possibly stack-relative) return address and the output
                        // lock, so `ActionFuncLink::funcLinkOutput` flags
                        // `setStackOutputLock` and `Heritage::tryOutputStackGuard`
                        // materializes the caller-perspective output.
                        if let Some(out_piece) = custom_output_only.as_ref() {
                            let fc = data.get_call_specs_mut(i);
                            fc.proto_mut().set_output(out_piece);
                            fc.proto_mut().set_output_lock(true);
                        }
                    }
                }
                crate::p4_calls::kuna_slotdeindirect::note_backing(data, i);
                // C++ `fc->copy(otherfunc->getFuncProto())` carries the callee's
                // own extrapop, which `option extrapop <n> <name>` may have set.
                if has_funcdata {
                    if let Some(expop) = arch.query_function_extra_pop(data.get_call_specs(i).get_entry_address()) {
                        arch.apply_function_extra_pop(data.get_call_specs_mut(i).proto_mut(), expop);
                    }
                }
            } else if arch.callee_proto_model(data.get_call_specs(i).get_entry_address()).is_some() {
                let evidence = crate::p4_calls::kuna_calleepurge::PopEvidence::of_call(data.get_call_specs(i));
                crate::p4_calls::kuna_calleeprotostack::resolve_declared_extra_pop(
                    data.get_call_specs_mut(i).proto_mut(),
                    evidence,
                    true,
                );
            }
            if let Err(error) = crate::kuna_callmechanisms::apply_return(data, i) {
                data.kuna_call_mechanisms.failure = Some(error.to_string());
                return 0;
            }
        }
        // (kuna) `calleeprotostack`: a pop callee evidence gave a declared
        // callee stays only where every pop in the function is then exact.
        crate::p4_calls::kuna_calleeprotostack::settle_declared_pops(data);
        // (kuna) `msvcbyval`: size an MSVC `__cdecl` import's by-value class at
        // each call, now that every call's pop is known.  See
        // [`crate::p4_calls::kuna_msvcbyval`].
        crate::p4_calls::kuna_msvcbyval::size_slots(data);
        0
    }
}

// =============================================================================
// ActionExtraPopSetup (coreaction.hh:691, coreaction.cc:1452)
// =============================================================================

/// Define the stack-pointer relationship before/after sub-function calls (C++
/// `ActionExtraPopSetup`, `coreaction.hh:691`).
///
/// Inserts a p-code relationship (`INT_ADD` if the *extrapop* is known,
/// `INDIRECT` otherwise) between the stack pointer entering and leaving each
/// sub-function call.
pub struct ActionExtraPopSetup {
    base: ActionBase,
    /// The stack space to analyze (C++ `AddrSpace *stackspace`); the space
    /// *index* in the architecture's manager, or `None` for the C++ null
    /// `(AddrSpace *)0` ("no stack to speak of").
    stackspace: Option<i32>,
}

impl ActionExtraPopSetup {
    /// Construct in group `g` with stack space `ss` (C++
    /// `ActionExtraPopSetup::ActionExtraPopSetup(g, ss)`).  `ss` is the stack
    /// space index, or `None` for the C++ null pointer.
    pub fn boxed(g: impl Into<String>, ss: Option<i32>) -> Box<dyn Action> {
        Box::new(ActionExtraPopSetup {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "extrapopsetup", g),
            stackspace: ss,
        })
    }
}

impl Action for ActionExtraPopSetup {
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
        // C++ clone re-passes `stackspace` (coreaction.hh:697).
        Some(Box::new(ActionExtraPopSetup {
            base: self.base.clone(),
            stackspace: self.stackspace,
        }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        use crate::fspec::EXTRAPOP_UNKNOWN;
        use kuna_base::address::Address;

        // C++ coreaction.cc:1452-1482 — ActionExtraPopSetup::apply, transcribed
        // verbatim.  L0 of the RSP keystone: insert the per-call spacebase
        // relationship (INT_ADD if the extrapop is known, INDIRECT otherwise) so
        // the stack-pointer flow across each sub-function call is modeled.

        let stackspace_index = match self.stackspace {
            Some(i) => i,
            None => return 0,
        };
        let stackspace = match data.get_arch().manage().get_space(stackspace_index) {
            Some(s) => Rc::clone(s),
            None => return 0,
        };
        let point = match stackspace.get_spacebase(0) {
            Ok(p) => p,
            Err(_) => return 0,
        };
        let point_space = match point.space.clone() {
            Some(s) => s,
            None => return 0,
        };
        let sb_addr = Address::new(point_space, point.offset);
        let sb_size = point.size as int4;

        // (kuna) See [`crate::p4_calls::kuna_hostpop`].
        crate::p4_calls::kuna_hostpop::settle_all(data);
        let exact = crate::p4_calls::kuna_calleepurge::every_pop_settled(data);
        let proven = crate::p4_calls::kuna_calleepurge::every_pop_proven(data);
        let defer = crate::p4_calls::kuna_declaredpop::allowed(data, proven);
        // (kuna) See [`crate::p4_calls::kuna_delphiregister`].
        crate::p4_calls::kuna_delphiregister::settle_pops(data, &sb_addr);
        for i in 0..data.num_calls() {
            let mut extrapop = data.get_call_specs(i).get_extra_pop();
            if extrapop == EXTRAPOP_UNKNOWN && data.get_arch().delphi_register {
                extrapop = data.get_call_specs(i).get_effective_extra_pop();
            }
            if extrapop == EXTRAPOP_UNKNOWN && exact {
                // (kuna) A pop the callee's own returns prove; see
                // [`crate::p4_calls::kuna_calleepurge`].
                if let Some(ep) = crate::p4_calls::kuna_calleepurge::PopEvidence::of_call(data.get_call_specs(i)).extra_pop() {
                    data.get_call_specs_mut(i).proto_mut().set_extra_pop(ep);
                    extrapop = ep;
                }
            }
            if extrapop == 0 {
                continue;
            }
            // (kuna) See [`crate::p4_calls::kuna_declaredpop`] and
            // [`crate::p4_calls::kuna_hostpop`].
            if crate::p4_calls::kuna_declaredpop::deferred(data, i, defer)
                || crate::p4_calls::kuna_hostpop::unconfirmed(data.get_call_specs(i))
            {
                extrapop = EXTRAPOP_UNKNOWN;
            }
            let fc_op = data.get_call_specs(i).get_op();
            let fc_op_addr = match data.obank().get(fc_op) {
                Some(o) => o.get_addr().clone(),
                None => continue,
            };
            let op = data.new_op(2, fc_op_addr);
            if data.new_varnode_out(sb_size, &sb_addr, op).is_err() {
                continue;
            }
            let in0 = data.new_varnode(sb_size, &sb_addr, None);
            let _ = data.op_set_input(op, in0, 0);
            if extrapop != EXTRAPOP_UNKNOWN {
                // We know exactly how stack pointer is changed.
                data.get_call_specs_mut(i).set_effective_extra_pop(extrapop);
                data.op_set_opcode_code(op, OpCode::CPUI_INT_ADD);
                // C++ widens `int4 fc->getExtraPop()` to the `uintb` parameter,
                // i.e. signed widening (sign-extend through i64); `bare as` is the
                // faithful reproduction of that conversion.
                let in1 = data.new_constant(sb_size, extrapop as i64 as uintb);
                let _ = data.op_set_input(op, in1, 1);
                //   data.opInsertAfter(op,fc->getOp());
                data.op_insert_after(op, fc_op);
            } else {
                // We don't know exactly, so we create INDIRECT.
                //   data.opSetOpcode(op,CPUI_INDIRECT);
                data.op_set_opcode_code(op, OpCode::CPUI_INDIRECT);
                //   data.opSetInput(op,data.newVarnodeIop(fc->getOp()),1);
                let in1 = data.new_varnode_iop(fc_op);
                let _ = data.op_set_input(op, in1, 1);
                //   data.opInsertBefore(op,fc->getOp());
                data.op_insert_before(op, fc_op);
            }
        }
        // return 0;
        0
    }
}

// =============================================================================
// ActionFuncLink (coreaction.hh:707, coreaction.cc:1619)
// =============================================================================

/// Prepare for data-flow analysis of function parameters (C++
/// `ActionFuncLink`, `coreaction.hh:707`).
///
/// For each sub-function, inserts Varnodes matching known parameters (locked
/// prototypes) or prepares the parameter-recovery process (unknown prototypes),
/// and sets up output recovery.
pub struct ActionFuncLink {
    base: ActionBase,
}

impl ActionFuncLink {
    /// Construct in group `g` (C++ `ActionFuncLink::ActionFuncLink`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionFuncLink {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "funclink", g),
        })
    }

    /// Set up the parameter analysis for a single sub-function call (C++
    /// `ActionFuncLink::funcLinkInput`, `coreaction.cc:1490`).
    ///
    /// For an unlocked or varargs prototype, turn on active-input recovery.  For a
    /// locked prototype, register a trial per declared parameter and insert a stub
    /// input Varnode (register params).  The stack-relative (`opStackLoad`),
    /// JOIN-reassembly, and spacebase-placeholder branches are W4 (`opStackLoad` /
    /// `findJoin` are not on the W3 Funcdata) — recorded as a loss; they are not
    /// reached by the register-parameter call-rendering datatests.
    fn func_link_input(idx: int4, data: &mut Funcdata) {
        use kuna_base::address::Address;
        let inputlocked = data.get_call_specs(idx).proto().is_input_locked();
        let varargs = data.get_call_specs(idx).is_dotdotdot();
        // AddrSpace *spacebase = fc->getSpacebase(); // non-zero => stackplaceholder
        let mut spacebase = data.get_call_specs(idx).proto().get_spacebase().cloned();

        if !inputlocked || varargs {
            // NEXT-LOCUS (Local cross #2, BLOCKED): the undeclared callee `retval`
            // takes the unlocked active-input recovery path here.  rust keeps a live
            // RDI input on the `call fretval` (`call fretval(RDI)`), where C++ prunes
            // it to a zero-arg `call fretval()`.  The divergence is upstream of
            // rendering: at the prior `call fothercall` rust materialises an INDIRECT
            // `RDI = RDI [](free)` (a killedbycall indirect-creation) that keeps RDI
            // live across the call, so the active-input trial for `retval`'s RDI is
            // never killed; C++'s `killedbycall` effect drops RDI so no live trial
            // exists.  rust also recovers an 8-byte RAX return (`xunknown8 v1` +
            // `SUB84`/`(int4)` truncation) where C++ recovers the 4-byte EAX
            // (`int4 v1`).  Both stem from the call-effect / return-storage trial
            // scoring: FIX STUB is the `killedbycall` indirect-creation suppression
            // for `othercall` (so RDI is not regenerated) plus the return-trial
            // size pruning (RAX vs EAX) in the active-param recovery
            // (`ActionActiveParam`/`checkInputTrialUse` + `ParamActive` return
            // scoring) — the W4 killedbycall cluster (cf. `rport/w10-killedbycall`).
            data.get_call_specs_mut(idx).init_active_input();
            crate::p6_variables::kuna_joinedparams::link_call(data, idx);
        }
        // Locked-prototype branch (coreaction.cc:1500-1554): register a trial and
        // insert a stub input Varnode per declared parameter.  The stack-relative
        // (`opStackLoad`) and JOIN-reassembly arms are W4 boundaries (skipped below);
        // the plain register-parameter insertion is transcribed.
        if inputlocked {
            let op = data.get_call_specs(idx).get_op();
            let numparam = data.get_call_specs(idx).proto().num_params();
            // bool setplaceholder = varargs;
            let mut setplaceholder = varargs;
            for i in 0..numparam {
                let (paddr, psize) = {
                    let fc = data.get_call_specs(idx);
                    let p = fc.proto().get_param(i).expect("funcLinkInput: param index");
                    (p.get_address().clone(), p.get_size())
                };
                data.get_call_specs_mut(idx).get_active_input().register_trial(&paddr, psize);
                data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i).mark_active();
                if varargs {
                    data.get_call_specs_mut(idx)
                        .get_active_input()
                        .get_trial_mut(i)
                        .set_fixed_position(i);
                }
                let spc = match paddr.get_space() {
                    Some(s) => s.clone(),
                    None => continue,
                };
                let off = paddr.get_offset();
                if spc.get_type() == kuna_base::space::spacetype::IPTR_SPACEBASE {
                    // Param is stack relative: build the LOAD and insert it, marking
                    // the first as the spacebase placeholder (so the explicit tail
                    // createPlaceholder is unnecessary for a locked stack param).
                    let loadval = match data.op_stack_load(
                        &spc,
                        off,
                        psize as kuna_base::types::uint4,
                        op,
                        None,
                        false,
                    ) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    let nin = data.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
                    let _ = data.op_insert_input(op, loadval, nin);
                    if !setplaceholder {
                        setplaceholder = true;
                        if let Some(v) = data.vbank_mut().get_mut(loadval) {
                            v.set_spacebase_placeholder();
                        }
                        // With a locked stack parameter we don't need a placeholder.
                        spacebase = None;
                    }
                    continue;
                }
                if spc.get_type() == kuna_base::space::spacetype::IPTR_JOIN {
                    // JOIN-split locked parameter (coreaction.cc:1524-1550): a
                    // struct-by-value argument whose storage joins a stack piece and
                    // a register piece.  When one end of the join is a stack
                    // (IPTR_SPACEBASE) piece, materialize the stack half with a LOAD,
                    // the register remainder with a plain Varnode, concatenate them
                    // via CPUI_PIECE into a fresh UNIQUE output, and pass that as the
                    // argument.  (A join with no stack piece falls through to the
                    // plain insert below.)
                    let manager = data.get_arch().manage.clone();
                    if let Ok(join) = manager.find_join(off) {
                        let npieces = join.num_pieces();
                        // index = which end of the join is the stack piece (0 or last)
                        let mut index: i32 = -1;
                        if join.get_piece(0).space.as_ref().map(|s| s.get_type())
                            == Some(kuna_base::space::spacetype::IPTR_SPACEBASE)
                        {
                            index = 0;
                        } else if join
                            .get_piece(npieces - 1)
                            .space
                            .as_ref()
                            .map(|s| s.get_type())
                            == Some(kuna_base::space::spacetype::IPTR_SPACEBASE)
                        {
                            index = npieces - 1;
                        }
                        if index >= 0 {
                            // const VarnodeData &stack(join->getPiece(index));
                            let stack = join.get_piece(index).clone();
                            // const VarnodeData &remain(stripJoinPiece(join, index));
                            if let Ok(remain) = manager.strip_join_piece(&join, index) {
                                let stack_space = match stack.space.clone() {
                                    Some(s) => s,
                                    None => continue,
                                };
                                let remain_space = match remain.space.clone() {
                                    Some(s) => s,
                                    None => continue,
                                };
                                // loadval = opStackLoad(stack.space,stack.offset,stack.size,op,0,false)
                                let loadval = match data.op_stack_load(
                                    &stack_space,
                                    stack.offset,
                                    stack.size,
                                    op,
                                    None,
                                    false,
                                ) {
                                    Ok(v) => v,
                                    Err(_) => continue,
                                };
                                // remainval = newVarnode(remain.size, remain.space, remain.offset)
                                let remain_addr =
                                    Address::new(remain_space, remain.offset);
                                let remainval =
                                    data.new_varnode(remain.size as int4, &remain_addr, None);
                                // concatOp = newOp(2,op->getAddr()); opSetOpcode(CPUI_PIECE)
                                let op_addr = data
                                    .obank()
                                    .get(op)
                                    .expect("funcLinkInput: stale call op")
                                    .get_addr()
                                    .clone();
                                let concat_op = data.new_op(2, op_addr);
                                data.op_set_opcode_code(
                                    concat_op,
                                    kuna_num::opcodes::OpCode::CPUI_PIECE,
                                );
                                // index==0 ? (load,remain) : (remain,load)
                                if index == 0 {
                                    let _ = data.op_set_input(concat_op, loadval, 0);
                                    let _ = data.op_set_input(concat_op, remainval, 1);
                                } else {
                                    let _ = data.op_set_input(concat_op, remainval, 0);
                                    let _ = data.op_set_input(concat_op, loadval, 1);
                                }
                                // outvn = newUniqueOut(sz, concatOp)
                                let outvn = match data.new_unique_out(psize, concat_op) {
                                    Ok(v) => v,
                                    Err(_) => continue,
                                };
                                // opInsertBefore(concatOp, op)
                                data.op_insert_before(concat_op, op);
                                // opInsertInput(op, outvn, op->numInput())
                                let nin =
                                    data.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
                                let _ = data.op_insert_input(op, outvn, nin);
                                continue;
                            }
                        }
                    }
                }
                // Plain register parameter: insert a fresh input Varnode at the end.
                let pvn = data.new_varnode(psize, &paddr, None);
                let nin = data.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
                let _ = data.op_insert_input(op, pvn, nin);
            }
        }
        if data.get_arch().arm_float_args && inputlocked && !varargs {
            let call = data.get_call_specs(idx);
            let resolved_format = data
                .obank()
                .get(call.get_op())
                .is_some_and(|op| data.get_override().is_format_call(op.get_addr()));
            let registers_only = (0..call.proto().num_params()).all(|i| {
                call.proto().get_param(i).is_some_and(|p| {
                    p.get_address().get_space().is_some_and(|s| {
                        s.get_type() == kuna_base::space::spacetype::IPTR_PROCESSOR
                    })
                })
            });
            if resolved_format && registers_only {
                spacebase = None;
            }
        }
        if let Some(sb) = spacebase {
            // create_placeholder needs `&mut FuncCallSpecs` + `&mut Funcdata`;
            // splice the spec out and put it back at the same index (no cross-call
            // lookup happens in funcLinkInput, so the index-stable take is safe).
            let mut fc = data.replace_call_specs(idx);
            let _ = fc.create_placeholder(data, &sb);
            data.restore_call_specs_at(idx, fc);
        }
    }

    /// Set up the return-value recovery for a single sub-function call (C++
    /// `ActionFuncLink::funcLinkOutput`, `coreaction.cc:1565`).
    ///
    /// Drop any override output Varnode; for a locked non-void output build the
    /// output (+ extension op); for an unlocked output, turn on active-output
    /// recovery.  The locked-output build (stack output lock / extension op) is
    /// the type-system path — the common datatest path is the unlocked branch.
    fn func_link_output(idx: int4, data: &mut Funcdata) {
        let callop = data.get_call_specs(idx).get_op();
        // CALL ops are expected to have no output; an override may have produced
        // one — remove it (the IPTR_INTERNAL error case is the override-unique boundary).
        if data.obank().get(callop).and_then(|o| o.get_out()).is_some() {
            data.op_unset_output(callop);
        }
        if let Err(error) = crate::p4_calls::kuna_registerslots::apply_return(data, idx) {
            data.kuna_call_mechanisms.failure = Some(error.to_string());
            return;
        }
        if data.get_call_specs(idx).proto().is_output_locked() {
            // C++ coreaction.cc:1582-1613 — locked-output build.  Materialize the
            // typed output Varnode at the locked output address, and (when the
            // prototype model assumes the small output is sign/zero/piece-extended
            // to a full register) insert the post-call extension op.
            use kuna_num::pcoderaw::VarnodeData;
            let outparam = data.get_call_specs(idx).proto().get_output();
            // A locked output always carries a type, but guard defensively (None is the C++ null).
            let outtype = match outparam.get_type() {
                Some(t) => Rc::clone(t),
                None => return,
            };
            let metatype = outtype.get_metatype();
            if metatype != crate::dtype::type_metatype::TYPE_VOID {
                let sz = outparam.get_size();
                let addr = outparam.get_address();
                if metatype == crate::dtype::type_metatype::TYPE_BOOL && data.is_type_recovery_on()
                {
                    data.op_mark_calculated_bool(callop);
                }
                // Stack-relative output: defer the Varnode until stack heritage.
                let is_spacebase = addr
                    .get_space()
                    .map(|s| s.get_type() == kuna_base::space::spacetype::IPTR_SPACEBASE)
                    .unwrap_or(false);
                if is_spacebase {
                    data.get_call_specs_mut(idx).set_stack_output_lock(true);
                    return;
                }
                let _ = data.new_varnode_out(sz, &addr, callop);
                let mut vdata = VarnodeData::default();
                let (mut res, stated) = crate::kuna_narrowext::or_model(
                    data.get_arch().narrow_ext.output,
                    data.get_call_specs(idx).proto().model().output(),
                    &addr,
                    sz,
                    Some(&outtype),
                    &mut vdata,
                );
                if res == OpCode::CPUI_PIECE {
                    // Pick an extension based on type.
                    res = if metatype == crate::dtype::type_metatype::TYPE_INT {
                        OpCode::CPUI_INT_SEXT
                    } else {
                        OpCode::CPUI_INT_ZEXT
                    };
                }
                if res != OpCode::CPUI_COPY {
                    // The (small-size) output is extended to a full register;
                    // create the extension op immediately after the call.
                    let pc = data.obank().get(callop).map(|o| o.get_addr().clone()).unwrap();
                    let op = data.new_op(1, pc);
                    let ext_addr = vdata.get_addr();
                    let ext_size = vdata.size as int4;
                    let _ = data.new_varnode_out(ext_size, &ext_addr, op);
                    let invn = data.new_varnode(sz, &addr, None);
                    let _ = data.op_set_input(op, invn, 0);
                    data.op_set_opcode_code(op, res);
                    data.op_insert_after(op, callop);
                    if stated {
                        crate::kuna_narrowext::mark(data, op);
                    }
                }
            }
        } else {
            // C++ `fc->initActiveOutput()` begins gathering the call's return value.
            // The killed-by-call output range is now guarded by an INDIRECT *creation*
            // marker in `Heritage::guardCalls`, whose output Varnode the downstream
            // ActionActiveReturn (collectOutputTrialVarnodes/buildOutputFromTrials)
            // promotes to the CALL's output — so the recovered return register flows
            // to `w0 = call ...` instead of leaving a free read.
            data.get_call_specs_mut(idx).init_active_output();
        }
    }
}

impl Action for ActionFuncLink {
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
        Some(Box::new(ActionFuncLink { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1619 — ActionFuncLink::apply: per sub-function, set up
        // input + output recovery.
        let size = data.num_calls();
        for i in 0..size {
            ActionFuncLink::func_link_input(i, data);
            ActionFuncLink::func_link_output(i, data);
        }
        crate::p4_calls::kuna_calleereadarg::record_variadic_setups(data);
        let stores = crate::p4_calls::kuna_stackargstores::read(data);
        data.kuna_set_stack_arg_stores(stores);
        crate::p4_calls::kuna_passthrough::claim_untouched_registers(data);
        for i in 0..size {
            crate::kuna_armfloatargs::link_call_inputs(data, i);
        }
        crate::p4_calls::kuna_voidret::plant(data);
        crate::kuna_retcallhalf::plant(data);
        crate::kuna_floatreg::note_float_pairs(data);
        crate::p4_calls::kuna_vfpcorepair::note_moves(data);
        0
    }
}

// =============================================================================
// ActionFuncLinkOutOnly (coreaction.hh:728, coreaction.cc:1632)
// =============================================================================

/// Prepare for data-flow analysis when parameter recovery isn't required (C++
/// `ActionFuncLinkOutOnly`, `coreaction.hh:728`).
///
/// Runs only `ActionFuncLink::funcLinkOutput` per sub-function (sets up
/// potential outputs but not inputs), so local uses of output registers are not
/// mis-heritaged when the `protorecovery` group is disabled.
pub struct ActionFuncLinkOutOnly {
    base: ActionBase,
}

impl ActionFuncLinkOutOnly {
    /// Construct in group `g` (C++
    /// `ActionFuncLinkOutOnly::ActionFuncLinkOutOnly`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionFuncLinkOutOnly {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "funclink_outonly", g),
        })
    }
}

impl Action for ActionFuncLinkOutOnly {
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
        Some(Box::new(ActionFuncLinkOutOnly { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1632 — ActionFuncLinkOutOnly::apply: only the output
        // recovery per sub-function (the `protorecovery` group is disabled, so
        // inputs are not gathered).
        let size = data.num_calls();
        for i in 0..size {
            ActionFuncLink::func_link_output(i, data);
        }
        0
    }
}

// =============================================================================
// ActionParamDouble (coreaction.hh:745, coreaction.cc:1641)
// =============================================================================

/// Deal with situations that look like double-precision parameters (C++
/// `ActionParamDouble`, `coreaction.hh:745`).
///
/// Splits/joins `CONCAT`/`SUBPIECE` artifacts so that locked double-precision
/// parameters get their hi/lo pieces correctly labeled and grouped.
pub struct ActionParamDouble {
    base: ActionBase,
}

impl ActionParamDouble {
    /// Construct in group `g` (C++ `ActionParamDouble::ActionParamDouble`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionParamDouble { base: ActionBase::new(0, "paramdouble", g) })
    }
}

impl Action for ActionParamDouble {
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
        Some(Box::new(ActionParamDouble { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // (kuna) `varargstale`: both arms below, for the variadic tail of a
        // locked call in a function whose every pop is exact.
        self.base.count += crate::p4_calls::kuna_varargstale::split_tail_pieces(data);
        self.base.count += crate::p4_calls::kuna_varargstale::join_tail_halves(data);
        // (kuna) A register pair the call passes as two arguments, or as one.
        self.base.count += crate::p3_dataflow::kuna_multiregargs::pair_arguments(data, None);
        // C++ coreaction.cc:1641 — ActionParamDouble::apply. Over each call spec:
        //   - when fc->isInputActive(): walk active trials; for a checked,
        //     stack-relative, PIECE-written trial, splitTrial + reorder op inputs
        //     by endianness via fc->checkInputSplit; count += 1; j -= 1.
        //   - else when !fc->isInputLocked() && data.isDoublePrecisOn(): scan
        //     adjacent op inputs for SplitVarnode hi/lo pairs; fc->checkInputJoin
        //     -> opSetInput/opRemoveInput/fc->doInputJoin; count += 1.
        //   Function-level: when funcp.isInputLocked() && isDoublePrecisOn(), find
        //   locked primitive-whole params split into SUBPIECE hi/lo, mark piece
        //   Varnodes setPrecisLo/setPrecisHi; count += 1 each.
        //
        // STUB(W7/W8-funcdata): the per-call arms iterate
        // `Funcdata::getCallSpecs(i)` (absent); the function-level arm reads
        // `Funcdata::funcp` (the empty `context::FuncProto` placeholder, not the
        // real `fspec::FuncProto`).  Deferred (count stays 0).  `isDoublePrecisOn`
        // IS realized on `Funcdata` but is only a guard for the stubbed work.
        // Only the kuna arm above runs.
        0
    }
}

// =============================================================================
// ActionActiveParam (coreaction.hh:763, coreaction.cc:1769)
// =============================================================================

/// Determine active parameters to sub-functions (C++ `ActionActiveParam`,
/// `coreaction.hh:763`).
///
/// The final stage of parameter recovery for sub-functions without an explicit
/// prototype: decides which Heritage-collected input Varnodes are actually used
/// as parameters, then resolves the model and builds the input map.
pub struct ActionActiveParam {
    base: ActionBase,
    /// (kuna callee-contract) The direct callees this pass has already paused for,
    /// so one call site does not request the same bootstrap twice.
    contract_requested: crate::kuna_fasthash::FxHashSet<(int4, uintb)>,
    ready_calls: Option<Vec<int4>>,
}

impl ActionActiveParam {
    /// Construct in group `g` (C++ `ActionActiveParam::ActionActiveParam`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionActiveParam {
            base: ActionBase::new(0, "activeparam", g),
            contract_requested: Default::default(),
            ready_calls: None,
        })
    }
    fn check_call_trials(
        &mut self,
        data: &mut Funcdata,
        aliascheck: &mut Option<crate::varmap::AliasChecker>,
        held: &mut crate::p4_calls::kuna_calleestackargs::Contenders,
        removals: &[std::ops::Range<uintb>],
        idx: int4,
    ) -> bool {
        use crate::funcdata_callsite::check_input_trial_use;
        if !data.get_call_specs(idx).is_input_active() {
            return false;
        }
        let op = data.get_call_specs(idx).get_op();
        // A CALL op destroyed by block/deadcode removal (or whose slot was
        // reused by a non-CALL op) leaves a dangling call spec until
        // `deleteCallSpecs` prunes it; guard against touching it.
        let op_ok = data
            .obank()
            .get(op)
            .map(|o| {
                !o.is_dead()
                    && matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)
            })
            .unwrap_or(false);
        if !op_ok {
            return false;
        }
        // trimmable = numPasses>0 || op->code() != CPUI_CALLIND.
        let is_callind =
            data.obank().get(op).map(|o| o.code() == OpCode::CPUI_CALLIND).unwrap_or(false);
        let trimmable =
            data.get_call_specs_mut(idx).get_active_input().get_num_passes() > 0 || !is_callind;

        if !data.get_call_specs_mut(idx).get_active_input().is_fully_checked() {
            crate::p4_calls::kuna_sharedslots::note_whole_values(data, idx);
            if let Some(ac) = aliascheck.as_mut() {
                check_input_trial_use(idx, data, ac, held, removals);
            }
        }
        data.get_call_specs_mut(idx).get_active_input().finish_pass();
        let (passes, maxpass) = {
            let ai = data.get_call_specs_mut(idx).get_active_input();
            (ai.get_num_passes(), ai.get_max_pass())
        };
        if passes > maxpass {
            data.get_call_specs_mut(idx).get_active_input().mark_fully_checked();
        } else {
            self.base.count += 1; // still have work to do
        }
        trimmable && data.get_call_specs_mut(idx).get_active_input().is_fully_checked()
    }
}

impl Action for ActionActiveParam {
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
        Some(Box::new(ActionActiveParam {
            base: self.base.clone(),
            contract_requested: Default::default(),
            ready_calls: None,
        }))
    }
    /// C++ has no per-function state beyond the base; the callee-contract pause
    /// bookkeeping is kuna's, and a fresh drive must not inherit it.
    fn reset(&mut self, _data: &mut Funcdata) {
        self.base.reset_base();
        self.contract_requested.clear();
        self.ready_calls = None;
    }
    fn apply(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1769 — ActionActiveParam::apply: per sub-function, run
        // input-parameter recovery over its active trials.
        use crate::funcdata_callsite::{build_input_from_trials, final_input_check};
        // (kuna `tailmerge`) A merged tail call's trials, before one verdict
        // over the join drops an argument only some paths pass.
        crate::p8_structure::kuna_tailmerge::keep_apart_dropped_trials(data);
        // (kuna `wintypes`) A call through a `GetProcAddress` result takes the
        // API's declaration before its trials close.
        self.base.count += crate::kuna_procaddress::declare_early(data);
        // aliascheck.gather(&data, getStackSpace(), true): deferred local-alias
        // checker for the spacebase-parameter branch.
        let mut aliascheck = data.build_alias_checker_deferred();
        // (kuna deobf) A recovered body may ask for its input trials to be
        // judged by their data flow alone.
        if data.kuna_body().policy.inputs_by_dataflow {
            if let Some(c) = aliascheck.as_mut() {
                c.assume_no_pointers();
            }
        }
        let mut held = crate::p4_calls::kuna_calleestackargs::Contenders::default();
        let removals = crate::p4_calls::kuna_delphiregister::argument_removals(data);
        let manager_rc = data.get_arch().manage.clone();
        // (kuna) `calleearityfwd`: call sites that finalize with an empty argument
        // list, retried at the end of the pass against the siblings that finalize
        // after them.  See [`crate::p4_calls::kuna_calleearityfwd`].
        let mut pending_rescue = Vec::new();
        // (kuna) `calleearitylive`: call sites that finalize with a SHORT argument
        // list, retried the same way.  See
        // [`crate::p4_calls::kuna_calleearitylive`].
        let mut pending_extend = Vec::new();
        // (kuna) `spillargtrial sibling`: calls through a pointer that lost an
        // argument their caller spills.
        let mut pending_spill = Vec::new();
        // (kuna) `calleearitybody`: call sites that recovered nothing and have no
        // sibling to compare against, answered from the callee's own body after
        // the sibling rules have had their turn.  See
        // [`crate::p4_calls::kuna_calleearitybody`].
        let mut pending_body = Vec::new();
        // (kuna) `passthrough`: call sites that may still take a register the
        // function forwards untouched, extended after every other rule.
        let mut pending_pass = Vec::new();
        // (kuna) `calleereadarg`: call sites whose callee reads a register the
        // caller's scoring refused.
        let mut pending_read = Vec::new();
        // (kuna) `importtestedarg`: calls to an undeclared import whose caller
        // also tests a register it passes.
        let mut pending_import = Vec::new();

        // INDEX-BASED (CORRECTION-7 #3): keep the call specs ON `data.qlst` so
        // each sub-function's input-trial ancestor walk can look up the *other*
        // calls' specs (`checkCallDoubleUse` -> `getCallSpecs`).  The C++ holds a
        // `FuncCallSpecs *` aliasing into `qlst` and mutates `data` through it; in
        // Rust we re-borrow `data.get_call_specs[_mut](idx)` between `&mut data`
        // ops.  The take/restore is used ONLY for the finalize tail
        // (`final_input_check`/`build_input_from_trials`), which performs no
        // cross-call lookup and needs a single `&mut FuncCallSpecs`.
        let bootstrap = data.kuna_callee_contract_armed();
        let ready_calls = if bootstrap {
            if let Some(ready) = self.ready_calls.take() {
                ready
            } else {
                let mut ready = Vec::new();
                let mut pause = false;
                for idx in 0..data.num_calls() {
                    if !self.check_call_trials(data, &mut aliascheck, &mut held, &removals, idx) {
                        continue;
                    }
                    ready.push(idx);
                    if !ctx.deadline_expired() {
                        if let Some(entry) =
                            crate::p4_calls::kuna_calleetrial::split_trial_callee(data, idx)
                        {
                            if let Some(key) = crate::p4_calls::kuna_protoorder::stated_key(&entry) {
                                if self.contract_requested.insert(key) {
                                    data.kuna_queue_callee_split_call(entry);
                                    pause = true;
                                }
                            }
                        }
                    }
                }
                if pause {
                    self.ready_calls = Some(ready);
                    return -1;
                }
                ready
            }
        } else {
            Vec::new()
        };
        let count = if bootstrap { ready_calls.len() } else { data.num_calls() as usize };
        let mut ready = ready_calls.into_iter();
        let mut finalized = false;
        for position in 0..count {
            let idx = if bootstrap { ready.next().expect("checked call") } else { position as int4 };
            if !bootstrap && !self.check_call_trials(data, &mut aliascheck, &mut held, &removals, idx) {
                continue;
            }
            {
                // Finalize: single-spec take/restore (no cross-call lookup needed).
                // Splice this spec out so `final_input_check`/`build_input_from_trials`
                // can hold `&mut FuncCallSpecs` and `&mut Funcdata` at once, then
                // put it back at the same index so the qlst stays index-stable for
                // the remaining iterations.
                crate::p3_dataflow::kuna_multiregargs::pair_arguments(data, Some(idx));
                let call_op = data.get_call_specs(idx).get_op();
                let before = aliascheck
                    .as_ref()
                    .filter(|ac| ac.split_drawn())
                    .map(|_| crate::p4_calls::kuna_directalias::call_inputs(data, call_op));
                if data.get_call_specs(idx).active_input().needs_final_check() {
                    crate::p4_calls::kuna_reloadarg::recheck(data, idx, aliascheck.as_mut());
                }
                let mut fc = data.replace_call_specs(idx);
                if fc.get_active_input().needs_final_check() {
                    final_input_check(&mut fc, data);
                }
                // (kuna) `varargstackargs`: tell `fillinMap` that this call's
                // variable arguments live on the stack, so the empty register
                // slots before them are the ABI's doing and not evidence that
                // the recovery has run past the argument list.
                let vararg_split = fc.is_dotdotdot();
                fc.get_active_input().set_vararg_stack_split(vararg_split);
                // (kuna) `stackarggap`: tell `fillinMap` that an argument
                // register this caller never wrote ends the argument list when
                // the next slot is on the stack -- the ABI reaches the stack
                // only past a full register file.
                fc.get_active_input().set_stack_arg_gap(true);
                let evidence = crate::p4_calls::kuna_passthrough::forwarded_evidence(data, &fc);
                fc.get_active_input().set_forwarded_evidence(evidence);
                let reads = fc.callee_reg_model().is_some_and(|m| fc.proto().has_matching_model(m));
                fc.get_active_input().set_callee_reads_registers(reads);
                crate::kuna_armfloatargs::mark_single_floats(&mut fc, data);
                // (kuna) `calleefilledarg`: an unfilled register the callee
                // loads itself is no slot, and ends no argument list.
                crate::p4_calls::kuna_calleefilledarg::mark(&mut fc, data);
                // (kuna) Of the two registers of a shared slot, the one the callee
                // reads holds the argument.
                crate::p4_calls::kuna_sharedslot::settle(&mut fc, data);
                crate::p4_calls::kuna_copiedconst::mark(&mut fc);
                // (kuna `machomain`) `main`'s own arguments in registers this
                // callee does not take.
                crate::p4_calls::kuna_mainargs::shed(&mut fc, data);
                let written = crate::kuna_armfloatargs::written_inputs(&fc, data);
                // resolveModel(activeinput) + deriveInputMap(activeinput): resolve
                // the model and fill in the trial → parameter map.
                let _ = fc.resolve_and_derive_input_map(&manager_rc);
                crate::p4_calls::kuna_pointerslots::fill_call(&mut fc, data);
                crate::p4_calls::kuna_sharedslots::arrange_call(&mut fc, data);
                crate::kuna_armfloatargs::cap_stated_inputs(&mut fc, data, &written);
                // (kuna `formatstring`) A resolved format call's declared
                // arguments are arguments whatever the positional rules made
                // of the gap in front of them.
                crate::p4_calls::kuna_formattail::keep_declared_trials(&mut fc);
                crate::p4_calls::kuna_wholeinputarg::widen(&mut fc, data);
                let fixup = build_input_from_trials(&mut fc, data);
                if let Some(p) = fixup.rescue {
                    pending_rescue.push(p);
                }
                if let Some(p) = fixup.extend {
                    pending_extend.push(p);
                }
                if let Some(p) = fixup.spill {
                    pending_spill.push(p);
                }
                if let Some(p) = fixup.body {
                    pending_body.push(p);
                }
                if let Some(p) = fixup.pass_through {
                    pending_pass.push(p);
                }
                if let Some(p) = fixup.read_arg {
                    pending_read.push(p);
                }
                if let Some(p) = fixup.import_arg {
                    pending_import.push(p);
                }
                fc.clear_active_input();
                data.restore_call_specs_at(idx, fc);
                if let (Some(ac), Some(before)) = (aliascheck.as_mut(), before) {
                    crate::p4_calls::kuna_directalias::refresh_rewritten(data, ac, call_op, &before);
                }
                self.base.count += 1;
                finalized = true;
            }
        }
        // (kuna `formatstring`) Once no call has trials left, a resolved format
        // call sheds the tail it was scored with.
        self.base.count += crate::p4_calls::kuna_formattail::shed_format_tails(data);
        // (kuna) `calleearityfwd`: every spec in this pass is final now, so the
        // sites that recovered nothing get their one retry.
        crate::p4_calls::kuna_calleearityfwd::rescue_pending(data, &pending_rescue);
        // (kuna) `calleearitylive`: and the sites that recovered too FEW get theirs.
        crate::p4_calls::kuna_calleearitylive::extend_pending(data, &pending_extend);
        // (kuna) `spillargtrial sibling`: and the calls through a pointer, from
        // the others through it.
        crate::p4_calls::kuna_siblingspill::extend_pending(data, &pending_spill);
        // (kuna) `calleearitybody`: last, so a site a sibling could speak for is
        // already non-empty and is left alone.
        crate::p4_calls::kuna_calleearitybody::recover_pending(data, &pending_body);
        // (kuna) `calleereadarg`: after every rule that settles a list from the
        // trials, so it only ever adds the registers the callee reads.
        crate::p4_calls::kuna_calleereadarg::extend_pending(data, &pending_read);
        // (kuna) `importtestedarg`: then an undeclared import's tested arguments,
        // which no callee body speaks for.
        crate::p4_calls::kuna_importtestedarg::extend_pending(data, &pending_import);
        // (kuna) `passthrough`: after every scoring rule, it binds the settled list
        // to the callee's statement, forwarded registers in their stated slots.
        crate::p4_calls::kuna_passthrough::extend_pending(data, &pending_pass);
        // (kuna) Then every call to a callee that states its list is bound to it
        // by position, refusing an argument no slot binds truthfully; with
        // `passthrough off` the lists stay as upstream's scoring left them.
        if finalized && data.get_arch().pass_through {
            crate::p4_calls::kuna_passthrough::bind_to_statement(data);
        }
        // (kuna) The MSVC frame cookie and the frame slots above it leave every
        // call once no call scores trials any more.
        if finalized {
            self.base.count += crate::p4_calls::kuna_stackcookie::shed_frame_cookies(data);
            self.base.count += crate::p4_calls::kuna_wholeinputarg::widen_to_callee(data);
        }
        0
    }
}

// =============================================================================
// ActionActiveReturn (coreaction.hh:776, coreaction.cc:1817)
// =============================================================================

/// Determine which sub-functions have active output Varnodes (C++
/// `ActionActiveReturn`, `coreaction.hh:776`).
///
/// The return-value analogue of [`ActionActiveParam`]: derives the output map
/// for each sub-function with an active output and builds the output Varnodes.
pub struct ActionActiveReturn {
    base: ActionBase,
}

impl ActionActiveReturn {
    /// Construct in group `g` (C++ `ActionActiveReturn::ActionActiveReturn`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionActiveReturn { base: ActionBase::new(0, "activereturn", g) })
    }
}

impl Action for ActionActiveReturn {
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
        Some(Box::new(ActionActiveReturn { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1817 — ActionActiveReturn::apply: per sub-function with
        // an active output, recover the return value Varnode.
        use crate::funcdata_callsite::{build_output_from_trials, check_output_trial_use};
        let manager_rc = data.get_arch().manage.clone();
        let mut qlst = data.take_call_specs();
        let callees = crate::kuna_narrowret::callee_keys(&qlst);
        for fc in qlst.iter_mut() {
            if !fc.is_output_active() {
                continue;
            }
            // Skip a call spec whose op was destroyed or whose slot was reused by a
            // non-CALL op (deleteCallSpecs prune analogue — see ActionActiveParam).
            let op_ok = data
                .obank()
                .get(fc.get_op())
                .map(|o| {
                    !o.is_dead()
                        && matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)
                })
                .unwrap_or(false);
            if !op_ok {
                continue;
            }
            let mut trialvn = check_output_trial_use(fc, data);
            crate::kuna_highbyteret::widen_trial(data, fc, &mut trialvn);
            let _ = fc.derive_output_map_self(&manager_rc);
            build_output_from_trials(fc, data, &trialvn);
            crate::p4_calls::kuna_passthrough::return_result_directly(data, fc.get_op());
            crate::kuna_narrowret::narrow_call_output(data, fc, &callees);
            fc.clear_active_output();
            self.base.count += 1;
        }
        data.restore_call_specs(qlst);
        0
    }
}

// =============================================================================
// ActionReturnRecovery (coreaction.hh:811, coreaction.cc:1954)
// =============================================================================

/// Determine the data-flow holding the function's return value (C++
/// `ActionReturnRecovery`, `coreaction.hh:811`).
///
/// Gathers the active output trials at each `CPUI_RETURN`, runs ancestor-realism
/// analysis, and (once fully checked) rewrites the `RETURN` ops to carry the
/// recovered return value (via `buildReturnOutput`).
pub struct ActionReturnRecovery {
    base: ActionBase,
}

impl ActionReturnRecovery {
    /// Construct in group `g` (C++
    /// `ActionReturnRecovery::ActionReturnRecovery`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionReturnRecovery { base: ActionBase::new(0, "returnrecovery", g) })
    }

    /// Rewrite a CPUI_RETURN op to reflect the recovered output parameter (C++
    /// `ActionReturnRecovery::buildReturnOutput`, coreaction.cc:1880).
    ///
    /// Appends the used output-trial Varnodes (in proper order) as a second (and
    /// further) input to the RETURN, concatenating multiple pieces via PIECE/JOIN
    /// when needed.  `in0` (the stripped return-indirect reference) is kept first.
    fn build_return_output(
        active: &crate::fspec::ParamActive,
        retop: crate::context::OpId,
        data: &mut Funcdata,
        return_single: bool,
        order: (int4, int4),
    ) {
        use kuna_num::pcoderaw::VarnodeData;
        let _ = VarnodeData::default;
        // newparam = [ retop->getIn(0) ] + used trial varnodes (in order).
        let mut newparam: Vec<crate::context::VarnodeId> = Vec::new();
        if let Some(in0) = data.obank().get(retop).and_then(|o| o.get_in(0)) {
            newparam.push(in0);
        }
        let num_input = data.obank().get(retop).map(|o| o.num_input()).unwrap_or(0);
        for i in 0..active.get_num_trials() {
            let trial = active.get_trial(i);
            if !trial.is_used() {
                break;
            }
            if trial.get_slot() >= num_input {
                break;
            }
            if let Some(vn) = data.obank().get(retop).and_then(|o| o.get_in(trial.get_slot())) {
                newparam.push(vn);
            }
        }
        // (kuna) GH-6990: keep only the first return register (return_single).
        if crate::kuna_returnpair::keep_single_return(return_single, newparam.len()) {
            newparam.truncate(2);
        }
        // Easy zero/one return varnode case (coreaction.cc:1894).  This is the
        // register-output recovery path (a single recovered return register,
        // e.g. 8051 ACC).
        if newparam.len() <= 2 {
            let _ = data.op_set_all_input(retop, &newparam);
            return;
        }
        if newparam.len() == 3 {
            // Two-piece concatenation (coreaction.cc:1896-1913): a return value
            // recovered as two contiguous register pieces (e.g. an xmm0 float8
            // whose low/high 4-byte lanes split during heritage refinement).
            // Build PIECE(hi,lo) at the JOIN/parent-register address so the
            // RETURN reads one whole varnode.
            let (lo, hi) = order;
            let lovn = newparam[1 + lo as usize];
            let hivn = newparam[1 + hi as usize];
            let (lo_addr, lo_size) =
                (active.get_trial(lo).get_address().clone(), active.get_trial(lo).get_size());
            let (hi_addr, hi_size) =
                (active.get_trial(hi).get_address().clone(), active.get_trial(hi).get_size());
            let retaddr = data.obank().get(retop).map(|o| o.get_addr().clone());
            let join = retaddr.as_ref().and_then(|at| {
                crate::kuna_rustabi::pair_join_address(data, &hi_addr, hi_size, &lo_addr, lo_size, at)
            });
            match join {
                Some(joinaddr) => {
                    let retaddr = data.obank().get(retop).map(|o| o.get_addr().clone());
                    if let Some(retaddr) = retaddr {
                        let newop = data.new_op(2, retaddr);
                        data.op_set_opcode_code(newop, OpCode::CPUI_PIECE);
                        if let Ok(newwhole) =
                            data.new_varnode_out(hi_size + lo_size, &joinaddr, newop)
                        {
                            // Don't let the new whole cause additional heritage.
                            if let Some(v) = data.vbank_mut().get_mut(newwhole) {
                                v.set_write_mask();
                            }
                            data.op_insert_before(newop, retop);
                            newparam.pop();
                            let last = newparam.len() - 1;
                            newparam[last] = newwhole;
                            let _ = data.op_set_all_input(retop, &newparam);
                            let _ = data.op_set_input(newop, hivn, 0); // most-sig
                            let _ = data.op_set_input(newop, lovn, 1); // least-sig
                            return;
                        }
                    }
                }
                None => {}
            }
            // Fall back to the first piece if the join could not be constructed.
            newparam.truncate(2);
            let _ = data.op_set_all_input(retop, &newparam);
            return;
        }
        // Many-piece single-container concatenation (coreaction.cc:1915-1951):
        // walk the contiguous used trials, building a PIECE chain at the earliest
        // address.  Not reached by the default x86-64 register models (which
        // recover at most two pieces); kept faithful for completeness.
        let mut chained: Vec<crate::context::VarnodeId> = Vec::new();
        if let Some(in0) = data.obank().get(retop).and_then(|o| o.get_in(0)) {
            chained.push(in0);
        }
        let mut offmatch: int4 = 0;
        let mut preexist: Option<crate::context::VarnodeId> = None;
        let nin = data.obank().get(retop).map(|o| o.num_input()).unwrap_or(0);
        for i in 0..active.get_num_trials() {
            let (used, slot, toff, tsize) = {
                let t = active.get_trial(i);
                (t.is_used(), t.get_slot(), t.get_offset(), t.get_size())
            };
            if !used || slot >= nin {
                break;
            }
            let vn = match data.obank().get(retop).and_then(|o| o.get_in(slot)) {
                Some(v) => v,
                None => break,
            };
            match preexist {
                None => {
                    preexist = Some(vn);
                    offmatch = toff + tsize;
                }
                Some(pre) if offmatch == toff => {
                    offmatch += tsize;
                    let (pre_addr, pre_size) = {
                        let v = data.vbank().get(pre).expect("buildReturnOutput: pre");
                        (v.get_addr().clone(), v.get_size())
                    };
                    let vn_addr =
                        data.vbank().get(vn).expect("buildReturnOutput: vn").get_addr().clone();
                    let addr = if vn_addr.cmp(&pre_addr) == std::cmp::Ordering::Less {
                        vn_addr
                    } else {
                        pre_addr
                    };
                    let retaddr = data.obank().get(retop).map(|o| o.get_addr().clone());
                    if let Some(retaddr) = retaddr {
                        let newop = data.new_op(2, retaddr);
                        data.op_set_opcode_code(newop, OpCode::CPUI_PIECE);
                        if let Ok(newout) =
                            data.new_varnode_out(pre_size + tsize, &addr, newop)
                        {
                            if let Some(v) = data.vbank_mut().get_mut(newout) {
                                v.set_write_mask();
                            }
                            let _ = data.op_set_input(newop, vn, 0); // most-sig
                            let _ = data.op_set_input(newop, pre, 1);
                            data.op_insert_before(newop, retop);
                            preexist = Some(newout);
                        }
                    }
                }
                _ => break,
            }
        }
        let mut finalparam: Vec<crate::context::VarnodeId> = Vec::new();
        if let Some(in0) = data.obank().get(retop).and_then(|o| o.get_in(0)) {
            finalparam.push(in0);
        }
        if let Some(pre) = preexist {
            finalparam.push(pre);
        }
        let _ = data.op_set_all_input(retop, &finalparam);
    }
}

impl Action for ActionReturnRecovery {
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
        Some(Box::new(ActionReturnRecovery { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:1954 — ActionReturnRecovery::apply.  Gather the active
        // output trials at each RETURN, run ancestor-realism, and (once fully
        // checked) rewrite the RETURN ops to carry the recovered return value.
        let mut active = match data.take_active_output() {
            Some(a) => a,
            None => {
                if crate::p4_calls::kuna_leftover::drop_unset_return(data) {
                    self.base.count += 1;
                }
                return 0;
            }
        };
        let maxancestor = data.get_arch().trim_recurse_max;
        let remembering = crate::p4_calls::kuna_condexeret::remembering(&active);
        let mut cond_failed = Vec::new();
        let return_ops: Vec<crate::context::OpId> =
            data.obank().iter_code(OpCode::CPUI_RETURN).collect();
        if crate::kuna_retcallhalf::awaiting_stack(data, &active, &return_ops) {
            data.restore_active_output(active);
            return 0;
        }
        crate::p4_calls::kuna_pairslots::trim_forwarded_result(data, &mut active, &return_ops);
        for &op in &return_ops {
            let o = match data.obank().get(op) {
                Some(o) => o,
                None => continue,
            };
            if o.is_dead() || o.get_halt_type() != 0 || crate::kuna_bejoin::never_reached(data, op) {
                continue;
            }
            for i in 0..active.get_num_trials() {
                if active.get_trial(i).is_checked() {
                    continue;
                }
                let strict = match crate::p4_calls::kuna_condexeret::check(&active, i, op, data) {
                    crate::p4_calls::kuna_condexeret::Check::Skip => continue,
                    crate::p4_calls::kuna_condexeret::Check::Normal => Vec::new(),
                    crate::p4_calls::kuna_condexeret::Check::Strict(inputs) => inputs,
                };
                let slot = active.get_trial(i).get_slot();
                let vn = match data.obank().get(op).and_then(|o| o.get_in(slot)) {
                    Some(v) => v,
                    None => {
                        self.base.count += 1;
                        continue;
                    }
                };
                // (kuna) `passthrough`: the result of a tail call whose callee's
                // recovered prototype returns a value in this storage.  Scored
                // before the ancestor walk, whose INDIRECT-creation mark would
                // keep the high register of a returned pair out of the output.
                let (taddr, tsize) = {
                    let t = active.get_trial(i);
                    (t.get_address().clone(), t.get_size())
                };
                let Some(source) = crate::p4_calls::kuna_pairslots::trial_source(data, vn, &taddr) else {
                    self.base.count += 1;
                    continue;
                };
                if crate::p4_calls::kuna_passthrough::returns_tail_result(data, vn, &taddr, tsize)
                    || crate::p4_calls::kuna_cachereturn::returns_cached(data, &return_ops, slot, &taddr, tsize)
                    || crate::p4_calls::kuna_statedcall::returns_result(data, &return_ops, slot, &taddr, tsize)
                    || crate::p4_calls::kuna_pairslots::returns_result(data, vn, &taddr, tsize)
                {
                    active.get_trial_mut(i).mark_active();
                    self.base.count += 1;
                    continue;
                }
                // ancestorReal.execute(op,slot,&trial,false) &&
                //   data.ancestorOpUse(maxancestor,vn,op,trial,0,0)
                let mut ancestor = crate::funcdata_varnode::AncestorRealistic::new();
                ancestor.forbid_inputs(strict);
                let (trial_size, trial_cond, trial_killed) = (
                    active.get_trial(i).get_size(),
                    active.get_trial(i).has_cond_exe_effect(),
                    active.get_trial(i).is_killed_by_call(),
                );
                let (realistic, solid) =
                    ancestor.execute(data, op, slot, trial_size, trial_cond, trial_killed, false);
                ancestor.apply_trial(active.get_trial_mut(i), realistic, solid);
                if let Some(r) = ancestor
                    .input_fail_reader()
                    .filter(|_| remembering && !realistic)
                    .and_then(|m| {
                        crate::p4_calls::kuna_condexeret::remember(data, i, active.get_trial(i), op, slot, m)
                    })
                {
                    cond_failed.push(r);
                }
                if realistic || solid {
                    // The trial's data-flow ancestry is realistic; now test that
                    // the Varnode is only used at this op (ancestorOpUse).
                    let only = {
                        let trial = active.get_trial_mut(i);
                        data.ancestor_op_use(maxancestor, source, op, trial, 0, 0)
                    };
                    if only {
                        active.get_trial_mut(i).mark_active();
                    }
                }
                self.base.count += 1;
            }
        }

        crate::p4_calls::kuna_epiloguepop::note_pops(data, &mut active, &return_ops);
        crate::p4_calls::kuna_restoredreturn::drop_unwritten(data, &mut active, &return_ops);
        crate::p4_calls::kuna_voidret::score_forced(data, &mut active, &return_ops, maxancestor);
        crate::p4_calls::kuna_condexeret::end_pass(&mut active, cond_failed);
        active.finish_pass();
        if active.get_num_passes() > active.get_max_pass() {
            active.mark_fully_checked();
        }

        if active.is_fully_checked() {
            crate::p4_calls::kuna_returnscratch::score(data, &mut active, &return_ops, maxancestor);
            crate::p4_calls::kuna_writtenreturn::score(data, &mut active, &return_ops);
            crate::p4_calls::kuna_zerocallregs::drop_epilogue_zeros(data, &mut active, &return_ops);
            crate::p4_calls::kuna_passthrough::keep_tail_return_whole(data, &mut active);
            crate::kuna_retcallhalf::drop_stray_second(data, &mut active, &return_ops);
            crate::p4_calls::kuna_zerofillreturn::drop_zero_fill(data, &mut active, &return_ops);
            crate::kuna_armfloatreturn::narrow_returns(data, &mut active);
            crate::p4_calls::kuna_floatlane::narrow_returns(data, &mut active, &return_ops);
            if let Err(error) = crate::p4_calls::kuna_pairleftover::narrow_returns(data, &mut active, &return_ops) {
                data.restore_active_output(active);
                ctx.error = Some(error);
                return -1;
            }
            crate::kuna_retsysreg::drop_set_aside(data, &mut active, &return_ops);
            crate::p4_calls::kuna_restoredreturn::drop_restored(data, &mut active, &return_ops);
            crate::kuna_thumbreturn::drop_link(data, &mut active, &return_ops);
            crate::p4_calls::kuna_x87emptyreturn::drop_empty(data, &mut active, &return_ops);
            crate::p4_calls::kuna_quotientreturn::drop_quotient(data, &mut active, &return_ops);
            crate::p4_calls::kuna_epiloguepop::yield_to_other_class(data, &mut active);
            let own_input = crate::kuna_retcallhalf::accept(data, &mut active, &return_ops);
            crate::p4_calls::kuna_callwide::retain_pair(data, &mut active, &return_ops);
            crate::kuna_bejoin::keep_proven_pair(data, &mut active, &return_ops);
            let whole_pair = crate::kuna_retcallhalf::whole_pair(data, &active, &return_ops);
            if let Some(indices) = whole_pair {
                for index in indices {
                    active.get_trial_mut(index).mark_active();
                }
            }
            let handed_back =
                whole_pair.is_none() && crate::p4_calls::kuna_bejoinpass::settle_return(data, &mut active, &return_ops);
            crate::p4_calls::kuna_passthrough::recover_declared_result(data, &mut active, &return_ops);
            let manager_rc = data.get_arch().manage.clone();
            crate::p4_calls::kuna_pairslots::trust_forwarded_pair(data, &mut active, &return_ops);
            crate::p4_calls::kuna_pairslots::join_result_words(data, &mut active, &return_ops);
            let _ = data.get_func_proto().derive_output_map(&mut active, &manager_rc);
            crate::p4_calls::kuna_voidret::whole_or_none(data, &mut active);
            crate::kuna_liveresults::keep_void(data, &mut active);
            crate::kuna_retinputhalf::note_moved_back_returns(data, &active, &return_ops, own_input);
            let order = if (whole_pair.is_some() || handed_back) && crate::kuna_bejoin::live(data) {
                active.join_pair_order()
            } else {
                crate::kuna_bejoin::join_order(&active, data, &return_ops)
            };
            data.kuna_set_pairs_first_low(crate::kuna_bejoin::joins_first_low(&active, order));
            let return_single = data.get_arch().return_single;
            for &op in &return_ops {
                let o = match data.obank().get(op) {
                    Some(o) => o,
                    None => continue,
                };
                if o.is_dead() || o.get_halt_type() != 0 {
                    continue;
                }
                Self::build_return_output(&active, op, data, return_single, order);
            }
            crate::p4_calls::kuna_voidret::void_unless_returned(data);
            crate::kuna_armfloatreturn::type_returns(data, &active);
            crate::kuna_x87return::type_returns(data, &active);
            data.kuna_result_entry = crate::p4_calls::kuna_pointerslots::result_entry(data.get_func_proto(), &active);
            data.clear_active_output();
            self.base.count += 1;
        } else {
            data.restore_active_output(active);
        }
        0
    }
}

// =============================================================================
// ActionRestrictLocal (coreaction.hh:826, coreaction.cc:2003)
// =============================================================================

/// Restrict the possible range of local variables (C++ `ActionRestrictLocal`,
/// `coreaction.hh:826`).
///
/// Marks parameter storage of locked sub-function calls and unaffected
/// save-register storage as *not mapped*, so they cannot be treated as locals.
pub struct ActionRestrictLocal {
    base: ActionBase,
}

impl ActionRestrictLocal {
    /// Construct in group `g` (C++ `ActionRestrictLocal::ActionRestrictLocal`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionRestrictLocal { base: ActionBase::new(0, "restrictlocal", g) })
    }
}

impl Action for ActionRestrictLocal {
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
        Some(Box::new(ActionRestrictLocal { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:2003 — ActionRestrictLocal::apply.
        // The two loops are realized on the Funcdata side (it owns `qlst`/`funcp`/
        // the IR banks the walk needs); `Funcdata::restrict_local` is the faithful
        // transcription.  Now that the RSP keystone made the effect list correct
        // (RSP unaffected), this has the right input.
        data.restrict_local();
        0
    }
}

// =============================================================================
// ActionInputPrototype (coreaction.hh:907, coreaction.cc:4941)
// =============================================================================

/// Calculate the prototype for the function (C++ `ActionInputPrototype`,
/// `coreaction.hh:907`).
///
/// If the input prototype wasn't originally known, analyzes the discovered input
/// Varnodes against the prototype model to derive parameters and create any
/// unreferenced input Varnodes.
pub struct ActionInputPrototype {
    base: ActionBase,
}

impl ActionInputPrototype {
    /// Construct in group `g` (C++ `ActionInputPrototype::ActionInputPrototype`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionInputPrototype {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "inputprototype", g),
        })
    }
}

impl Action for ActionInputPrototype {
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
        Some(Box::new(ActionInputPrototype { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:4941 — ActionInputPrototype::apply: the function's OWN
        // input-parameter recovery + typing (the type-plane SEED for an unlocked
        // prototype).
        //
        //   data.getScopeLocal()->clearCategory(Symbol::fake_input): the W4 scope
        //   fake-input category is not on the merged-tree ScopeLocal (no
        //   `fake_input` symbols are created without the W4 markup), so this is a
        //   faithful no-op here.  // STUB(W4 ScopeLocal::clearCategory)
        data.get_func_proto_mut().clear_unlocked_input();

        // The unlocked recovery reads the prototype model (`resolveModel` /
        // `deriveInputMap` / `possibleInputParam`).  In the real pipeline
        // `ActionPrototypeTypes` has already seeded the eval model + the
        // `ActionOutputPrototype` internal store; with neither (a model-less
        // fixture) there is no model to derive a map from, so the recovery cannot
        // run — leave the (empty) proto untouched, only running clearDeadVarnodes.
        let recoverable =
            data.get_func_proto().has_model() && data.get_func_proto().has_store();
        if recoverable && !data.get_func_proto().is_input_locked() {
            // Gather trials over the function's input Varnodes (registers/stack
            // the heritage collected).  `triallist[i]` is the i-th registered
            // trial's Varnode (1-based slot in ParamTrial).
            let mut active = crate::fspec::ParamActive::new(false);
            // (kuna) These are the function's OWN input trials, where an ACTIVE
            // trial means the body reads the register before it writes it.  Tell
            // `forceInactiveChain` that a run of unused argument registers is not
            // evidence against a later one.  See
            // [`crate::p4_calls::kuna_inputparamgap`].
            active.set_own_input_gap(true);
            let mut triallist: Vec<crate::context::VarnodeId> = Vec::new();
            let input_vns: Vec<crate::context::VarnodeId> =
                data.vbank().iter_def_flag(crate::varnode::varnode_flags::input).collect();
            let cold = crate::p4_calls::kuna_coldinputs::Cold::new(data);
            for vn in input_vns {
                let (addr, size, no_descend) = {
                    let v = match data.vbank().get(vn) {
                        Some(v) => v,
                        None => continue,
                    };
                    (v.get_addr().clone(), v.get_size(), v.has_no_descend())
                };
                if (data.get_func_proto().possible_input_param(&addr, size)
                    || crate::p4_calls::kuna_pairslots::is_pair_input(data, vn))
                    && !crate::kuna_armfloatreturn::split_double_input(data, vn)
                    && !crate::kuna_armfloatreturn::bank_saved_input(data, vn)
                    && !crate::kuna_armfloatargs::stray_vector_input(data, vn)
                    && !crate::p4_calls::kuna_sharedslots::passed_guard(data, vn)
                {
                    let slot = active.get_num_trials();
                    active.register_trial(&addr, size);
                    // (kuna) A register that only a pending write lets through is as good as
                    // unread, but keeps its place in front of a later argument.
                    if !no_descend && !cold.as_ref().is_some_and(|cold| cold.unused(vn)) {
                        active.get_trial_mut(slot).mark_active(); // has descendants
                    }
                    triallist.push(vn);
                }
            }
            crate::kuna_homespill::mark(data, &mut active);
            crate::kuna_varargsave::mark_named(data, &mut active);
            crate::kuna_varargsave::mark_unnamed(data, &mut active);
            crate::kuna_armfloatargs::mark_own_reads(&mut active, data);
            let manager = data.get_arch().manage.clone();
            let _ = data.get_func_proto_mut().resolve_model(&active);
            crate::kuna_foldedreads::mark(data, &mut active);
            let _ = data.get_func_proto().derive_input_map(&mut active, &manager);
            crate::p4_calls::kuna_pointerslots::fill_own(data, &mut active);
            crate::p4_calls::kuna_sharedslots::fill_own(data, &mut active);
            let unnamed = crate::p6_variables::kuna_joinedparams::fill_own(data, &mut active);

            // Create any unreferenced-but-used input Varnodes (or markNoUse if
            // something already occupies the slot).
            let numtrials = active.get_num_trials();
            for i in 0..numtrials {
                let (is_unref, is_used, tsize, taddr) = {
                    let t = active.get_trial(i);
                    (t.is_unref(), t.is_used(), t.get_size(), t.get_address().clone())
                };
                if is_unref && is_used {
                    let intersects = data.has_input_intersection(tsize, &taddr).unwrap_or(false);
                    if intersects {
                        active.get_trial_mut(i).mark_no_use();
                    } else {
                        let vn = data.new_varnode(tsize, &taddr, None);
                        let vn = match data.set_input_varnode(vn) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        let slot = triallist.len() as int4;
                        triallist.push(vn);
                        active.get_trial_mut(i).set_slot(slot + 1);
                    }
                }
            }

            // updateInputTypes / updateInputNoTypes (fspec.cc:4057/4102), inlined
            // here so the trial Varnodes (`&mut Funcdata`) can be read.  The
            // recovery path is high-on (HighVariables assigned), so the typed form
            // runs; the no-types form pins each input to `getBase(size,UNKNOWN)`.
            if data.is_high_on() {
                update_input_types(data, &triallist, &mut active);
            } else {
                update_input_no_types(data, &triallist, &mut active);
            }
            crate::kuna_varargsave::mark_variadic(data);
            if unnamed {
                data.get_func_proto_mut().set_dotdotdot(true);
            }
        } else if recoverable && data.is_high_on() {
            refine_size_locked_inputs(data);
        }
        let _ = data.clear_dead_varnodes();
        0
    }
}

/// (kuna) Give each parameter whose size alone is declared the type inference
/// found for it. Such a parameter's Varnode is left unlocked, so the body is
/// already typed by its uses; without this the header would still state the
/// declared `undefined` word, and disagree with the body. C++ does this in
/// `ActionNameVars::linkSymbols` through `Scope::overrideSizeLockType`; the port
/// keeps parameters in the prototype's own store, not as Symbols.
fn refine_size_locked_inputs(data: &mut Funcdata) {
    for i in 0..data.get_func_proto().num_params() {
        let Some((size, addr)) = data
            .get_func_proto()
            .get_param(i)
            .filter(|p| p.is_size_type_locked())
            .map(|p| (p.get_size(), p.get_address()))
        else {
            continue;
        };
        let Some(vn) = data.find_varnode_input(size, &addr) else { continue };
        let Some(ty) = data.high_get_type(vn).filter(|ty| {
            ty.get_size() == size
                && ty.get_metatype() != crate::dtype::type_metatype::TYPE_UNKNOWN
                && !crate::kuna_calleevote::is_go_typedesc_pointer(ty)
        }) else {
            continue;
        };
        let _ = data.get_func_proto_mut().refine_size_locked_input(i, ty);
    }
}

/// Update the locked-free input parameters from the recovered trials, pulling
/// each chosen parameter's data-type from its trial Varnode's HighVariable (C++
/// `FuncProto::updateInputTypes`, fspec.cc:4057), inlined at the action so the
/// `&mut Funcdata` HighVariable reads are available.
fn update_input_types(
    data: &mut Funcdata,
    triallist: &[crate::context::VarnodeId],
    active: &mut crate::fspec::ParamActive,
) {
    if data.get_func_proto().is_input_locked() {
        return; // Input is locked, do no updating
    }
    data.get_func_proto_mut().store_clear_all_inputs();
    let mut count = 0i32;
    let numtrials = active.get_num_trials();
    for i in 0..numtrials {
        if !active.get_trial(i).is_used() {
            continue;
        }
        let slot = active.get_trial(i).get_slot();
        let vn = triallist[(slot - 1) as usize];
        if data.vbank().get(vn).map(|v| v.is_mark()).unwrap_or(true) {
            continue;
        }
        // pieces.addr = trial.getAddress(); pieces.type = vn->getHigh()->getType()
        // (the isPersist/findDisjointCover global-input branch is the W4 persist
        // surface — function-input registers/stack are never persistent here, so
        // it is a narrow STUB(W4 findDisjointCover) that does not fire).
        let is_persist = data.vbank().get(vn).map(|v| v.is_persist()).unwrap_or(false);
        let addr = active.get_trial(i).get_address().clone();
        let ty = crate::kuna_armfloatreturn::unused_vfp_type(data, active, triallist, i)
            .or_else(|| data.high_get_type(vn))
            .unwrap_or_else(|| Rc::new(crate::dtype::Datatype::new(1, crate::dtype::type_metatype::TYPE_UNKNOWN)));
        // (kuna `gonewtype`) A `go.typedesc *` parameter type is the interface
        // type word of an `any` argument mislabeled with the descriptor it points
        // at: a `&type:T` descriptor global flows into a runtime/stdlib
        // `any`-taking callee (`runtime.gopanic`, `fmt.(*pp).printArg`,
        // `encoding/binary.Read`, ...) and local type inference — or the
        // callee-vote plane — commits that pointer-to-descriptor onto the word.
        // A `go.typedesc` is a synthesized descriptor shell, never a value type
        // anything is declared as, so it is provably never a real parameter type;
        // demote it to the honest untyped word of the same (pointer) width rather
        // than export the wrong concrete signature. The genuine runtime type
        // `abi.Type`, which reflect/runtime functions legitimately take by
        // pointer, is a different real type and is untouched.
        let ty = if crate::kuna_calleevote::is_go_typedesc_pointer(&ty) {
            Rc::new(crate::dtype::Datatype::new(
                ty.get_size(),
                crate::dtype::type_metatype::TYPE_UNKNOWN,
            ))
        } else {
            ty
        };
        let ty = crate::p4_calls::kuna_pointerslots::slot_type(data, &addr, &ty).unwrap_or(ty);
        let _ = is_persist;
        // (kuna `elfmain`) A runtime argument of an executable's own `main` takes
        // its runtime name. See `kuna_elfmaindecl`.
        let name = crate::kuna_elfmaindecl::param_name(data, &addr, ty.get_size())
            .or_else(|| crate::kuna_inputhints::param_name(data, &addr, ty.get_size()))
            .unwrap_or_default();
        let pieces = crate::fspec::ParameterPieces { addr, type_: Some(ty), flags: 0 };
        data.get_func_proto_mut().store_set_input(count, &name, &pieces);
        count += 1;
        data.vbank_mut().get_mut(vn).expect("update_input_types: stale trial").set_mark();
    }
    for &vn in triallist {
        if let Some(v) = data.vbank_mut().get_mut(vn) {
            v.clear_mark();
        }
    }
    data.get_func_proto_mut().update_this_pointer();
}

/// Update the locked-free input parameters from the recovered trials, using only
/// the trial Varnode's size (each parameter typed `getBase(size,UNKNOWN)`) (C++
/// `FuncProto::updateInputNoTypes`, fspec.cc:4102).
fn update_input_no_types(
    data: &mut Funcdata,
    triallist: &[crate::context::VarnodeId],
    active: &mut crate::fspec::ParamActive,
) {
    if data.get_func_proto().is_input_locked() {
        return;
    }
    data.get_func_proto_mut().store_clear_all_inputs();
    let mut count = 0i32;
    let numtrials = active.get_num_trials();
    for i in 0..numtrials {
        if !active.get_trial(i).is_used() {
            continue;
        }
        let slot = active.get_trial(i).get_slot();
        let vn = triallist[(slot - 1) as usize];
        if data.vbank().get(vn).map(|v| v.is_mark()).unwrap_or(true) {
            continue;
        }
        let addr = active.get_trial(i).get_address().clone();
        let sz = data.vbank().get(vn).map(|v| v.get_size()).unwrap_or(1);
        let ty = Rc::new(crate::dtype::Datatype::new(sz, crate::dtype::type_metatype::TYPE_UNKNOWN));
        let pieces = crate::fspec::ParameterPieces { addr, type_: Some(ty), flags: 0 };
        data.get_func_proto_mut().store_set_input(count, "", &pieces);
        count += 1;
        data.vbank_mut().get_mut(vn).expect("update_input_no_types: stale trial").set_mark();
    }
    for &vn in triallist {
        if let Some(v) = data.vbank_mut().get_mut(vn) {
            v.clear_mark();
        }
    }
}

// =============================================================================
// ActionOutputPrototype (coreaction.hh:918, coreaction.cc:4999)
// =============================================================================

/// Set the recovered output data-type as a formal part of the prototype (C++
/// `ActionOutputPrototype`, `coreaction.hh:918`).
pub struct ActionOutputPrototype {
    base: ActionBase,
}

impl ActionOutputPrototype {
    /// Construct in group `g` (C++
    /// `ActionOutputPrototype::ActionOutputPrototype`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionOutputPrototype {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "outputprototype", g),
        })
    }
}

impl Action for ActionOutputPrototype {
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
        Some(Box::new(ActionOutputPrototype { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        crate::kuna_wordsign::settle(data); // (kuna) before either half of the prototype takes a type
        // C++ coreaction.cc:4999 — ActionOutputPrototype::apply.
        // The real `fspec::FuncProto` is now on `Funcdata` (proto-recovery wave).
        // Where the W4 ScopeLocal would attach a `ProtoStoreSymbol`, the merged
        // tree attaches a stand-alone `ProtoStoreInternal` (the C++ no-scope
        // store) so the recovered output storage/type can be set.  We transcribe
        // the `updateOutputTypes` body for the single (high-on) return trial: the
        // output addr+type come from the first return value's HighVariable type.
        //
        // The HighVariable type itself is the W8 `ActionInferTypes` surface; until
        // that lands the return value's high type is the un-recovered base
        // (size-correct, metatype UNKNOWN), so the OUTPUT STORAGE recovers exactly
        // (the addr + size the merge needs for addrtied), but the TYPE NAME renders
        // the W8 default — the single documented residual to full boolless parity.
        // The `TypeFactory` (`glb->types`, `getTypeVoid`) is the W6 surface and
        // the boundary `Architecture` does not expose it; the formal void type is the
        // size-0 `TYPE_VOID` base (its name renders "void", `dtype.rs:277`), which
        // is the same interned datatype `getTypeVoid` returns.
        let void_type = Rc::new(crate::dtype::Datatype::new(0, crate::dtype::type_metatype::TYPE_VOID));
        data.get_func_proto_mut().attach_internal_store(void_type);
        // C++ guard: proceed only if the output is not type-locked, or is merely
        // size-type-locked.  The freshly-attached internal store seeds an unlocked
        // void output, so this is satisfied (the locked-output arm is the W4
        // explicit-prototype path, absent here).
        {
            let outparam = data.get_func_proto().get_output();
            if outparam.is_type_locked() && !outparam.is_size_type_locked() {
                return 0;
            }
        }
        // (kuna, ida) Repair a RETURN whose value is a bogus register PAIR before
        // the output storage and type are read off it. Return recovery registers
        // one trial per output register the model characterizes (x86-64 SysV: RAX
        // *and* RDX) and marks a trial active when its value survives ancestor
        // realism — which asks whether a value could legitimately REACH the
        // RETURN, not whether the function meant to return it. A callee-saved
        // register restore passes that test, so the spec's `join_dual_class`
        // output rule accepts the consecutive pair as one 16-byte return and the
        // function renders `undefined16 main(...)` with a phantom
        // `v[8] = <uninitialized stack slot>` — output that reads memory the
        // function never wrote. Here, unlike at recovery time, heritage has
        // finished and the leftover half is plainly an unwritten Varnode.
        crate::kuna_returnuncomputed::strip_uncomputed_return_piece(data);
        let retop = match data.get_first_return_op() {
            Some(op) => op,
            None => return 0,
        };
        // vnlist = retop inputs [1..]; the first is the trial output.
        let trial0 = {
            let o = data.obank().get(retop).expect("outputprototype: stale return op");
            if o.num_input() < 2 {
                None
            } else {
                o.get_in(1)
            }
        };
        let trial0 = match trial0 {
            Some(vn) => vn,
            None => return 0, // empty trial list: leave output void
        };
        // pieces.type = triallist[0]->getHigh()->getType()  (high-on path).
        let out_type = data
            .high_get_type(trial0)
            .unwrap_or_else(|| Rc::new(crate::dtype::Datatype::new(1, crate::dtype::type_metatype::TYPE_UNKNOWN)));
        // (kuna `signedness`) A function that returns a negative number returns a signed one.
        let out_type = crate::kuna_resultsign::result_type(data, out_type);
        let (out_addr, out_type) = crate::p4_calls::kuna_pointerslots::result(data, &out_type).unwrap_or_else(|| {
            let addr = data.vbank().get(trial0).expect("outputprototype: stale trial").get_addr();
            (addr.clone(), out_type)
        });
        let pieces = crate::fspec::ParameterPieces { addr: out_addr, type_: Some(out_type), flags: 0 };
        data.get_func_proto_mut().set_output(&pieces);
        0
    }
}

// =============================================================================
// ActionPrototypeWarnings (coreaction.hh:1060, coreaction.cc:5140)
// =============================================================================

/// Emit warnings about the function and sub-function prototypes (C++
/// `ActionPrototypeWarnings`, `coreaction.hh:1060`).
///
/// Generates override messages and headers for input/output errors, unknown
/// calling conventions, and per-call parameter/return-location problems.
pub struct ActionPrototypeWarnings {
    base: ActionBase,
}

impl ActionPrototypeWarnings {
    /// Construct in group `g` (C++
    /// `ActionPrototypeWarnings::ActionPrototypeWarnings`).
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionPrototypeWarnings {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "prototypewarnings", g),
        })
    }
}

impl Action for ActionPrototypeWarnings {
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
        Some(Box::new(ActionPrototypeWarnings { base: self.base.clone() }))
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // C++ coreaction.cc:5140 — ActionPrototypeWarnings::apply. Generate override
        // messages via data.getOverride().generateOverrideMessages(msgs, getArch())
        // and warningHeader each. Then, for ourproto = data.getFuncProto():
        //   - when ourproto.hasInputErrors(): warningHeader("Cannot assign parameter
        //     locations ...").
        //   - when ourproto.hasOutputErrors(): warningHeader("Cannot assign location
        //     of return value ...").
        //   - when ourproto.isModelUnknown(): s = "Unknown calling convention"; append
        //     ": " + getModelName() when printModelInDecl(); append " -- yet parameter
        //     storage is locked" when !hasCustomStorage() && (isInputLocked() ||
        //     isOutputLocked()); warningHeader(s).
        // Then over each call spec (fc = data.getCallSpecs(i), fd = fc->getFuncdata()):
        //   - when fc->hasInputErrors(): warning("Cannot assign parameter location
        //     for function ...", entryAddr).
        //   - when fc->hasOutputErrors(): warning("Cannot assign location of return
        //     value for function ...", entryAddr).
        //
        // STUB(W7/W8-funcdata): the override-message generation reads
        // `Funcdata::getOverride()` (the local override store is not on
        // `Funcdata` in the merged tree); the function-level headers read
        // `Funcdata::funcp` (the empty `context::FuncProto` placeholder, not the
        // real `fspec::FuncProto` with `hasInputErrors`/`isModelUnknown`/...);
        // and the per-call loop iterates `Funcdata::getCallSpecs(i)` (absent).
        // The warning channel (`ActionContext::warnings`) IS realized, but with
        // the placeholder proto there are no errors to report.  Deferred
        // (count stays 0); no warning is emitted.
        0
    }
}

// =============================================================================
// Item action set (C++ definition order) for the W8 universalAction assembler
// =============================================================================

/// The S4 prototype-recovery leaf actions owned by this item, in C++
/// definition order, each constructed in group `g`.
///
/// `ActionExtraPopSetup` is **not** included here: its constructor takes a stack
/// `AddrSpace` (the architecture's stack space index), which the W8 assembler
/// must supply at build time — construct it directly with
/// [`ActionExtraPopSetup::boxed`].
pub fn proto_actions(g: &str) -> Vec<Box<dyn Action>> {
    vec![
        ActionPrototypeTypes::boxed(g),
        ActionDefaultParams::boxed(g),
        ActionFuncLink::boxed(g),
        ActionFuncLinkOutOnly::boxed(g),
        ActionParamDouble::boxed(g),
        ActionActiveParam::boxed(g),
        ActionActiveReturn::boxed(g),
        ActionReturnRecovery::boxed(g),
        ActionRestrictLocal::boxed(g),
        ActionInputPrototype::boxed(g),
        ActionOutputPrototype::boxed(g),
        ActionPrototypeWarnings::boxed(g),
    ]
}

#[cfg(test)]
mod stack_input_tests;

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use kuna_base::address::Address;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };
    use kuna_base::types::int4;

    use super::*;
    use crate::action::ruleflags;
    use crate::context::ArchContext;
    use crate::dtype::{type_metatype, Datatype};

    // Mirrors the coreaction_early.rs test harness (funcdata_block fixtures).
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

    fn build_fd() -> Funcdata {
        let manage = build_manager();
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap()
    }

    /// Build a `(name, flags)` pair from a boxed action's base.
    fn name_flags(a: &dyn Action) -> (String, u32) {
        (a.get_name().to_string(), a.base().flags)
    }

    fn callind(fd: &mut Funcdata, target: crate::context::VarnodeId) -> crate::context::OpId {
        let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let op = fd.new_op(1, Address::new(ram, 0x1010));
        fd.op_set_opcode_code(op, OpCode::CPUI_CALLIND);
        fd.op_set_input(op, target, 0).unwrap();
        op
    }

    #[test]
    fn exact_indirect_slot_accepts_direct_unwritten_memory_varnode() {
        let mut fd = build_fd();
        let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let target = fd.vbank_mut().create(
            8,
            Address::new(Rc::clone(&ram), 0x3000),
            Rc::new(Datatype::new(8, type_metatype::TYPE_UNKNOWN)),
        );
        let call = callind(&mut fd, target);

        let (slot, size) = exact_indirect_target_slot(&fd, call).expect("exact RAM target");
        assert_eq!(slot.get_offset(), 0x3000);
        assert_eq!(size, 8);
    }

    #[test]
    fn exact_indirect_slot_accepts_only_literal_load_definition() {
        let mut fd = build_fd();
        let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let load = fd.new_op(2, Address::new(Rc::clone(&ram), 0x1008));
        fd.op_set_opcode_code(load, OpCode::CPUI_LOAD);
        let space_id = fd.new_constant(4, ram.get_index() as u64);
        let pointer = fd.new_constant(8, 0x3000);
        fd.op_set_input(load, space_id, 0).unwrap();
        fd.op_set_input(load, pointer, 1).unwrap();
        let loaded = fd.new_unique_out(8, load).unwrap();
        let call = callind(&mut fd, loaded);

        let (slot, size) = exact_indirect_target_slot(&fd, call).expect("literal LOAD target");
        assert_eq!(slot.get_offset(), 0x3000);
        assert_eq!(size, 8);

        let copy = fd.new_op(1, Address::new(ram, 0x100c));
        fd.op_set_opcode_code(copy, OpCode::CPUI_COPY);
        fd.op_set_input(copy, pointer, 0).unwrap();
        let copied = fd.new_unique_out(8, copy).unwrap();
        let copied_call = callind(&mut fd, copied);
        assert!(exact_indirect_target_slot(&fd, copied_call).is_none());
    }

    fn temp_loaded_at(fd: &mut Funcdata, at: u64) -> crate::context::VarnodeId {
        let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let copy = fd.new_op(1, Address::new(Rc::clone(&ram), at));
        fd.op_set_opcode_code(copy, OpCode::CPUI_COPY);
        fd.obank_mut().get_mut(copy).unwrap().set_flag(crate::op::pcodeop_flags::startmark);
        let ty = Rc::new(Datatype::new(8, type_metatype::TYPE_UNKNOWN));
        let word = fd.vbank_mut().create(8, Address::new(ram, 0x3000), Rc::clone(&ty));
        fd.op_set_input(copy, word, 0).unwrap();
        let temp = fd.new_unique_out(8, copy).unwrap();
        let addr = fd.vbank().get(temp).unwrap().get_addr().clone();
        fd.vbank_mut().create(8, addr, ty)
    }

    #[test]
    fn exact_indirect_slot_reads_the_slot_its_own_instruction_loads() {
        let mut fd = build_fd();
        let target = temp_loaded_at(&mut fd, 0x1010);
        let call = callind(&mut fd, target);
        let (slot, size) = exact_indirect_target_slot(&fd, call).expect("own-instruction load");
        assert_eq!(slot.get_offset(), 0x3000);
        assert_eq!(size, 8);

        let mut fd = build_fd();
        let target = temp_loaded_at(&mut fd, 0x1008);
        let call = callind(&mut fd, target);
        assert!(exact_indirect_target_slot(&fd, call).is_none());
    }

    #[test]
    fn names_and_groups_match_cpp() {
        // Exact name() strings and group from the C++ constructors.
        let cases: Vec<(Box<dyn Action>, &str)> = vec![
            (ActionPrototypeTypes::boxed("g0"), "prototypetypes"),
            (ActionDefaultParams::boxed("g0"), "defaultparams"),
            (ActionFuncLink::boxed("g0"), "funclink"),
            (ActionFuncLinkOutOnly::boxed("g0"), "funclink_outonly"),
            (ActionParamDouble::boxed("g0"), "paramdouble"),
            (ActionActiveParam::boxed("g0"), "activeparam"),
            (ActionActiveReturn::boxed("g0"), "activereturn"),
            (ActionReturnRecovery::boxed("g0"), "returnrecovery"),
            (ActionRestrictLocal::boxed("g0"), "restrictlocal"),
            (ActionInputPrototype::boxed("g0"), "inputprototype"),
            (ActionOutputPrototype::boxed("g0"), "outputprototype"),
            (ActionPrototypeWarnings::boxed("g0"), "prototypewarnings"),
        ];
        for (act, expect) in &cases {
            assert_eq!(act.get_name(), *expect);
            assert_eq!(act.get_group(), "g0");
        }
        // ActionExtraPopSetup is constructed with a stack space argument.
        let ep = ActionExtraPopSetup::boxed("g0", Some(3));
        assert_eq!(ep.get_name(), "extrapopsetup");
        assert_eq!(ep.get_group(), "g0");
    }

    #[test]
    fn flags_match_cpp_constructors() {
        // rule_onceperfunc actions.
        for a in [
            ActionPrototypeTypes::boxed("g"),
            ActionDefaultParams::boxed("g"),
            ActionFuncLink::boxed("g"),
            ActionFuncLinkOutOnly::boxed("g"),
            ActionInputPrototype::boxed("g"),
            ActionOutputPrototype::boxed("g"),
            ActionPrototypeWarnings::boxed("g"),
            ActionExtraPopSetup::boxed("g", None),
        ] {
            assert_eq!(name_flags(&*a).1, ruleflags::rule_onceperfunc);
        }
        // flags == 0 actions.
        for a in [
            ActionParamDouble::boxed("g"),
            ActionActiveParam::boxed("g"),
            ActionActiveReturn::boxed("g"),
            ActionReturnRecovery::boxed("g"),
            ActionRestrictLocal::boxed("g"),
        ] {
            assert_eq!(name_flags(&*a).1, 0);
        }
    }

    #[test]
    fn clone_filtered_respects_grouplist() {
        let gl = ActionGroupList::from_names(["protorecovery"]);
        // In-group clone succeeds and preserves name/group.
        let a = ActionFuncLink::boxed("protorecovery");
        let c = a.clone_filtered(&gl).expect("in-group clone");
        assert_eq!(c.get_name(), "funclink");
        assert_eq!(c.get_group(), "protorecovery");
        // Out-of-group clone is filtered out (C++ returns null).
        let b = ActionFuncLink::boxed("notenabled");
        assert!(b.clone_filtered(&gl).is_none());
    }

    #[test]
    fn extrapop_clone_carries_stackspace() {
        let gl = ActionGroupList::from_names(["protorecovery"]);
        let a = ActionExtraPopSetup::boxed("protorecovery", Some(7));
        let c = a.clone_filtered(&gl).expect("in-group clone");
        assert_eq!(c.get_name(), "extrapopsetup");
        // The clone is still an ExtraPopSetup with a non-null stack space, so a
        // second clone must also succeed in-group (structural round-trip).
        let c2 = c.clone_filtered(&gl).expect("re-clone");
        assert_eq!(c2.get_name(), "extrapopsetup");
    }

    #[test]
    fn proto_actions_enumerates_in_cpp_order() {
        let acts = proto_actions("g");
        let names: Vec<&str> = acts.iter().map(|a| a.get_name()).collect();
        assert_eq!(
            names,
            vec![
                "prototypetypes",
                "defaultparams",
                "funclink",
                "funclink_outonly",
                "paramdouble",
                "activeparam",
                "activereturn",
                "returnrecovery",
                "restrictlocal",
                "inputprototype",
                "outputprototype",
                "prototypewarnings",
            ]
        );
    }

    #[test]
    fn extrapop_null_stackspace_applies_no_change() {
        // C++ first line: `if (stackspace == (AddrSpace *)0) return 0;`
        // This is the one realized control-path; verify it returns 0 changes.
        let mut act = ActionExtraPopSetup {
            base: ActionBase::new(ruleflags::rule_onceperfunc, "extrapopsetup", "g"),
            stackspace: None,
        };
        let mut data = build_fd();
        let mut ctx = ActionContext::new();
        let res: int4 = act.apply(&mut data, &mut ctx);
        assert_eq!(res, 0);
        assert_eq!(act.base().count, 0);
    }
}
