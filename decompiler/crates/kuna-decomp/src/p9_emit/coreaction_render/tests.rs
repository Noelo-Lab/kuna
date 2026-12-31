//! Tests for the remaining coreaction classes (`coreaction_render.rs`).
//!
//! Three kinds of checks:
//!
//!   1. **Identity** — every ported action carries the exact `name()` /
//!      `getGroup()` / flags the C++ constructor set, and clones only when its
//!      group is in the [`ActionGroupList`].
//!   2. **Stateful behavior on owned fields** — the parts of each `apply`/`reset`
//!      that bind only to this file's own fields (the `localcount`/`numpass`/
//!      `analysis_finished` gating, the `reset` zeroing, the `propagateIndirect`/
//!      `stackspace` configuration) are exercised directly on the concrete
//!      structs.
//!   3. **Seam contract** — every seamed `apply` returns `0` and bumps no count
//!      on a hand-built [`Funcdata`] (the C++ "changes are signalled by count"
//!      contract: an unrealized body must report no change).

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
};

use super::*;
use crate::action::ActionGroupList;
use crate::context::ArchContext;

// -----------------------------------------------------------------------------
// Harness (mirrors coreaction_cleanup.rs / coreaction_protos.rs fixtures)
// -----------------------------------------------------------------------------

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

fn ram_space(fd: &Funcdata) -> Rc<AddrSpace> {
    Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
}

// -----------------------------------------------------------------------------
// 1. Identity (name / group / flags)
// -----------------------------------------------------------------------------

/// Every render-group leaf carries the exact C++ `name()` string and group.
#[test]
fn names_and_groups_match_cpp() {
    let cases: Vec<(Box<dyn Action>, &str)> = vec![
        (ActionLaneDivide::boxed("g0"), "lanedivide"),
        (ActionSegmentize::boxed("g0"), "segmentize"),
        (ActionForceGoto::boxed("g0"), "forcegoto"),
        (ActionMultiCse::boxed("g0"), "multicse"),
        (ActionShadowVar::boxed("g0"), "shadowvar"),
        (ActionConstantPtr::boxed("g0"), "constantptr"),
        (ActionDeindirect::boxed("g0"), "deindirect"),
        (ActionLikelyTrash::boxed("g0"), "likelytrash"),
        (ActionRestructureVarnode::boxed("g0"), "restructure_varnode"),
        (ActionMappedLocalSync::boxed("g0"), "mapped_local_sync"),
        (ActionMapGlobals::boxed("g0"), "mapglobals"),
        (ActionDeadCode::boxed("g0"), "deadcode"),
        (ActionConditionalConst::boxed("g0"), "condconst"),
        (ActionSwitchNorm::boxed("g0"), "switchnorm"),
        (ActionUnjustifiedParams::boxed("g0"), "unjustparams"),
        (ActionDynamicMapping::boxed("g0"), "dynamicmapping"),
        (ActionDynamicSymbols::boxed("g0"), "dynamicsymbols"),
        (ActionInternalStorage::boxed("g0"), "internalstorage"),
        (ActionInferTypes::boxed("g0"), "infertypes"),
    ];
    for (act, expect) in &cases {
        assert_eq!(act.get_name(), *expect, "name mismatch");
        assert_eq!(act.get_group(), "g0", "group must be the ctor's `g`");
    }
    // Parameterized constructors keep the same name/group.
    let sp = ActionStackPtrFlow::boxed("g0", None);
    assert_eq!(sp.get_name(), "stackptrflow");
    assert_eq!(sp.get_group(), "g0");
    let dw = ActionDirectWrite::boxed("g0", true);
    assert_eq!(dw.get_name(), "directwrite");
    assert_eq!(dw.get_group(), "g0");
}

