//! Tests for the Action/Rule engine (`action.rs`).
//!
//! The mini-pipeline below builds a real [`Funcdata`] with hand-made ops and
//! exercises the load-bearing behaviours the port must reproduce exactly:
//! per-opcode dispatch *order*, the opcode-change `rule_index`-to-0 re-zero,
//! the `rule_repeatapply` fixpoint loop, the [`ActionRestartGroup`] restart
//! loop, and the [`ActionGroupList`] filtered-clone parity (two different root
//! actions derived from one spec tree).

use std::cell::RefCell;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
};
use kuna_num::opcodes::OpCode;

use super::*;
use crate::context::{ArchContext, TypeOp};

// -----------------------------------------------------------------------------
// Harness: a Funcdata with hand-built ops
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

fn ram_addr(fd: &Funcdata, off: u64) -> Address {
    let ram = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
    Address::new(ram, off)
}

/// Make a live op with the given opcode at the given ram offset, returning its id.
fn make_op(fd: &mut Funcdata, off: u64, opc: OpCode) -> OpId {
    let pc = ram_addr(fd, off);
    let id = fd.obank_mut().create_at(0, pc);
    fd.obank_mut().mark_alive(id);
    fd.obank_mut().change_opcode(id, TypeOp::new(opc, 0, format!("{opc:?}")));
    id
}

// -----------------------------------------------------------------------------
// Test rules — interior-mutable logs so we can observe dispatch
// -----------------------------------------------------------------------------

type Log = Rc<RefCell<Vec<String>>>;

/// A rule that records its name + the op it was offered, never changing anything.
struct LogRule {
    tag: String,
    log: Log,
    group: &'static str,
}

impl Rule for LogRule {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let opc = data.obank().get(op).unwrap().code();
        self.log.borrow_mut().push(format!("{}:{:?}", self.tag, opc));
        0
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_COPY, OpCode::CPUI_INT_ADD]
    }
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if grouplist.contains(self.group) {
            Some(Box::new(LogRule { tag: self.tag.clone(), log: self.log.clone(), group: self.group }))
        } else {
            None
        }
    }
}

/// A rule that, on its FIRST encounter with a COPY, rewrites it to INT_ADD
/// (returning 1).  Used to test the opcode-change re-zero in `process_op`.
struct MorphRule {
    log: Log,
    fired: Rc<RefCell<bool>>,
}

impl Rule for MorphRule {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let opc = data.obank().get(op).unwrap().code();
        self.log.borrow_mut().push(format!("morph_sees:{opc:?}"));
        if opc == OpCode::CPUI_COPY && !*self.fired.borrow() {
            *self.fired.borrow_mut() = true;
            data.obank_mut().change_opcode(op, TypeOp::new(OpCode::CPUI_INT_ADD, 0, "INT_ADD"));
            return 1; // changed the opcode -> must return non-zero
        }
        0
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_COPY, OpCode::CPUI_INT_ADD]
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(MorphRule { log: self.log.clone(), fired: self.fired.clone() }))
    }
}

/// A leaf action that increments `count` `budget` times, then stops (used to
/// drive `rule_repeatapply` and the group sequence).
struct CountdownAction {
    base: ActionBase,
    budget: Rc<RefCell<i32>>,
    log: Log,
    tag: String,
}

impl CountdownAction {
    fn boxed(group: &str, name: &str, budget: Rc<RefCell<i32>>, log: Log) -> Box<dyn Action> {
        Box::new(CountdownAction {
            base: ActionBase::new(0, name, group),
            budget,
            log,
            tag: name.to_string(),
        })
    }
}

impl Action for CountdownAction {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        self.log.borrow_mut().push(self.tag.clone());
        let mut b = self.budget.borrow_mut();
        if *b > 0 {
            *b -= 1;
            self.base.count += 1; // signal a change
        }
        0
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if grouplist.contains(&self.base.basegroup) {
            Some(Box::new(CountdownAction {
                base: self.base.clone(),
                budget: self.budget.clone(),
                log: self.log.clone(),
                tag: self.tag.clone(),
            }))
        } else {
            None
        }
    }
}

/// A leaf action that requests a restart on its first apply only.  Drives the
/// [`ActionRestartGroup`] loop.
struct RestartOnceAction {
    base: ActionBase,
    requests_left: Rc<RefCell<i32>>,
    log: Log,
}

impl Action for RestartOnceAction {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        let n = *self.requests_left.borrow();
        self.log.borrow_mut().push(format!("restart_action(left={n})"));
        if n > 0 {
            *self.requests_left.borrow_mut() -= 1;
            data.set_restart_pending(true);
        }
        0
    }
    fn clone_filtered(&self, _g: &ActionGroupList) -> Option<Box<dyn Action>> {
        Some(Box::new(RestartOnceAction {
            base: self.base.clone(),
            requests_left: self.requests_left.clone(),
            log: self.log.clone(),
        }))
    }
}

/// A leaf action that reports partial completion (`-1`) on its first apply and
/// completes on the next one.  Drives the group's pause/resume state.
struct PauseOnceAction {
    base: ActionBase,
    paused: Rc<RefCell<bool>>,
    log: Log,
}

impl Action for PauseOnceAction {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn apply(&mut self, _data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        self.log.borrow_mut().push("pause".to_string());
        if !*self.paused.borrow() {
            *self.paused.borrow_mut() = true;
            return -1;
        }
        0
    }
    fn clone_filtered(&self, _g: &ActionGroupList) -> Option<Box<dyn Action>> {
        Some(Box::new(PauseOnceAction {
            base: self.base.clone(),
            paused: self.paused.clone(),
            log: self.log.clone(),
        }))
    }
}

// -----------------------------------------------------------------------------
// Worked dummy rule for the module docs (a real, minimal const-fold shape)
// -----------------------------------------------------------------------------

/// The documented worked example: a minimal rule that operates only on
/// `INT_ADD`, never mutates (so it is safe to run anywhere), and registers
/// against the `"analysis"` group.  This is the shape W5 rules copy.
pub struct DummyConstFold;

impl Rule for DummyConstFold {
    fn apply_op(&mut self, _op: OpId, _data: &mut Funcdata) -> int4 {
        0 // a real rule would fold and return 1
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_ADD]
    }
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if grouplist.contains("analysis") {
            Some(Box::new(DummyConstFold))
        } else {
            None
        }
    }
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[test]
fn perop_registration_is_insertion_order() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    for tag in ["A", "B", "C"] {
        pool.add_rule(
            RuleState::new("analysis", 0, tag),
            Box::new(LogRule { tag: tag.to_string(), log: log.clone(), group: "analysis" }),
        );
    }
    // Each registered rule lists COPY and INT_ADD; both per-op lists must be in
    // registration order A,B,C.
    assert_eq!(pool.perop_names(OpCode::CPUI_COPY), vec!["A", "B", "C"]);
    assert_eq!(pool.perop_names(OpCode::CPUI_INT_ADD), vec!["A", "B", "C"]);
    // A rule on an opcode it didn't register for sees nothing.
    assert!(pool.perop_names(OpCode::CPUI_STORE).is_empty());
}