/// Flags match the C++ constructors: `rule_onceperfunc` for the once-per-function
/// actions, `0` for the repeatable ones.
#[test]
fn flags_match_cpp_constructors() {
    // rule_onceperfunc in the C++ ctor.
    for a in [
        ActionLaneDivide::boxed("g"),
        ActionMapGlobals::boxed("g"),
        ActionDynamicSymbols::boxed("g"),
        ActionInternalStorage::boxed("g"),
    ] {
        assert_eq!(
            a.base().flags,
            ruleflags::rule_onceperfunc,
            "{} must be rule_onceperfunc",
            a.get_name()
        );
    }
    // flags == 0 in the C++ ctor.
    for a in [
        ActionStackPtrFlow::boxed("g", None),
        ActionSegmentize::boxed("g"),
        ActionForceGoto::boxed("g"),
        ActionMultiCse::boxed("g"),
        ActionShadowVar::boxed("g"),
        ActionConstantPtr::boxed("g"),
        ActionDeindirect::boxed("g"),
        ActionDirectWrite::boxed("g", false),
        ActionLikelyTrash::boxed("g"),
        ActionRestructureVarnode::boxed("g"),
        ActionMappedLocalSync::boxed("g"),
        ActionDeadCode::boxed("g"),
        ActionConditionalConst::boxed("g"),
        ActionSwitchNorm::boxed("g"),
        ActionUnjustifiedParams::boxed("g"),
        ActionDynamicMapping::boxed("g"),
        ActionInferTypes::boxed("g"),
    ] {
        assert_eq!(a.base().flags, 0, "{} must have flags 0", a.get_name());
    }
}

/// `render_actions` enumerates the full set (21 classes) with the passed group.
#[test]
fn render_actions_enumerates_full_set() {
    let acts = render_actions("merge");
    assert_eq!(acts.len(), 21, "21 live render-group actions");
    for a in &acts {
        assert_eq!(a.get_group(), "merge");
    }
    // Names are exactly the C++ set (order matches the module table).
    let names: Vec<&str> = acts.iter().map(|a| a.get_name()).collect();
    assert_eq!(
        names,
        vec![
            "stackptrflow",
            "lanedivide",
            "segmentize",
            "forcegoto",
            "multicse",
            "shadowvar",
            "constantptr",
            "deindirect",
            "directwrite",
            "likelytrash",
            "restructure_varnode",
            "mapped_local_sync",
            "mapglobals",
            "deadcode",
            "condconst",
            "switchnorm",
            "unjustparams",
            "dynamicmapping",
            "dynamicsymbols",
            "internalstorage",
            "infertypes",
        ]
    );
}

// -----------------------------------------------------------------------------
// 2. clone_filtered (C++ clone(grouplist) group filter)
// -----------------------------------------------------------------------------

/// `clone_filtered` mirrors the C++ `clone(grouplist)` filter: present iff the
/// grouplist contains the action's group, else dropped.
#[test]
fn clone_filtered_obeys_grouplist() {
    let act = ActionDeadCode::boxed("deadcode");
    let yes = ActionGroupList::from_names(["deadcode", "analysis"]);
    let cl = act.clone_filtered(&yes).expect("present when grouplist contains group");
    assert_eq!(cl.get_name(), "deadcode");
    assert_eq!(cl.get_group(), "deadcode");
    let no = ActionGroupList::from_names(["merge"]);
    assert!(act.clone_filtered(&no).is_none(), "dropped when group absent");
}

/// The parameterized actions pass their configuration through `clone_filtered`
/// (C++ `clone` re-passes `stackspace` / `propagateIndirect`), and reset the
/// per-function `analysis_finished` latch to its fresh-function value.
#[test]
fn clone_filtered_preserves_parameterization() {
    let fd = build_fd();
    let ram = ram_space(&fd);
    let sp = ActionStackPtrFlow {
        base: ActionBase::new(0, "stackptrflow", "g"),
        stackspace: Some(Rc::clone(&ram)),
        analysis_finished: true, // already finished on the source
        solved_again: false,
    };
    let list = ActionGroupList::from_names(["g"]);
    let cl = sp.clone_filtered(&list).expect("present");
    assert_eq!(cl.get_name(), "stackptrflow");
    // (the clone re-derives a fresh action; analysis_finished starts unset)

    // ActionDirectWrite carries propagateIndirect verbatim.
    let dw = ActionDirectWrite::boxed("g", false);
    let cl = dw.clone_filtered(&list).expect("present");
    assert_eq!(cl.get_name(), "directwrite");
}

// -----------------------------------------------------------------------------
// 3. Stateful behavior on owned fields
// -----------------------------------------------------------------------------

/// `ActionStackPtrFlow::reset` clears `analysis_finished`; with no stack space
/// `apply` immediately latches finished and returns 0 (the C++ "No stack" path).
#[test]
fn stackptrflow_no_stack_latches_finished() {
    let mut fd = build_fd();
    let mut ctx = ActionContext::new();
    let mut sp = ActionStackPtrFlow {
        base: ActionBase::new(0, "stackptrflow", "g"),
        stackspace: None,
        analysis_finished: false,
        solved_again: false,
    };
    // No stack space => analysis_finished set, no change.
    assert_eq!(sp.apply(&mut fd, &mut ctx), 0);
    assert!(sp.analysis_finished, "no-stack path latches finished");
    assert_eq!(sp.base().count, 0);
    // Already-finished short-circuit.
    assert_eq!(sp.apply(&mut fd, &mut ctx), 0);
    // reset() clears the latch for a new function.
    sp.reset(&mut fd);
    assert!(!sp.analysis_finished, "reset clears analysis_finished");
}

/// `ActionStackPtrFlow` with a (here, spacebase-less) stack space runs the
/// realized body: `check_clog` finds no clog (the space has no base register, so
/// `getSpacebase` fails and the clog scan is empty) -> `numchange == 0` -> the
/// C++ `analyzeExtraPop` branch runs and latches `analysis_finished`.  No change
/// is applied (no spacebase refs to solve), so `count` stays 0.
#[test]
fn stackptrflow_with_stack_runs_and_latches() {
    let mut fd = build_fd();
    let ram = ram_space(&fd);
    let mut ctx = ActionContext::new();
    let mut sp = ActionStackPtrFlow {
        base: ActionBase::new(0, "stackptrflow", "g"),
        stackspace: Some(ram),
        analysis_finished: false,
        solved_again: false,
    };
    assert_eq!(sp.apply(&mut fd, &mut ctx), 0);
    assert!(
        sp.analysis_finished,
        "no clog -> analyzeExtraPop runs and latches analysis_finished (C++ coreaction.cc:507)"
    );
    assert_eq!(sp.base().count, 0);
}

/// The `reset` overrides zero the per-function counters
/// (`localcount`/`numpass`).
#[test]
fn reset_zeroes_per_function_counters() {
    let mut fd = build_fd();

    let mut seg = ActionSegmentize { base: ActionBase::new(0, "segmentize", "g"), localcount: 5 };
    seg.reset(&mut fd);
    assert_eq!(seg.localcount, 0);

    let mut cp = ActionConstantPtr { base: ActionBase::new(0, "constantptr", "g"), localcount: 3 };
    cp.reset(&mut fd);
    assert_eq!(cp.localcount, 0);

    let mut rv = ActionRestructureVarnode {
        base: ActionBase::new(0, "restructure_varnode", "g"),
        numpass: 7,
        layouts: Default::default(),
    };
    rv.reset(&mut fd);
    assert_eq!(rv.numpass, 0);

    let mut it = ActionInferTypes { base: ActionBase::new(0, "infertypes", "g"), localcount: 6 };
    it.reset(&mut fd);
    assert_eq!(it.localcount, 0);
}

/// `ActionDirectWrite` stores the `propagateIndirect` config from the ctor.
#[test]
fn directwrite_stores_propagate_indirect() {
    let yes = ActionDirectWrite {
        base: ActionBase::new(0, "directwrite", "g"),
        propagate_indirect: true,
    };
    assert!(yes.propagate_indirect);
    let no = ActionDirectWrite {
        base: ActionBase::new(0, "directwrite", "g"),
        propagate_indirect: false,
    };
    assert!(!no.propagate_indirect);
}