#[test]
fn pool_dispatches_each_op_through_every_rule_in_order() {
    let mut fd = build_fd();
    // Two ops: a COPY then an INT_ADD (distinct addresses -> optree order).
    make_op(&mut fd, 0x1000, OpCode::CPUI_COPY);
    make_op(&mut fd, 0x1004, OpCode::CPUI_INT_ADD);

    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut pool = ActionPool::new(0, "pool");
    for tag in ["A", "B"] {
        pool.add_rule(
            RuleState::new("analysis", 0, tag),
            Box::new(LogRule { tag: tag.to_string(), log: log.clone(), group: "analysis" }),
        );
    }
    let mut ctx = ActionContext::new();
    let res = pool.apply(&mut fd, &mut ctx);
    assert_eq!(res, 0);
    // op1 (COPY): A then B; op2 (INT_ADD): A then B.
    assert_eq!(
        *log.borrow(),
        vec!["A:CPUI_COPY", "B:CPUI_COPY", "A:CPUI_INT_ADD", "B:CPUI_INT_ADD"]
    );
}

#[test]
fn opcode_change_rezeros_rule_index() {
    // A pool: [Morph, Log].  Morph turns the COPY into INT_ADD and returns 1,
    // which must reset rule_index to 0 -> the whole list re-runs against the
    // NEW opcode (so Morph sees INT_ADD, then Log sees INT_ADD).  Without the
    // re-zero we would only see Log once on the COPY's stale list.
    let mut fd = build_fd();
    make_op(&mut fd, 0x1000, OpCode::CPUI_COPY);

    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let fired = Rc::new(RefCell::new(false));
    let mut pool = ActionPool::new(0, "pool");
    pool.add_rule(
        RuleState::new("analysis", 0, "morph"),
        Box::new(MorphRule { log: log.clone(), fired: fired.clone() }),
    );
    pool.add_rule(
        RuleState::new("analysis", 0, "log"),
        Box::new(LogRule { tag: "log".into(), log: log.clone(), group: "analysis" }),
    );

    let mut ctx = ActionContext::new();
    assert_eq!(pool.apply(&mut fd, &mut ctx), 0);
    // 1. morph sees COPY, rewrites -> INT_ADD, returns 1, rule_index reset to 0.
    // 2. morph sees INT_ADD (no change, fired latch set).
    // 3. log sees INT_ADD.
    assert_eq!(
        *log.borrow(),
        vec!["morph_sees:CPUI_COPY", "morph_sees:CPUI_INT_ADD", "log:CPUI_INT_ADD"]
    );
}

#[test]
fn repeated_rule_breaks_resume_after_a_retired_op_and_refresh_successors() {
    #[derive(Clone)]
    struct Stop {
        at: OpId,
        visits: Rc<RefCell<Vec<OpId>>>,
    }

    impl Rule for Stop {
        fn apply_op(&mut self, op: OpId, _: &mut Funcdata) -> int4 {
            self.visits.borrow_mut().push(op);
            int4::from(op == self.at)
        }
        fn get_op_list(&self) -> Vec<OpCode> {
            vec![OpCode::CPUI_COPY]
        }
        fn clone_rule(&self, _: &ActionGroupList) -> Option<Box<dyn Rule>> {
            Some(Box::new(self.clone()))
        }
    }

    let mut fd = build_fd();
    let before = make_op(&mut fd, 0x1000, OpCode::CPUI_COPY);
    let retired = make_op(&mut fd, 0x1004, OpCode::CPUI_COPY);
    fd.obank_mut().mark_dead(retired);
    let at = make_op(&mut fd, 0x1008, OpCode::CPUI_COPY);
    let after = make_op(&mut fd, 0x1010, OpCode::CPUI_COPY);
    let mut pool = ActionPool::new(0, "pool");
    let visits = Rc::new(RefCell::new(Vec::new()));
    for name in ["first", "second"] {
        pool.add_rule(
            RuleState::new("analysis", 0, name),
            Box::new(Stop { at, visits: Rc::clone(&visits) }),
        );
        assert!(pool.set_break_point(breakflags::tmpbreak_action, name));
    }
    let mut ctx = ActionContext::new();
    assert_eq!(pool.perform(&mut fd, &mut ctx), -1);
    assert_eq!(*visits.borrow(), [before, before, at]);
    // A new op before the retired key is behind the cursor, even on resume.
    make_op(&mut fd, 0x1002, OpCode::CPUI_COPY);
    assert_eq!(pool.perform(&mut fd, &mut ctx), -1);
    assert_eq!(*visits.borrow(), [before, before, at, at]);
    let inserted = make_op(&mut fd, 0x100c, OpCode::CPUI_COPY);
    assert_eq!(pool.perform(&mut fd, &mut ctx), 2);
    assert_eq!(*visits.borrow(), [before, before, at, at, inserted, inserted, after, after]);
}

#[test]
fn dead_op_is_skipped_and_destroyed() {
    // A pool over two ops where the first is already dead.  process_op must
    // skip the dead op, destroy it (opDeadAndGone), and dispatch only to the
    // live one.
    let mut fd = build_fd();
    let dead = make_op(&mut fd, 0x1000, OpCode::CPUI_COPY);
    fd.obank_mut().mark_dead(dead); // back to the dead list, dead flag set
    make_op(&mut fd, 0x1004, OpCode::CPUI_INT_ADD);
    assert_eq!(fd.obank().iter_all().count(), 2);

    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut pool = ActionPool::new(0, "pool");
    pool.add_rule(
        RuleState::new("analysis", 0, "A"),
        Box::new(LogRule { tag: "A".into(), log: log.clone(), group: "analysis" }),
    );
    let mut ctx = ActionContext::new();
    assert_eq!(pool.apply(&mut fd, &mut ctx), 0);
    // Only the live INT_ADD was dispatched.
    assert_eq!(*log.borrow(), vec!["A:CPUI_INT_ADD"]);
    // The dead op was destroyed (opDeadAndGone removed it from the optree).
    assert_eq!(fd.obank().iter_all().count(), 1);
}

#[test]
fn group_applies_actions_in_sequence() {
    let mut fd = build_fd();
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let budget = Rc::new(RefCell::new(0));
    let mut group = ActionGroup::new(0, "grp");
    group.add_action(CountdownAction::boxed("g", "one", budget.clone(), log.clone()));
    group.add_action(CountdownAction::boxed("g", "two", budget.clone(), log.clone()));
    group.add_action(CountdownAction::boxed("g", "three", budget.clone(), log.clone()));

    let mut ctx = ActionContext::new();
    assert_eq!(group.apply(&mut fd, &mut ctx), 0);
    assert_eq!(*log.borrow(), vec!["one", "two", "three"]);
}