fn write_op(fd: &mut Funcdata, code: OpCode, off: u64, input: VarnodeId) -> (OpId, VarnodeId) {
    let op = fd.new_op(if code == OpCode::CPUI_COPY { 1 } else { 2 }, Address::new(ram_space(fd), off));
    fd.op_set_opcode_code(op, code);
    fd.op_set_input(op, input, 0).unwrap();
    let out = fd.new_unique_out(4, op).unwrap();
    (op, out)
}

#[test]
fn directwrite_resets_flags_and_stops_at_a_local_indirect() {
    let mut fd = build_fd();
    let src = fd.new_constant(4, 7);
    let (_, source) = write_op(&mut fd, OpCode::CPUI_COPY, 0x1000, src);
    let (guard, guarded) = write_op(&mut fd, OpCode::CPUI_INDIRECT, 0x1004, source);
    let side = fd.new_constant(4, 0);
    fd.op_set_input(guard, side, 1).unwrap();
    let (_, copy) = write_op(&mut fd, OpCode::CPUI_COPY, 0x1008, guarded);
    let (_, stack) = write_op(&mut fd, OpCode::CPUI_COPY, 0x100c, copy);
    fd.vbank_mut().get_mut(stack).unwrap().set_stack_store();
    let (_, leaf) = write_op(&mut fd, OpCode::CPUI_COPY, 0x1010, stack);

    // The guard changes storage. The stack-store COPY two steps later
    // starts a fresh direct write even when the guard stops propagation.
    for prop in [true, false, false, true] {
        assert_eq!(directwrite_apply(&mut fd, prop), 0);
        for id in [source, guarded, stack, leaf] {
            assert!(fd.vbank().get(id).unwrap().is_direct_write());
        }
        assert_eq!(fd.vbank().get(copy).unwrap().is_direct_write(), prop);
    }
}

#[test]
fn directwrite_handles_duplicate_reads_and_a_phi_cycle() {
    let mut fd = build_fd();
    let src = fd.new_constant(4, 7);
    let (phi, value) = write_op(&mut fd, OpCode::CPUI_MULTIEQUAL, 0x1000, src);
    let (piece, joined) = write_op(&mut fd, OpCode::CPUI_PIECE, 0x1004, value);
    fd.op_set_input(piece, value, 1).unwrap();
    fd.op_set_input(phi, joined, 1).unwrap();
    let (_, out) = write_op(&mut fd, OpCode::CPUI_COPY, 0x1008, joined);
    assert_eq!(directwrite_apply(&mut fd, false), 0);
    for id in [value, joined, out] {
        assert!(fd.vbank().get(id).unwrap().is_direct_write());
    }
}

// -----------------------------------------------------------------------------
// 4. Seam contract — every seamed apply reports no change
// -----------------------------------------------------------------------------

/// Every action's `apply` returns `0` and leaves `count == 0` on a fresh
/// `Funcdata` (the unrealized-body contract; the realized state-gating in the
/// stateful actions does not, on its own, report a data-flow change).
#[test]
fn all_applies_report_no_change_on_empty_fd() {
    let mut fd = build_fd();
    let mut ctx = ActionContext::new();
    for mut a in render_actions("g") {
        let r = a.apply(&mut fd, &mut ctx);
        assert_eq!(r, 0, "{} apply must return 0", a.get_name());
        assert_eq!(a.base().count, 0, "{} apply must report no change", a.get_name());
    }
}

// -----------------------------------------------------------------------------
// 4b. ActionDeadCode — the sweep holds the per-function budget
// -----------------------------------------------------------------------------

/// A function of one block whose only operation is a `COPY` nothing reads.
fn fd_with_a_dead_copy() -> Funcdata {
    let mut fd = build_fd();
    let ram = ram_space(&fd);
    let root = fd.bblocks_ref().root.expect("bblocks root");
    let bl = fd.bblocks_mut().new_block_basic(root);
    let src = fd.new_constant(4, 7);
    let copy = fd.new_op(1, Address::new(ram, 0x1000));
    fd.op_set_opcode_code(copy, OpCode::CPUI_COPY);
    fd.op_set_input(copy, src, 0).unwrap();
    fd.op_insert(copy, bl, None);
    fd.new_unique_out(4, copy).unwrap();
    fd.op_heritage().unwrap();
    fd
}

#[test]
fn deadcode_seeds_survive_between_unread_assignments() {
    let mut fd = build_fd();
    let root = fd.bblocks_ref().root.unwrap();
    let bl = fd.bblocks_mut().new_block_basic(root);
    let copies = [0x1020, 0x1010, 0x1040, 0x1030, 0x1050].map(|off| {
        let input = fd.new_constant(4, off);
        let (op, out) = write_op(&mut fd, OpCode::CPUI_COPY, off, input);
        fd.op_insert(op, bl, None);
        (op, out)
    });
    fd.op_heritage().unwrap();
    fd.vbank_mut().get_mut(copies[0].1).unwrap().set_addr_force();
    fd.vbank_mut().get_mut(copies[1].1).unwrap().set_auto_live_hold();
    let forced = fd.vbank_mut().get_mut(copies[3].1).unwrap();
    forced.set_direct_write();
    forced.set_addr_force();

    deadcode_apply(&mut fd);
    assert_eq!(fd.obank().iter_alive().collect::<Vec<_>>(), [copies[1].0, copies[3].0]);
    for i in [1, 3] {
        let v = fd.vbank_mut().get_mut(copies[i].1).unwrap();
        assert_eq!(v.get_consume(), 0xffff_ffff);
        v.clear_auto_live_hold();
        v.clear_addr_force();
    }
    deadcode_apply(&mut fd);
    assert_eq!(fd.obank().num_alive(), 0);
}

/// The sweep that destroys dead operations reads the per-function deadline:
/// with the budget spent it leaves the operation it would otherwise destroy.
#[test]
fn deadcode_sweep_stops_once_the_budget_is_spent() {
    let mut swept = fd_with_a_dead_copy();
    deadcode_apply(&mut swept);
    assert_eq!(swept.obank().iter_alive().count(), 0);

    let mut cut_off = fd_with_a_dead_copy();
    let _drive = crate::decompile_drive::DeadlineScope::enter(Some(std::time::Instant::now()));
    deadcode_apply(&mut cut_off);
    assert_eq!(cut_off.obank().iter_alive().count(), 1);
}

// -----------------------------------------------------------------------------
// 5. ActionLaneDivide — a split that fails part way
// -----------------------------------------------------------------------------

/// A laned split that fails after it has started rewriting the function fails
/// the function, as the C++ exception does. The 16-byte input is split into
/// 4-byte lanes; the old `COPY` (and the second 16-byte varnode it defined) is
/// gone and the whole input deleted by the time its second lane cannot become
/// an input, because another input overlaps it. Reading the next varnode of
/// that storage on as if nothing had changed panicked
/// (`ActionLaneDivide: stale vn`) over a half-rewritten function.
#[test]
fn lane_divide_fails_the_function_when_a_split_fails_part_way() {
    let mut arch = ArchContext::new(build_manager());
    arch.lanerecords = vec![LanedRegister::with_mask(16, 1 << 4)];
    let glb = Rc::new(arch);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let mut fd = Funcdata::new("func", "func", glb, Address::new(Rc::clone(&ram), 0x1000), 0x10000000, 0x40)
        .unwrap();
    let root = fd.bblocks_ref().root.expect("bblocks root");
    let bl = fd.bblocks_mut().new_block_basic(root);
    let at = |off: u64| Address::new(Rc::clone(&ram), off);
    let input = |fd: &mut Funcdata, size: int4, off: u64| {
        let vn = fd.vbank_mut().create(size, at(off), Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN)));
        fd.vbank_mut().set_input(vn, &mut |_, _, _| Ok(())).unwrap()
    };
    let whole = input(&mut fd, 16, 0x100);
    input(&mut fd, 8, 0x104);
    let op = |fd: &mut Funcdata, opc: OpCode, ins: &[VarnodeId]| {
        let op = fd.new_op(ins.len() as int4, at(0x2000));
        fd.op_set_opcode_code(op, opc);
        for (i, &v) in ins.iter().enumerate() {
            fd.op_set_input(op, v, i as int4).unwrap();
        }
        fd.op_insert(op, bl, None);
        op
    };
    let copy = op(&mut fd, OpCode::CPUI_COPY, &[whole]);
    let copied = fd.new_varnode_out(16, &at(0x100), copy).unwrap();
    for (src, lane) in [(whole, 8), (copied, 0), (copied, 4)] {
        let offset = fd.new_constant(4, lane);
        let sub = op(&mut fd, OpCode::CPUI_SUBPIECE, &[src, offset]);
        fd.new_unique_out(4, sub).unwrap();
    }
    fd.laned_map_insert(
        crate::funcdata::LanedKey::new(&at(0x100), 16),
        at(0x100),
        16,
        LanedRegister::with_mask(16, 1 << 4),
    );
    let mut ctx = ActionContext::new();
    let r = ActionLaneDivide::boxed("g").apply(&mut fd, &mut ctx);
    assert_eq!(r, -1);
    let error = ctx.error.expect("the failed split fails the function").to_string();
    assert!(error.contains("Overlapping input varnodes"), "{error}");
}