#[test]
fn a_group_returning_partial_completion_is_mid_at_the_paused_child() {
    // A group entered through `apply` (not `perform`) must record the pause on
    // itself, so its caller resumes at the child that stopped instead of
    // replaying the list.  `ActionRestartGroup` is such a caller; the flag is
    // the framework invariant that makes a partial-completion pause resumable.
    let mut fd = build_fd();
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let paused = Rc::new(RefCell::new(false));
    let budget = Rc::new(RefCell::new(0));
    let mut group = ActionGroup::new(0, "grp");
    group.add_action(Box::new(PauseOnceAction {
        base: ActionBase::new(0, "pause", "g"),
        paused: paused.clone(),
        log: log.clone(),
    }));
    group.add_action(CountdownAction::boxed("g", "after", budget, log.clone()));

    let mut ctx = ActionContext::new();
    assert_eq!(group.apply(&mut fd, &mut ctx), -1);
    assert_eq!(group.base.status, statusflags::status_mid);
    assert_eq!(group.state, 0, "the group stopped at the paused child");
    assert_eq!(group.apply(&mut fd, &mut ctx), 0);
    assert_eq!(*log.borrow(), vec!["pause", "pause", "after"]);
}

#[test]
fn repeatapply_loops_until_no_change() {
    // A repeatapply group with one countdown action of budget 3 must apply it
    // until it stops signalling a change: 3 changing passes + 1 final no-change
    // pass = 4 applies.
    let mut fd = build_fd();
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let budget = Rc::new(RefCell::new(3));
    let mut group = ActionGroup::new(ruleflags::rule_repeatapply, "grp");
    group.add_action(CountdownAction::boxed("g", "act", budget.clone(), log.clone()));

    let mut ctx = ActionContext::new();
    let total = group.perform(&mut fd, &mut ctx);
    assert_eq!(*log.borrow(), vec!["act", "act", "act", "act"]);
    // The group counts 3 changes (one per budget tick).
    assert_eq!(total, 3);
}

#[test]
fn restart_group_reruns_on_restart_pending() {
    // requests_left=2: the action requests a restart twice, so the group body
    // runs three times (initial + 2 restarts), then settles.  maxrestarts=5 is
    // generous enough not to trip.
    let mut fd = build_fd();
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let requests_left = Rc::new(RefCell::new(2));
    let mut rg = ActionRestartGroup::new(ruleflags::rule_onceperfunc, "universal", 5);
    rg.add_action(Box::new(RestartOnceAction {
        base: ActionBase::new(0, "ra", "base"),
        requests_left: requests_left.clone(),
        log: log.clone(),
    }));

    let mut ctx = ActionContext::new();
    // This test exercises the restart RE-RUN path, which is gated on re-flow
    // availability; enable it (the decompile drive sets this when the flow
    // environment is threaded in).
    ctx.can_reflow = true;
    assert_eq!(rg.apply(&mut fd, &mut ctx), 0);
    assert_eq!(
        *log.borrow(),
        vec![
            "restart_action(left=2)",
            "restart_action(left=1)",
            "restart_action(left=0)"
        ]
    );
    assert!(!fd.has_restart_pending());
}

#[test]
fn restart_group_honors_maxrestarts() {
    // The action always requests a restart (requests_left huge); maxrestarts=2
    // caps it: body runs initial + 2 restarts = 3 times, then the "Exceeded
    // maximum restarts" warning fires and the loop ends.
    let mut fd = build_fd();
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let requests_left = Rc::new(RefCell::new(1000));
    let mut rg = ActionRestartGroup::new(ruleflags::rule_onceperfunc, "universal", 2);
    rg.add_action(Box::new(RestartOnceAction {
        base: ActionBase::new(0, "ra", "base"),
        requests_left: requests_left.clone(),
        log: log.clone(),
    }));

    let mut ctx = ActionContext::new();
    // This test exercises the restart RE-RUN path, which is gated on re-flow
    // availability; enable it (the decompile drive sets this when the flow
    // environment is threaded in).
    ctx.can_reflow = true;
    assert_eq!(rg.apply(&mut fd, &mut ctx), 0);
    assert_eq!(log.borrow().len(), 3);
    assert!(ctx
        .warnings
        .messages
        .iter()
        .any(|m| m.contains("Exceeded maximum restarts")));
}

// NOTE: the `is_jumptable_recovery_on()` suppression branch in
// `ActionRestartGroup::apply` (C++ "Don't restart within jumptable recovery")
// is transcribed faithfully but cannot be unit-tested from a pure-W3 harness:
// the `jumptablerecovery_on` flag (0x100) has no public W3 setter — in C++ it is
// set internally by `Funcdata::stageJumpTable` (W7+).  `set_jumptable_recovery`
// toggles the *other* flag (`jumptablerecovery_dont`, the flow-analysis gate),
// not the recovery-active flag the branch reads.  A W7 integration test can
// cover it once jump-table recovery is wired up.

// -----------------------------------------------------------------------------
// Group-filter parity: derive two root actions from one spec tree
// -----------------------------------------------------------------------------

/// Build a universal tree of three pools/actions whose groups are
/// `alpha`/`beta`/`gamma`, so a grouplist selects a subset.
fn build_demo_universal(log: &Log) -> Box<dyn Action> {
    let mut root = ActionRestartGroup::new(ruleflags::rule_onceperfunc, "universal", 1);

    // A leaf action in group "alpha".
    root.add_action(CountdownAction::boxed("alpha", "leaf_alpha", Rc::new(RefCell::new(0)), log.clone()));

    // A pool with a "beta" rule and a "gamma" rule.
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    pool.add_rule(
        RuleState::new("beta", 0, "rule_beta"),
        Box::new(LogRule { tag: "rule_beta".into(), log: log.clone(), group: "beta" }),
    );
    pool.add_rule(
        RuleState::new("gamma", 0, "rule_gamma"),
        Box::new(LogRule { tag: "rule_gamma".into(), log: log.clone(), group: "gamma" }),
    );
    root.add_action(Box::new(pool));

    // A nested group in "gamma" that itself holds a "beta" leaf.
    let mut inner = ActionGroup::new(0, "inner");
    inner.add_action(CountdownAction::boxed("beta", "leaf_beta", Rc::new(RefCell::new(0)), log.clone()));
    root.add_action(Box::new(inner));

    Box::new(root)
}

#[test]
fn filtered_clone_selects_group_members() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let universal = build_demo_universal(&log);

    // Root A: only "alpha" + "beta".
    let gl_a = ActionGroupList::from_names(["alpha", "beta"]);
    let root_a = universal.clone_filtered(&gl_a).expect("alpha/beta survives");
    // Root B: only "gamma".
    let gl_b = ActionGroupList::from_names(["gamma"]);
    let root_b = universal.clone_filtered(&gl_b).expect("gamma survives");

    // Walk each root naming the surviving leaves/rules (by running it).
    let names_a = run_and_collect(root_a, &log);
    let names_b = run_and_collect(root_b, &log);

    // A keeps: leaf_alpha (alpha), rule_beta (beta), leaf_beta (beta inside the
    // inner group).  The inner group survives because leaf_beta does; rule_gamma
    // and leaf_alpha-only-in-other-group are filtered.
    assert!(names_a.contains(&"leaf_alpha".to_string()));
    assert!(names_a.iter().any(|n| n.starts_with("rule_beta")));
    assert!(names_a.contains(&"leaf_beta".to_string()));
    assert!(!names_a.iter().any(|n| n.starts_with("rule_gamma")));

    // B keeps only rule_gamma; the inner group (only beta member) wholly drops,
    // and leaf_alpha drops.
    assert!(names_b.iter().any(|n| n.starts_with("rule_gamma")));
    assert!(!names_b.contains(&"leaf_alpha".to_string()));
    assert!(!names_b.iter().any(|n| n.starts_with("rule_beta")));
    assert!(!names_b.contains(&"leaf_beta".to_string()));
}

#[test]
fn default_groups_match_cpp_member_lists() {
    let mut db = ActionDatabase::new();
    build_default_groups(&mut db);

    // Spot-check membership exactly against coreaction.cc:5675.
    let decompile = db.get_group("decompile").unwrap();
    assert!(decompile.contains("base"));
    assert!(decompile.contains("canonicalcompare"));
    assert!(decompile.contains("presentcompare"));
    assert!(decompile.contains("conditionalexe"));
    assert!(!decompile.contains("noproto")); // jumptable-only

    let jumptable = db.get_group("jumptable").unwrap();
    assert!(jumptable.contains("noproto"));
    assert!(jumptable.contains("normalizebranches"));
    assert!(!jumptable.contains("presentcompare")); // decompile-only

    let register = db.get_group("register").unwrap();
    // register = { base, analysis, canonicalcompare, subvar }
    assert!(register.contains("base"));
    assert!(register.contains("analysis"));
    assert!(register.contains("canonicalcompare"));
    assert!(register.contains("subvar"));
    assert!(!register.contains("deadcode"));

    let firstpass = db.get_group("firstpass").unwrap();
    assert!(firstpass.contains("base"));
    assert!(!firstpass.contains("analysis"));

    // A missing group errors.
    assert!(db.get_group("nope").is_err());
}

#[test]
fn database_derives_distinct_roots_from_one_universal() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut db = ActionDatabase::new();
    db.set_universal(build_demo_universal(&log));
    db.set_group("root_ab", ["alpha", "beta"]);
    db.set_group("root_g", ["gamma"]);

    let root_ab = db.derive_fresh("root_ab").unwrap().expect("alpha/beta survives");
    let root_g = db.derive_fresh("root_g").unwrap().expect("gamma survives");

    // Run each over a tiny function with a COPY+INT_ADD so the pool rules fire,
    // and observe which named rules/actions appear in the log.
    let names_ab = run_and_collect(root_ab, &log);
    let names_g = run_and_collect(root_g, &log);

    assert!(names_ab.contains(&"leaf_alpha".to_string()));
    assert!(names_ab.iter().any(|n| n.starts_with("rule_beta")));
    assert!(names_ab.contains(&"leaf_beta".to_string()));
    assert!(!names_ab.iter().any(|n| n.starts_with("rule_gamma")));

    assert!(names_g.iter().any(|n| n.starts_with("rule_gamma")));
    assert!(!names_g.contains(&"leaf_alpha".to_string()));
    assert!(!names_g.iter().any(|n| n.starts_with("rule_beta")));
    assert!(!names_g.contains(&"leaf_beta".to_string()));
}

/// Run a derived root over a small function and return the distinct log lines.
fn run_and_collect(mut root: Box<dyn Action>, log: &Log) -> Vec<String> {
    log.borrow_mut().clear();
    let mut fd = build_fd();
    make_op(&mut fd, 0x1000, OpCode::CPUI_INT_ADD); // a live INT_ADD for the rules
    let mut ctx = ActionContext::new();
    root.reset(&mut fd);
    let _ = root.perform(&mut fd, &mut ctx);
    log.borrow().clone()
}

#[test]
fn set_current_caches_and_exposes_the_root() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut db = ActionDatabase::new();
    db.set_universal(build_demo_universal(&log));
    db.set_group("root_g", ["gamma"]);

    db.set_current("root_g").unwrap();
    assert_eq!(db.get_current_name(), "root_g");
    assert!(db.get_current().is_some());

    // Run the current action via get_current_mut over a tiny function.
    let mut fd = build_fd();
    make_op(&mut fd, 0x1000, OpCode::CPUI_INT_ADD);
    let mut ctx = ActionContext::new();
    log.borrow_mut().clear();
    {
        let act = db.get_current_mut().expect("current set");
        act.reset(&mut fd);
        let _ = act.perform(&mut fd, &mut ctx);
    }
    // Only the gamma rule survived the filter, and it logs once per INT_ADD.
    assert!(log.borrow().iter().any(|n| n.starts_with("rule_gamma")));
    assert!(!log.borrow().iter().any(|n| n.starts_with("rule_beta")));
    assert!(!log.borrow().contains(&"leaf_alpha".to_string()));

    // A second set_current reuses the cache (deriveAction's "already derived").
    db.set_current("root_g").unwrap();
    assert!(db.get_current().is_some());
}

#[test]
fn dummy_rule_registers_and_dispatches_only_on_its_opcode() {
    // The documented worked example: DummyConstFold is offered only INT_ADD.
    let mut pool = ActionPool::new(0, "pool");
    pool.add_rule(RuleState::new("analysis", 0, "DummyConstFold"), Box::new(DummyConstFold));
    assert_eq!(pool.perop_names(OpCode::CPUI_INT_ADD), vec!["DummyConstFold"]);
    assert!(pool.perop_names(OpCode::CPUI_COPY).is_empty());

    // It survives an "analysis" grouplist and drops otherwise.
    assert!(pool.clone_filtered(&ActionGroupList::from_names(["analysis"])).is_some());
    assert!(pool.clone_filtered(&ActionGroupList::from_names(["other"])).is_none());
}