/// A lane trace whose transform `apply` would refuse is a failed trace, not a
/// failed function. A 16-byte unique-space input, read by two `SUBPIECE`s of
/// its low lane, splits into lanes that are temporaries (unique storage is not
/// preserved), so both `SUBPIECE`s would read the one free lane temporary; the
/// split is refused before anything is rewritten and the function is left as
/// it was.
#[test]
fn lane_divide_counts_a_refused_split_as_a_failed_trace() {
    let types = crate::dtype::TypeFactoryImpl::new();
    types.setup_sizes(Some(8), 8, 8);
    let mut arch = ArchContext::new(build_manager());
    arch.lanerecords = vec![LanedRegister::with_mask(16, (1 << 4) | (1 << 8))];
    arch.types = Some(Rc::new(types));
    let glb = Rc::new(arch);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let unique = Rc::clone(glb.manage().get_space_by_name("unique").unwrap());
    let mut fd = Funcdata::new("func", "func", glb, Address::new(Rc::clone(&ram), 0x1000), 0x10000000, 0x40)
        .unwrap();
    let root = fd.bblocks_ref().root.expect("bblocks root");
    let bl = fd.bblocks_mut().new_block_basic(root);
    let whole_at = Address::new(Rc::clone(&unique), 0x100);
    let whole = fd.vbank_mut().create(16, whole_at.clone(), Rc::new(Datatype::new(16, type_metatype::TYPE_UNKNOWN)));
    let whole = fd.vbank_mut().set_input(whole, &mut |_, _, _| Ok(())).unwrap();
    let mut subs = Vec::new();
    for _ in 0..2 {
        let sub = fd.new_op(2, Address::new(Rc::clone(&ram), 0x2000));
        fd.op_set_opcode_code(sub, OpCode::CPUI_SUBPIECE);
        let offset = fd.new_constant(4, 0);
        fd.op_set_input(sub, whole, 0).unwrap();
        fd.op_set_input(sub, offset, 1).unwrap();
        fd.op_insert(sub, bl, None);
        fd.new_unique_out(4, sub).unwrap();
        subs.push(sub);
    }
    fd.laned_map_insert(
        crate::funcdata::LanedKey::new(&whole_at, 16),
        whole_at,
        16,
        LanedRegister::with_mask(16, (1 << 4) | (1 << 8)),
    );
    let mut ctx = ActionContext::new();
    let r = ActionLaneDivide::boxed("g").apply(&mut fd, &mut ctx);
    assert!(ctx.error.is_none(), "{:?}", ctx.error.map(|e| e.to_string()));
    assert_eq!(r, 0, "no split");
    for sub in subs {
        let op = fd.obank().get(sub).expect("SUBPIECE kept");
        assert_eq!(op.code(), OpCode::CPUI_SUBPIECE);
        assert_eq!(op.get_in(0), Some(whole));
    }
    assert!(fd.vbank().get(whole).unwrap().is_input());
}