#[test]
fn repeatapply_deadline_bounds_nonconverging_action() {
    // (kuna decompile-all watchdog) The cooperative per-function deadline must
    // bound a repeatapply loop whose child NEVER stops reporting changes — the
    // exact shape of the stripped-ELF `decompile-all` hang (a `mainloop` child
    // reported one change per iteration forever).  With an already-expired
    // deadline the `Action::perform` repeat gate and the `ActionGroup::apply`
    // scheduling boundary must both bail out after at most one body pass
    // instead of looping on the huge budget.
    let mut fd = build_fd();
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    // A budget so large that, without the deadline, the loop would effectively
    // run forever (1<<30 change-reporting passes).
    let budget = Rc::new(RefCell::new(1 << 30));
    let mut group = ActionGroup::new(ruleflags::rule_repeatapply, "grp");
    group.add_action(CountdownAction::boxed("g", "act", budget.clone(), log.clone()));

    let mut ctx = ActionContext::new();
    ctx.deadline = Some(std::time::Instant::now()); // already expired
    let total = group.perform(&mut fd, &mut ctx);
    // The child applied at most twice (the group body may schedule the first
    // pass before probing, and the repeat gate stops the loop), not 2^30 times.
    assert!(
        log.borrow().len() <= 2,
        "expired deadline must stop the repeatapply loop, got {} applies",
        log.borrow().len()
    );
    // Whatever ran is reported as the change count (the drive then turns the
    // expiry into a per-function error).
    assert!(total <= 2);
}

/// Removes a COPY nothing reads, as dead-op removal does.
struct DeadCopyRule;

impl Rule for DeadCopyRule {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let Some(out) = data.obank().get(op).and_then(|o| o.get_out()) else {
            return 0;
        };
        if !data.vbank().get(out).unwrap().has_no_descend() {
            return 0;
        }
        data.note_dead_removal(op);
        data.op_destroy(op);
        if !data.obank().get(op).unwrap().is_dead() {
            data.obank_mut().mark_dead(op);
        }
        1
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_COPY]
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(DeadCopyRule))
    }
    fn removes_dead_ops(&self) -> bool {
        true
    }
}

/// Logs every INT_XOR it is offered and walks as far as a sub-variable flow.
struct FarLogRule {
    log: Log,
}

impl Rule for FarLogRule {
    fn apply_op(&mut self, _op: OpId, _data: &mut Funcdata) -> int4 {
        self.log.borrow_mut().push("far".into());
        0
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_XOR]
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(FarLogRule { log: self.log.clone() }))
    }
    fn walks_far(&self) -> bool {
        true
    }
}

/// A chain of `n` COPYs, each reading the one before and the last read by
/// nothing, interleaved with `n` INT_ADDs and `n` INT_XORs that have no
/// output. Returns the ops still alive after the pool [dead-copy, log, far]
/// runs to its fixpoint, how many ops the log rule was offered, and how many
/// the far-walking rule was.
fn run_dead_chain(n: u64) -> (Vec<u64>, usize, usize) {
    let mut arch = ArchContext::new(build_manager());
    // This test pins the raw per-offer far-rule body count as a proxy for wave
    // visitation. `rulecache` deliberately replays a decline without entering
    // the body on a hit, so turn it off to isolate offer scheduling.
    arch.rulecache = 0;
    let glb = Rc::new(arch);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let mut fd = Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();
    let mut prev = fd.new_constant(4, 7);
    for i in 0..n {
        let op = make_op(&mut fd, 0x1000 + 0x10 * i, OpCode::CPUI_COPY);
        fd.op_set_all_input(op, &[prev]).unwrap();
        let at = ram_addr(&fd, 0x100 + 8 * i);
        prev = fd.new_varnode_out(4, &at, op).unwrap();
        make_op(&mut fd, 0x1008 + 0x10 * i, OpCode::CPUI_INT_ADD);
        make_op(&mut fd, 0x100c + 0x10 * i, OpCode::CPUI_INT_XOR);
    }
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let far: Log = Rc::new(RefCell::new(Vec::new()));
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    pool.add_rule(RuleState::new("analysis", 0, "earlyremoval"), Box::new(DeadCopyRule));
    pool.add_rule(
        RuleState::new("analysis", 0, "log"),
        Box::new(LogRule { tag: "log".into(), log: log.clone(), group: "analysis" }),
    );
    pool.add_rule(RuleState::new("analysis", 0, "far"), Box::new(FarLogRule { log: far.clone() }));
    let mut ctx = ActionContext::new();
    pool.perform(&mut fd, &mut ctx);
    let alive = fd
        .obank()
        .iter_all()
        .filter(|&(_, id)| !fd.obank().get(id).unwrap().is_dead())
        .map(|(_, id)| fd.obank().get(id).unwrap().get_addr().get_offset())
        .collect();
    let offered = log.borrow().len();
    let far_offered = far.borrow().len();
    (alive, offered, far_offered)
}

/// (kuna `deadwaves`) A dead chain dies one link per pass and leaves the
/// other ops; after the first pass the waves offer the other rules only the
/// chain's next link instead of every op, and a far-walking rule every op of
/// its opcode, as a sweep does.
#[test]
fn dead_waves_remove_the_chain_and_visit_only_its_links() {
    let (waved, waved_offers, waved_far) = run_dead_chain(40);
    assert_eq!(waved.len(), 80, "{waved:?}");
    assert!(waved.iter().all(|off| off % 0x10 >= 8), "{waved:?}");
    assert!(waved_offers < 4 * 80, "{waved_offers}");
    assert!(waved_far >= 40 * 40, "{waved_far}");
}

/// The real dead-op removal rule, recording the ops each application took out
/// (a cascade takes out several at once) in the order the pass's log saw them.
struct RecordedRemoval {
    inner: crate::ruleaction_1::RuleEarlyRemoval,
    removed: Rc<RefCell<Vec<OpId>>>,
}

impl Rule for RecordedRemoval {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let mark = data.dead_wave_log_mark();
        let res = self.inner.apply_op(op, data);
        self.removed.borrow_mut().extend_from_slice(data.dead_wave_log_since(mark).0);
        res
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        self.inner.get_op_list()
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(RecordedRemoval {
            inner: crate::ruleaction_1::RuleEarlyRemoval::new("deadcode"),
            removed: self.removed.clone(),
        }))
    }
    fn removes_dead_ops(&self) -> bool {
        true
    }
}

/// A chain of `n` two-input `opc` ops, each reading the one before twice and
/// the last read by nothing, beside `n` INT_ADDs, under the real dead-op
/// removal rule with `deadcascade` at `cascade`. Returns the ops left, how many
/// ops the log rule was offered, and the order the chain was removed in. The
/// ops have no block, so a removal never marks its op dead: the pool counts it
/// as an ordinary change and every pass is a sweep.
fn run_cascade_chain(n: u64, opc: OpCode, cascade: Option<u32>) -> (Vec<u64>, usize, Vec<u64>) {
    let mut arch = ArchContext::new(build_manager());
    arch.dead_cascade = cascade;
    let glb = Rc::new(arch);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    ram.clear_flags(addrspace_flags::does_deadcode);
    let mut fd = Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();
    let mut prev = fd.new_constant(4, 7);
    for i in 0..n {
        let op = make_op(&mut fd, 0x1000 + 0x10 * i, opc);
        if opc == OpCode::CPUI_MULTIEQUAL {
            fd.obank_mut().get_mut(op).unwrap().set_flag(crate::op::pcodeop_flags::marker);
        }
        fd.op_set_all_input(op, &[prev, prev]).unwrap();
        let at = ram_addr(&fd, 0x100 + 8 * i);
        prev = fd.new_varnode_out(4, &at, op).unwrap();
        make_op(&mut fd, 0x1008 + 0x10 * i, OpCode::CPUI_INT_ADD);
    }
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let removed: Rc<RefCell<Vec<OpId>>> = Rc::new(RefCell::new(Vec::new()));
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    pool.add_rule(
        RuleState::new("deadcode", 0, "earlyremoval"),
        Box::new(RecordedRemoval {
            inner: crate::ruleaction_1::RuleEarlyRemoval::new("deadcode"),
            removed: removed.clone(),
        }),
    );
    pool.add_rule(
        RuleState::new("analysis", 0, "log"),
        Box::new(LogRule { tag: "log".into(), log: log.clone(), group: "analysis" }),
    );
    let mut ctx = ActionContext::new();
    pool.perform(&mut fd, &mut ctx);
    let offset = |fd: &Funcdata, id: OpId| fd.obank().get(id).unwrap().get_addr().get_offset();
    let removed = removed.borrow();
    let alive = fd
        .obank()
        .iter_all()
        .filter(|(_, id)| !removed.contains(id))
        .map(|(_, id)| offset(&fd, id))
        .collect();
    let order = removed.iter().map(|&id| offset(&fd, id)).collect();
    let offers = log.borrow().len();
    (alive, offers, order)
}

/// (kuna `deadcascade`) The real removal rule takes a dead chain of joins out
/// in the pass that removes its last link, or from the given pass of the pool's
/// run, in the order one-link-per-pass removal would, and leaves the same ops;
/// a chain of other ops still dies one link per pass.
#[test]
fn dead_cascade_removes_a_join_chain_in_one_pass_in_the_order_passes_would() {
    let join = OpCode::CPUI_MULTIEQUAL;
    let (passes_alive, passes_offers, passes_order) = run_cascade_chain(40, join, None);
    let (cascade_alive, cascade_offers, cascade_order) = run_cascade_chain(40, join, Some(0));
    assert_eq!(passes_alive, cascade_alive);
    assert_eq!(passes_alive.len(), 40, "{passes_alive:?}");
    assert!(passes_alive.iter().all(|off| off % 0x10 == 8), "{passes_alive:?}");
    assert_eq!(passes_order, cascade_order);
    assert_eq!(passes_order.len(), 40);
    assert!(passes_offers > 40 * 20, "{passes_offers}");
    assert!(cascade_offers <= 2 * 80, "{cascade_offers}");
    let (later_alive, later_offers, later_order) = run_cascade_chain(40, join, Some(10));
    assert_eq!(later_alive, passes_alive);
    assert_eq!(later_order, passes_order);
    assert!(later_offers > 10 * 40 && later_offers < 13 * 40, "{later_offers}");
    let (_, xor_offers, xor_order) = run_cascade_chain(40, OpCode::CPUI_INT_XOR, Some(0));
    assert_eq!(xor_order.len(), 40);
    assert!(xor_offers > 40 * 20, "{xor_offers}");
}

/// Declines always but reads the offered op and all its input varnodes through
/// the instrumented banks, so the `rulecache` dependency collector records a
/// real read set.
struct CountingReadRule {
    calls: Rc<RefCell<u64>>,
}

impl Rule for CountingReadRule {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        *self.calls.borrow_mut() += 1;
        let n = data.obank().get(op).unwrap().num_input();
        for i in 0..n {
            if let Some(vn) = data.obank().get(op).unwrap().get_in(i) {
                let _ = data.vbank().get(vn);
            }
        }
        0
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_ADD]
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(CountingReadRule { calls: self.calls.clone() }))
    }
}

/// (kuna `rulecache`) A zero-result evaluation is replayed on unchanged
/// re-offers (the rule body runs once), then re-runs once a dependency's
/// structure version advances, and is cached again afterwards.
#[test]
fn rulecache_replays_decline_until_a_dependency_changes() {
    let mut arch = ArchContext::new(build_manager());
    arch.rulecache = 2; // admit every rule, not only walks_far
    let glb = Rc::new(arch);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let mut fd = Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();
    let a = fd.new_constant(4, 1);
    let b = fd.new_constant(4, 2);
    let op = make_op(&mut fd, 0x1000, OpCode::CPUI_INT_ADD);
    fd.op_set_all_input(op, &[a, b]).unwrap();

    let calls: Rc<RefCell<u64>> = Rc::new(RefCell::new(0));
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    pool.add_rule(
        RuleState::new("countread", 0, "count"),
        Box::new(CountingReadRule { calls: calls.clone() }),
    );

    pool.process_op(op, &mut fd, OpCode::CPUI_INT_ADD, false);
    assert_eq!(*calls.borrow(), 1);
    for _ in 0..3 {
        pool.process_op(op, &mut fd, OpCode::CPUI_INT_ADD, false);
    }
    assert_eq!(*calls.borrow(), 1, "unchanged re-offers must be cache hits");

    fd.op_set_input(op, b, 0).unwrap();
    pool.process_op(op, &mut fd, OpCode::CPUI_INT_ADD, false);
    assert_eq!(*calls.borrow(), 2, "a structural dependency change must re-run");
    for _ in 0..2 {
        pool.process_op(op, &mut fd, OpCode::CPUI_INT_ADD, false);
    }
    assert_eq!(*calls.borrow(), 2, "the new decline is cached again");
}

/// Counts entries into the real `RuleSubvarCompZero` body.
struct CountCompZero {
    inner: crate::p3_dataflow::subflow::RuleSubvarCompZero,
    calls: Rc<RefCell<u64>>,
}

impl Rule for CountCompZero {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        *self.calls.borrow_mut() += 1;
        self.inner.apply_op(op, data)
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        self.inner.get_op_list()
    }
    fn walks_far(&self) -> bool {
        true
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(CountCompZero {
            inner: crate::p3_dataflow::subflow::RuleSubvarCompZero::new("probe"),
            calls: self.calls.clone(),
        }))
    }
}

/// A far rule whose decline hinges on `nzm` must re-run when the mask narrows,
/// even though the descend set and heritage epoch are unchanged.
#[test]
fn rulecache_reruns_compzero_when_nzm_narrows() {
    let mut arch = ArchContext::new(build_manager());
    arch.rulecache = 1; // far only; the wrapped rule is walks_far
    let glb = Rc::new(arch);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let mut fd = Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();

    let c = fd.new_constant(4, 0);
    let defop = make_op(&mut fd, 0x1000, OpCode::CPUI_COPY);
    let vn = fd.new_varnode_out(4, &ram_addr(&fd, 0x200), defop).unwrap();
    fd.vbank_mut().get_mut(vn).unwrap().set_nz_mask(0xff); // multi-bit -> decline

    let eq = make_op(&mut fd, 0x1100, OpCode::CPUI_INT_EQUAL);
    fd.op_set_all_input(eq, &[vn, c]).unwrap();
    let _out = fd.new_varnode_out(4, &ram_addr(&fd, 0x300), eq).unwrap();

    let calls: Rc<RefCell<u64>> = Rc::new(RefCell::new(0));
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    pool.add_rule(
        RuleState::new("compzero", 0, "probe"),
        Box::new(CountCompZero {
            inner: crate::p3_dataflow::subflow::RuleSubvarCompZero::new("probe"),
            calls: calls.clone(),
        }),
    );

    pool.process_op(eq, &mut fd, OpCode::CPUI_INT_EQUAL, false);
    assert_eq!(*calls.borrow(), 1);

    // Boolean narrowing: a real mask change advances the generation.
    fd.vbank_mut().get_mut(vn).unwrap().set_nz_mask(0x01);
    pool.process_op(eq, &mut fd, OpCode::CPUI_INT_EQUAL, false);
    assert_eq!(*calls.borrow(), 2, "nzm narrowing must invalidate the decline");

    // Writing the same mask again is not a change and stays cached.
    pool.process_op(eq, &mut fd, OpCode::CPUI_INT_EQUAL, false);
    assert_eq!(*calls.borrow(), 2);
}

/// Reads the consumed-bit mask of in0; its decline depends on that value.
struct ConsumeReadRule {
    calls: Rc<RefCell<u64>>,
}

impl Rule for ConsumeReadRule {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        *self.calls.borrow_mut() += 1;
        if let Some(vn) = data.obank().get(op).unwrap().get_in(0) {
            let _ = data.vbank().get(vn).unwrap().get_consume();
        }
        0
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_ADD]
    }
    fn walks_far(&self) -> bool {
        true
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(ConsumeReadRule { calls: self.calls.clone() }))
    }
}

/// A `consume` mask rewrite must advance the dependency generation and force a
/// re-run of a cached far-rule decline.
#[test]
fn rulecache_reruns_when_consume_changes() {
    let mut arch = ArchContext::new(build_manager());
    arch.rulecache = 1;
    let glb = Rc::new(arch);
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let mut fd = Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();

    let root = make_op(&mut fd, 0x1000, OpCode::CPUI_COPY);
    let vn = fd.new_varnode_out(4, &ram_addr(&fd, 0x200), root).unwrap();
    let c = fd.new_constant(4, 1);
    let op = make_op(&mut fd, 0x1100, OpCode::CPUI_INT_ADD);
    fd.op_set_all_input(op, &[vn, c]).unwrap();

    let calls: Rc<RefCell<u64>> = Rc::new(RefCell::new(0));
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    pool.add_rule(
        RuleState::new("consumeread", 0, "probe"),
        Box::new(ConsumeReadRule { calls: calls.clone() }),
    );

    pool.process_op(op, &mut fd, OpCode::CPUI_INT_ADD, false);
    assert_eq!(*calls.borrow(), 1);
    pool.process_op(op, &mut fd, OpCode::CPUI_INT_ADD, false);
    assert_eq!(*calls.borrow(), 1, "unchanged re-offer is a hit");

    fd.vbank_mut().get_mut(vn).unwrap().set_consume(0x0f);
    pool.process_op(op, &mut fd, OpCode::CPUI_INT_ADD, false);
    assert_eq!(*calls.borrow(), 2, "consume change must invalidate the decline");
}

/// Replaces the first input of a MULTIEQUAL that a COPY defines with that
/// COPY's input, one per application, as `RulePropagateCopy` does.
struct PropOneRule;

impl Rule for PropOneRule {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let n = data.obank().get(op).unwrap().num_input();
        for i in 0..n {
            let vn = data.obank().get(op).unwrap().get_in(i).unwrap();
            let Some(def) = data.vbank().get(vn).unwrap().get_def() else {
                continue;
            };
            if data.obank().get(def).unwrap().code() != OpCode::CPUI_COPY {
                continue;
            }
            let invn = data.obank().get(def).unwrap().get_in(0).unwrap();
            data.note_wave_input_change(op, vn, invn);
            data.op_set_input(op, invn, i).unwrap();
            return 1;
        }
        0
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_MULTIEQUAL]
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(PropOneRule))
    }
    fn replaces_inputs_only(&self) -> bool {
        true
    }
}

/// Logs the opcode of every op it is offered.
struct OfferLogRule {
    log: Log,
}

impl Rule for OfferLogRule {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let opc = data.obank().get(op).unwrap().code();
        self.log.borrow_mut().push(format!("{opc:?}"));
        0
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_COPY, OpCode::CPUI_INT_ADD, OpCode::CPUI_INT_XOR, OpCode::CPUI_MULTIEQUAL]
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(OfferLogRule { log: self.log.clone() }))
    }
}

/// `n` COPYs of one value, each read only by a final `n`-input MULTIEQUAL,
/// beside `n` INT_XORs and `n` INT_ADDs that have no output, under a pool of
/// [dead-copy, propagate-one, log, far]. Returns
/// the MULTIEQUAL's inputs and the ops left at the end, how often each opcode
/// was offered the log rule, and how many ops the far-walking rule was offered.
fn run_copy_chain(n: u64) -> (Vec<crate::context::VarnodeId>, Vec<u64>, std::collections::BTreeMap<String, usize>, usize) {
    let glb = Rc::new(ArchContext::new(build_manager()));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let mut fd = Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();
    let seed = make_op(&mut fd, 0x1000, OpCode::CPUI_INT_ADD);
    let c7 = fd.new_constant(4, 7);
    fd.op_set_all_input(seed, &[c7, c7]).unwrap();
    let at = ram_addr(&fd, 0x100);
    let base = fd.new_varnode_out(4, &at, seed).unwrap();
    let mut copies = Vec::new();
    for i in 0..n {
        let op = make_op(&mut fd, 0x1010 + 0x10 * i, OpCode::CPUI_COPY);
        fd.op_set_all_input(op, &[base]).unwrap();
        let at = ram_addr(&fd, 0x200 + 8 * i);
        copies.push(fd.new_varnode_out(4, &at, op).unwrap());
        make_op(&mut fd, 0x1018 + 0x10 * i, OpCode::CPUI_INT_XOR);
        make_op(&mut fd, 0x101c + 0x10 * i, OpCode::CPUI_INT_ADD);
    }
    let join = make_op(&mut fd, 0x9000, OpCode::CPUI_MULTIEQUAL);
    fd.op_set_all_input(join, &copies).unwrap();
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let far: Log = Rc::new(RefCell::new(Vec::new()));
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    pool.add_rule(RuleState::new("analysis", 0, "earlyremoval"), Box::new(DeadCopyRule));
    pool.add_rule(RuleState::new("analysis", 0, "propagatecopy"), Box::new(PropOneRule));
    pool.add_rule(RuleState::new("analysis", 0, "log"), Box::new(OfferLogRule { log: log.clone() }));
    pool.add_rule(RuleState::new("analysis", 0, "far"), Box::new(FarLogRule { log: far.clone() }));
    let mut ctx = ActionContext::new();
    pool.perform(&mut fd, &mut ctx);
    let inputs = (0..fd.obank().get(join).unwrap().num_input())
        .map(|i| fd.obank().get(join).unwrap().get_in(i).unwrap())
        .collect();
    let alive = fd
        .obank()
        .iter_all()
        .filter(|&(_, id)| !fd.obank().get(id).unwrap().is_dead())
        .map(|(_, id)| fd.obank().get(id).unwrap().get_addr().get_offset())
        .collect();
    let mut offers = std::collections::BTreeMap::new();
    for opc in log.borrow().iter() {
        *offers.entry(opc.clone()).or_insert(0) += 1;
    }
    let far_offered = far.borrow().len();
    (inputs, alive, offers, far_offered)
}

#[test]
fn a_wave_includes_new_readers_after_expanding_a_shared_input() {
    let mut fd = build_fd();
    let def = make_op(&mut fd, 0x1000, OpCode::CPUI_INT_ADD);
    let addr = ram_addr(&fd, 0x80);
    let base = fd.new_varnode_out(4, &addr, def).unwrap();
    let mut readers = Vec::new();
    for i in 0..128 {
        let op = make_op(&mut fd, 0x1010 + i * 4, OpCode::CPUI_COPY);
        fd.op_set_all_input(op, &[base]).unwrap();
        readers.push(op);
    }

    let mut wave = RuleWave::default();
    add_wave_ops(&fd, &mut wave, &[], &[base; 128]);
    assert_eq!(wave.expanded.len(), 1);
    assert!(wave.contains(&def));
    assert!(readers.iter().all(|op| wave.contains(op)));

    let later = make_op(&mut fd, 0x2000, OpCode::CPUI_COPY);
    let old = fd.new_constant(4, 0);
    fd.op_set_all_input(later, &[old]).unwrap();
    fd.start_dead_wave_log();
    fd.note_wave_input_change(later, old, base);
    fd.op_set_input(later, base, 0).unwrap();
    let (ops, vns) = fd.take_dead_wave_log();
    add_wave_ops(&fd, &mut wave, &ops, &vns);
    assert!(wave.contains(&later));
    assert_eq!(wave.ops.len(), readers.len() + 2);
    assert_eq!(wave.expanded.len(), 1);
}

/// (kuna `copywaves`) A join whose inputs are copies takes one copy
/// propagation per pass; the passes after the first are waves over the join's
/// neighbourhood, and the ops a wave reaches only for their opcode get just
/// the far-walking rule.
#[test]
fn copy_waves_propagate_the_join_and_visit_only_its_neighbourhood() {
    let (waved_in, waved_alive, waved_offers, waved_far) = run_copy_chain(30);
    assert_eq!(waved_in.len(), 30, "{waved_in:?}");
    assert_eq!(waved_alive.len(), 62, "{waved_alive:?}");
    assert!(waved_offers["CPUI_INT_XOR"] <= 2 * 30, "{waved_offers:?}");
    assert!(waved_offers["CPUI_INT_ADD"] <= 4 * 30, "{waved_offers:?}");
    assert!(waved_far >= 30, "{waved_far}");
}

/// Turns an INT_ADD whose output a MULTIEQUAL reads into an INT_OR.
struct JoinReadRule;

impl Rule for JoinReadRule {
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let Some(out) = data.obank().get(op).and_then(|o| o.get_out()) else {
            return 0;
        };
        let joined = data
            .vbank()
            .get(out)
            .unwrap()
            .descend_iter()
            .any(|r| data.obank().get(r).is_some_and(|o| o.code() == OpCode::CPUI_MULTIEQUAL));
        if !joined {
            return 0;
        }
        data.op_set_opcode(op, TypeOp::new(OpCode::CPUI_INT_OR, 0, "INT_OR"));
        1
    }
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_ADD]
    }
    fn clone_rule(&self, _g: &ActionGroupList) -> Option<Box<dyn Rule>> {
        Some(Box::new(JoinReadRule))
    }
}

/// `t = INT_ADD 7,7; w = COPY t; MULTIEQUAL w; INT_XOR w,w` under a pool of
/// [dead-copy, propagate-one, join-read]. Returns the INT_ADD's opcode after
/// the pool runs to its fixpoint.
fn run_join_read() -> OpCode {
    let glb = Rc::new(ArchContext::new(build_manager()));
    let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
    let mut fd = Funcdata::new("func", "func", glb, Address::new(ram, 0x1000), 0x10000000, 0x40).unwrap();
    let add = make_op(&mut fd, 0x1000, OpCode::CPUI_INT_ADD);
    let c7 = fd.new_constant(4, 7);
    fd.op_set_all_input(add, &[c7, c7]).unwrap();
    let at = ram_addr(&fd, 0x100);
    let t = fd.new_varnode_out(4, &at, add).unwrap();
    let copy = make_op(&mut fd, 0x1010, OpCode::CPUI_COPY);
    fd.op_set_all_input(copy, &[t]).unwrap();
    let at = ram_addr(&fd, 0x108);
    let w = fd.new_varnode_out(4, &at, copy).unwrap();
    let join = make_op(&mut fd, 0x1020, OpCode::CPUI_MULTIEQUAL);
    fd.op_set_all_input(join, &[w]).unwrap();
    let xor = make_op(&mut fd, 0x1030, OpCode::CPUI_INT_XOR);
    fd.op_set_all_input(xor, &[w, w]).unwrap();
    let mut pool = ActionPool::new(ruleflags::rule_repeatapply, "pool");
    pool.add_rule(RuleState::new("analysis", 0, "earlyremoval"), Box::new(DeadCopyRule));
    pool.add_rule(RuleState::new("analysis", 0, "propagatecopy"), Box::new(PropOneRule));
    pool.add_rule(RuleState::new("analysis", 0, "joinread"), Box::new(JoinReadRule));
    let mut ctx = ActionContext::new();
    pool.perform(&mut fd, &mut ctx);
    fd.obank().get(add).unwrap().code()
}

/// (kuna `copywaves`) A propagation that leaves its COPY alive hands the
/// COPY's input a new reader; the wave offers that input's definition, so a
/// rule testing the definition's readers fires before the pool converges, as
/// it would under a sweep.
#[test]
fn copy_waves_offer_the_definition_of_the_propagated_value() {
    assert_eq!(run_join_read(), OpCode::CPUI_INT_OR);
}
