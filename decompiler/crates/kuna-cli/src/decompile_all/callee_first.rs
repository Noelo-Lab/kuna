//! Callee-first execution and whole-program feedback rounds.
//!
//! Planning stays in callgraph; this owner applies the plan, collects caller
//! votes, parks callbacks and converges shared types while retaining target order.

use kuna_console::engine::{ConsoleProgram, FunctionEntry};
use kuna_console::project::FuncResult;
use std::collections::{BTreeMap, BTreeSet};

use super::result_store::ResultStore;
use super::Args;
use crate::callgraph::{callee_first_plan, CallGraph, CallbackRefs};

/// Execute the callee-first plan using decompile-all's output options.
/// Results retain target order. A missing call graph falls back to target order
/// without prototype parking and warns only for an explicit request.
pub(super) fn decompile_entries_callee_first(
    prog: &mut ConsoleProgram,
    args: &Args,
    targets: Vec<FunctionEntry>,
    explicit: bool,
    whole: bool,
) -> Vec<FuncResult> {
    let base = kuna_console::project::DecompileOptions {
        no_vars: args.no_vars,
        want_proto: false,
        want_provenance: args.wants_provenance(),
        want_callee_hints: false,
        header_carries_types: false,
        park_recovered_proto: false,
        single_target: targets.len() == 1,
        want_tokens: args.omit.tokens,
        want_pointer_arguments: true,
    };
    decompile_callee_first(prog, args, targets, explicit, whole, base, &mut |_| {})
}

/// (kuna `protoorder`) [`decompile_entries_callee_first`] for a driver that
/// renders something other than `decompile-all`'s own payload: the order, the
/// park and the convergence sweep are the same, only the per-function
/// [`kuna_console::project::DecompileOptions`] differ.
///
/// The call graph's reference index is the largest thing the run would keep
/// beside the program (hundreds of MiB on a large PE), and only the planning
/// before the first decompile and the callback park after the last read it:
/// the park's answers about the targets are taken up front
/// ([`CallGraph::callback_refs`]) and the graph is dropped, its free pages
/// returned, before the loop.
///
/// `whole` says `targets` is the whole inventory, the only run on which
/// `calleereginputs auto` takes `usercall`.
pub(crate) fn decompile_callee_first(
    prog: &mut ConsoleProgram,
    args: &Args,
    targets: Vec<FunctionEntry>,
    explicit: bool,
    whole: bool,
    base: kuna_console::project::DecompileOptions,
    landed: &mut dyn FnMut(&FuncResult),
) -> Vec<FuncResult> {
    kuna_console::assertions::seed_loop_callees(prog, &targets);
    super::arm_fn_budgets(prog, args);
    if whole {
        kuna_decomp::kuna_calleereginputs::resolve_auto(prog.arch_mut());
    }
    let cycles = prog.arch().protoorder.states_in_cycles();
    let graph = CallGraph::build(prog, &args.binary, args.slice_pref());
    let plan = match &graph {
        Ok(graph) => callee_first_plan(graph, &targets, cycles),
        Err(e) => {
            if explicit {
                eprintln!(
                    "warning: --option protoorder: no call graph for {}: {e}",
                    args.binary
                );
            }
            (0..targets.len()).map(|i| (i, false)).collect()
        }
    };
    // (kuna `calleevote`, `callbacktype`) Both ask the image the same question
    // -- whose address does it put somewhere nobody can list? -- so the walk is
    // done once for whichever of them is on.
    let wants_open = prog.arch().calleevote.is_on() || prog.arch().callbacktype.is_on();
    let open = match &graph {
        Ok(graph) if wants_open => Some(graph.open_entries(&args.binary, args.slice_pref())),
        _ => None,
    };
    let expected = match (&graph, &open) {
        (Ok(graph), Some(open)) if prog.arch().calleevote.is_on() => {
            Some(open_callee_votes(prog, graph, open, &targets))
        }
        _ => None,
    };
    if prog.arch().callbacktype.is_on() && open.is_some() {
        let ledger = &mut prog.arch_mut().kuna_callbacktype;
        *ledger = kuna_decomp::kuna_callbacktype::Ledger::default();
        ledger.recording = true;
    }
    let planned = plan.iter().filter_map(|&(i, _)| vote_key(&targets[i])).collect();
    kuna_decomp::kuna_gottailcall::start_rounds(prog.arch_mut(), planned);
    let callers = match &graph {
        Ok(graph) if prog.arch().narrow_args_callers => graph.arm_closed_sites(&args.binary, args.slice_pref()),
        _ => None,
    };
    let callback_refs = match (&graph, &open) {
        (Ok(graph), Some(_)) if prog.arch().callbacktype.is_on() => {
            Some(graph.callback_refs(targets.iter().filter_map(|t| vote_key(t).map(|k| k.1))))
        }
        _ => None,
    };
    // (kuna `calleereginputs custom`) Each eligible callee's call sites, listed
    // while the graph is alive; decided after the first pass.
    let mut custom_plan = match &graph {
        Ok(graph) => super::custom_reg_callers::analyze(
            prog, graph, &args.binary, args.slice_pref(), &args.entry_seeds,
        ),
        _ => super::custom_reg_callers::CustomRegPlan::empty(),
    };
    // A selection knows the reads of its own functions only.
    if !args.addrs.is_empty() || args.names.is_some() {
        custom_plan.limit_to(targets.iter().map(|t| t.addr.get_offset()).collect());
    }
    let previous_settling = std::mem::replace(&mut prog.arch_mut().kuna_settle_caller_reads, graph.is_ok());
    drop(graph);
    crate::kuna_allocrelease::after_analysis();
    {
        let ledger = &mut prog.arch_mut().kuna_callerargs;
        *ledger = Default::default();
        if let Some(expected) = callers {
            ledger.expected = expected;
            ledger.recording = true;
        }
    }
    let mut slots = ResultStore::new(targets.len());
    kuna_decomp::kuna_elemptr::start(prog.arch_mut(), true);
    prog.arch_mut().kuna_voidret = Default::default();
    prog.arch_mut().kuna_cycleargs = Default::default();
    prog.arch_mut().kuna_liveresults = Default::default();
    prog.arch_mut().kuna_callguards = Default::default();
    kuna_decomp::decompile_drive::expect_guards(prog.arch_mut(), targets.iter().map(|t| &t.addr));
    prog.arch_mut().kuna_terminalargs = Default::default();
    // (kuna `structmerge flow`) Summarize every decompile for the merge the
    // convergence sweep applies.
    prog.arch_mut().kuna_structflow = kuna_decomp::kuna_structflow::Ledger {
        recording: prog.arch().struct_merge.flows(),
        watching: prog.arch().struct_merge.flows()
            && prog.arch().protoorder != kuna_decomp::kuna_protoorder::ProtoOrderMode::Lock,
        ..Default::default()
    };
    let mut reads = VoidReads::default();
    for &(index, park) in &plan {
        let first = decompile_planned(prog, &targets[index], park, &base);
        landed(&first);
        slots.put(index, first);
        if let Some(k) = vote_key(&targets[index]) {
            reads.decompiled(k);
            prog.arch_mut().kuna_gottailcall.seen.insert(k);
        }
        reads.settle(prog, &targets, &plan, &base, &mut slots, false);
    }
    reads.settle(prog, &targets, &plan, &base, &mut slots, true);
    if let Some(expected) = expected {
        callee_vote_rounds(prog, &targets, &plan, &base, &mut slots, &expected);
    }
    if prog.arch().kuna_callerargs.recording {
        caller_args_round(prog, &targets, &plan, &base, &mut slots);
    }
    if !custom_plan.is_empty() {
        custom_reg_round(prog, &custom_plan, &targets, &plan, &base, &mut slots);
    }
    let stated = export_statements(prog);
    converge_callee_first(prog, &targets, &plan, &base, &mut slots);
    prog.arch_mut().kuna_structflow.recording = false;
    prog.arch_mut().kuna_callbacktype.recording = false;
    if let (Some(refs), Some(open)) = (&callback_refs, &open) {
        if prog.arch().callbacktype.is_on() {
            callback_park_round(prog, refs, open, &targets, &plan, &base, &mut slots);
        }
    }
    terminal_args_round(prog, &targets, &plan, &base, &mut slots);
    let returned = prog.arch().kuna_structflow.watching.then(|| super::return_units::outputs(prog));
    converge_element_globals_callee_first(prog, &targets, &plan, &base, &mut slots);
    decompile_bound_stubs(prog, &targets, &plan, stated, &base, &mut slots);
    if let Some(before) = returned {
        super::return_units::follow(prog, &targets, &plan, &base, &mut slots, &before);
    }
    reads.finish(prog, &targets, &plan, &base, &mut slots);
    // A stub's last decompile can return more than the one its callers saw.
    reads.settle_tests(prog, &targets, &plan, &base, &mut slots);
    prog.arch_mut().kuna_structflow = Default::default();
    prog.arch_mut().kuna_settle_caller_reads = previous_settling;
    prog.arch_mut().kuna_cycleargs = Default::default();
    prog.arch_mut().kuna_liveresults = Default::default();
    prog.arch_mut().kuna_callguards = Default::default();
    prog.arch_mut().kuna_terminalargs = Default::default();
    prog.arch_mut().kuna_gottailcall = Default::default();
    kuna_decomp::kuna_elemptr::stop(prog.arch_mut());
    let mut results: Vec<FuncResult> = slots.into_results();
    if base.want_pointer_arguments && base.header_carries_types {
        kuna_console::project::reconcile_export(&mut results);
    } else if base.want_pointer_arguments {
        kuna_console::project::reconcile_document(&mut results);
    }
    results
}

/// (kuna `voidret`) How many rounds of redos one settling takes at most. A
/// redone wrapper reads its own callee's result, so each round reaches one
/// function further down a chain of wrappers, and one caller further up it
/// once the wrapper returns.
const VOID_READ_ROUNDS: usize = 10;

/// (kuna `liveresults`) Where callers decide what a function returns, one that prints more
/// lines than this waits for the smaller ones ([`VoidReads::held`]).
const HELD_LINES: usize = 64;

/// (kuna `voidret`) When each function was last decompiled, in decompiles
/// counted from the start of the run, and the readers each redo that changed a
/// function's recovered return may leave stale.
#[derive(Default)]
struct VoidReads {
    stamp: usize,
    stamp_of: BTreeMap<(i32, u64), usize>,
    owed: kuna_decomp::kuna_voidret::Owed,
    /// Large functions to decompile again once the smaller ones have settled, so that all
    /// that changed for one until then costs one decompile.
    held: BTreeSet<(i32, u64)>,
    /// The functions whose first body must not stay, even if the redo fails.
    outdated: BTreeSet<(i32, u64)>,
    ranks: RedoRanks,
}

#[expect(clippy::disallowed_types, reason = "Direct lookup only. Sorting by plan rank determines redo order.")]
type RanksByKey = std::collections::HashMap<(i32, u64), Vec<usize>>;

/// One callee-first run has a fixed plan. Build the reverse lookup only on
/// the first sparse redo, retaining every rank even for aliased targets.
#[derive(Default)]
struct RedoRanks(std::cell::OnceCell<RanksByKey>);

impl RedoRanks {
    fn select(
        &self,
        plan: &[(usize, bool)],
        keys: &BTreeSet<(i32, u64)>,
        key_at: impl Fn(usize) -> Option<(i32, u64)>,
    ) -> Option<Vec<usize>> {
        if keys.len().saturating_mul(8) >= plan.len() {
            return None;
        }
        let index = self.0.get_or_init(|| {
            let mut index = RanksByKey::new();
            for (rank, &(i, _)) in plan.iter().enumerate() {
                if let Some(key) = key_at(i) {
                    index.entry(key).or_default().push(rank);
                }
            }
            index
        });
        let mut selected: Vec<_> = keys.iter().filter_map(|k| index.get(k)).flatten().copied().collect();
        selected.sort_unstable();
        Some(selected)
    }
}

impl VoidReads {
    fn decompiled(&mut self, k: (i32, u64)) {
        self.stamp += 1;
        self.stamp_of.insert(k, self.stamp);
    }

    /// Decompile again, in plan order, every function recovered `void` whose
    /// result a caller reads, returning in the storage the callers read
    /// (`kuna_decomp::kuna_voidret`), every function whose float return a
    /// reader keeps as another type, and every reader of a function whose
    /// return a redo changed after the reader was decompiled, until none is
    /// left. It runs after each function of the callee-first plan, so a
    /// wrapper is redone as soon as its first reader is decompiled: only that
    /// reader is decompiled again, and every later one reads the wrapper's
    /// return the first time. A caller that passed a slot its callee has since
    /// left out of its list (`kuna_decomp::kuna_cycleargs`) is redone with
    /// them. Once none of those is left, every caller that
    /// copied in a callee `gottailcall` has since filed, and has seen every
    /// planned callee it copied in decompiled, is decompiled again
    /// (`kuna_decomp::kuna_gottailcall`), so the callee's return is settled
    /// before the caller reads it. A redo that fails keeps the first body.
    /// Large functions are held back for a target whose callers decide what a function
    /// returns, and decompiled if `all`.
    fn settle(
        &mut self,
        prog: &mut ConsoleProgram,
        targets: &[FunctionEntry],
        plan: &[(usize, bool)],
        base: &kuna_console::project::DecompileOptions,
        slots: &mut ResultStore,
        all: bool,
    ) {
        let mut round = 0;
        let mut large_rounds = 0;
        loop {
            // These end by themselves, however long the chain is.
            let mut redo = kuna_decomp::kuna_liveresults::due(prog.arch_mut());
            redo.extend(kuna_decomp::kuna_callguards::due(prog.arch_mut()));
            if round < VOID_READ_ROUNDS {
                redo.extend(kuna_decomp::kuna_voidret::due(prog.arch_mut()));
                redo.extend(kuna_decomp::kuna_voidret::withdrawals(prog.arch_mut()));
                redo.extend(kuna_decomp::kuna_voidret::stale_readers(prog.arch(), &self.stamp_of, &mut self.owed));
                redo.extend(kuna_decomp::kuna_voidret::extension::misread(prog.arch_mut()));
                redo.extend(kuna_decomp::kuna_cycleargs::due(prog.arch_mut()));
                if redo.is_empty() {
                    redo = kuna_decomp::kuna_gottailcall::due(prog.arch_mut());
                }
            }
            if prog.arch().kuna_liveresults.decides() && !redo.is_empty() {
                for (index, target) in targets.iter().enumerate() {
                    let Some(k) = vote_key(target).filter(|k| redo.contains(k)) else { continue };
                    if slots.get(index).is_some_and(|first| redo_charge(first.code.as_deref()) > HELD_LINES) {
                        redo.remove(&k);
                        self.held.insert(k);
                    }
                }
            }
            round += 1;
            if redo.is_empty() {
                if !all || self.held.is_empty() {
                    break;
                }
                redo = std::mem::take(&mut self.held);
                large_rounds += 1;
                round = if large_rounds < VOID_READ_ROUNDS { 0 } else { VOID_READ_ROUNDS };
            }
            self.redo_in_plan_order(prog, targets, plan, base, slots, &redo);
        }
    }

    /// Take out the results that nothing uses, now that every function is known
    /// (`kuna_decomp::kuna_liveresults`), and put back those that are used after all.
    /// It ends with every result that is out proved unused, since each function is
    /// tried a limited number of times.
    fn finish(
        &mut self,
        prog: &mut ConsoleProgram,
        targets: &[FunctionEntry],
        plan: &[(usize, bool)],
        base: &kuna_console::project::DecompileOptions,
        slots: &mut ResultStore,
    ) {
        // The rounds before this one can have changed what is read.
        self.settle(prog, targets, plan, base, slots, true);
        loop {
            let (mut redo, outdated) = kuna_decomp::kuna_liveresults::unused(prog.arch_mut());
            if redo.is_empty() {
                redo = kuna_decomp::kuna_liveresults::unsettled(prog.arch_mut());
            }
            if redo.is_empty() {
                break;
            }
            self.outdated = outdated;
            self.redo_in_plan_order(prog, targets, plan, base, slots, &redo);
            self.outdated.clear();
            self.settle(prog, targets, plan, base, slots, true);
        }
    }

    /// Decompile again every caller that uses too much of a result, now that the other rounds
    /// are over (`kuna_decomp::kuna_voidret::extension`), until none is left. If one cannot
    /// be, its C says so.
    fn settle_tests(
        &mut self,
        prog: &mut ConsoleProgram,
        targets: &[FunctionEntry],
        plan: &[(usize, bool)],
        base: &kuna_console::project::DecompileOptions,
        slots: &mut ResultStore,
    ) {
        use kuna_decomp::kuna_voidret::extension;
        extension::look_at_all(prog.arch_mut());
        loop {
            let redo = extension::misread(prog.arch_mut());
            if redo.is_empty() {
                break;
            }
            self.redo_in_plan_order(prog, targets, plan, base, slots, &redo);
        }
        let left = extension::left_wrong(prog.arch());
        if left.is_empty() {
            return;
        }
        for (index, target) in targets.iter().enumerate() {
            let Some(k) = vote_key(target) else { continue };
            for (_, callee) in left.iter().filter(|(caller, _)| *caller == k) {
                let name = targets.iter().find(|t| vote_key(t) == Some(*callee)).map_or("a callee", |t| t.name.as_str());
                let text = format!("the result of {name} is wider than what the binary uses of it here");
                slots.warn(index, &text);
            }
        }
    }

    /// Decompile again, in plan order, every target keyed in `keys`, noting
    /// those whose recovered return the redo changed.
    fn redo_in_plan_order(
        &mut self,
        prog: &mut ConsoleProgram,
        targets: &[FunctionEntry],
        plan: &[(usize, bool)],
        base: &kuna_console::project::DecompileOptions,
        slots: &mut ResultStore,
        keys: &BTreeSet<(i32, u64)>,
    ) {
        let ranks = self.ranks.select(plan, keys, |i| vote_key(&targets[i]));
        let count = ranks.as_ref().map_or(plan.len(), Vec::len);
        for i in 0..count {
            let (index, park) = plan[ranks.as_ref().map_or(i, |r| r[i])];
            let Some(k) = vote_key(&targets[index]).filter(|k| keys.contains(k)) else { continue };
            let redo = Redo::of(prog, &targets[index], park, base);
            let before = redo.before.said();
            if self.outdated.contains(&k)
                || slots.get(index).is_none_or(|first| kuna_console::project::redo_replaces(&first, &redo.again))
            {
                slots.put(index, redo.again);
            } else {
                redo.discard(prog);
            }
            self.decompiled(k);
            if kuna_decomp::kuna_voidret::returns(prog.arch(), k) != before.returns()
                || ((kuna_decomp::kuna_voidret::widened(prog.arch(), k) || prog.arch().kuna_liveresults.decides())
                    && kuna_decomp::kuna_voidret::return_storage(prog.arch(), k) != before.return_storage())
                || !kuna_decomp::kuna_callrettype::same_statement(
                    before.returned(),
                    kuna_decomp::kuna_callrettype::statement(prog.arch(), k).as_deref(),
                )
                || !kuna_decomp::kuna_narrowret::same_statement(
                    before.narrow(),
                    kuna_decomp::kuna_narrowret::statement(prog.arch(), k).as_deref(),
                )
            {
                self.owed.changed(prog.arch(), k, self.stamp, &self.stamp_of);
            }
        }
    }
}

/// (kuna `elemptr`) [`kuna_console::project::converge_element_globals`] in plan
/// order, each target with its own park decision.
fn converge_element_globals_callee_first(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
) {
    for _ in 0..2 {
        let redo = kuna_decomp::kuna_elemptr::disagreements(prog.arch_mut());
        if redo.is_empty() {
            return;
        }
        for &(index, park) in plan {
            if !redo.contains(&targets[index].addr.get_offset()) {
                continue;
            }
            let key = vote_key(&targets[index]);
            let redo = Redo::of(prog, &targets[index], park, base);
            if key.is_some_and(|k| narrow_changed(prog, k, redo.before.narrow())) {
                redo.discard(prog);
                continue;
            }
            match slots.get(index) {
                Some(first) if !kuna_console::project::redo_replaces(&first, &redo.again) => redo.discard(prog),
                _ => slots.put(index, redo.again),
            }
        }
    }
}

/// (kuna `narrowargs callers`) What the redo of the functions whose callers
/// narrow a parameter may reprint, as a share of what the first pass printed;
/// a function of at most [`CALLEE_VOTE_MAX_LINES`] lines is always redone.
const CALLER_ARGS_BUDGET_PCT: usize = 5;

/// (kuna `narrowargs callers`) Decide which parameters every caller passes
/// narrow and decompile those functions again, in plan order, within
/// [`CALLER_ARGS_BUDGET_PCT`]. A function the budget cannot reach, or whose redo
/// fails or moves its arity, keeps its first body and loses the statement.
fn caller_args_round(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
) {
    let printed = slots.printed();
    let mut budget = printed * CALLER_ARGS_BUDGET_PCT / 100;
    let mut spent = 0usize;
    #[expect(clippy::disallowed_types, reason = "Membership only; the ordered plan determines redo order.")]
    let changed: std::collections::HashSet<u64> =
        kuna_decomp::kuna_callerargs::decide(prog.arch_mut()).into_iter().collect();
    let queue: Vec<(usize, (i32, u64))> = plan
        .iter()
        .filter_map(|&(index, _)| {
            let key = vote_key(&targets[index]).filter(|k| changed.contains(&k.1))?;
            Some((slots.lines(index), key))
        })
        .collect();
    let (admitted, declined) = admit_within_budget(queue, &mut budget, &mut spent);
    for (_, key) in declined {
        prog.arch_mut().kuna_callerargs.stated.remove(&key.1);
    }
    for &(index, park) in plan {
        let Some(key) = vote_key(&targets[index]).filter(|k| admitted.contains(k)) else { continue };
        let redo = Redo::of(prog, &targets[index], park, base);
        match slots.get(index) {
            Some(first)
                if !same_arity(&first, &redo.again) || !kuna_console::project::redo_replaces(&first, &redo.again) =>
            {
                redo.discard(prog);
                prog.arch_mut().kuna_callerargs.stated.remove(&key.1);
            }
            _ => slots.put(index, redo.again),
        }
    }
    prog.arch_mut().kuna_callerargs.recording = false;
}

/// (kuna `calleereginputs custom`) Join the caller side listed before the pass
/// with the callee reads the first pass recorded, and decompile again every
/// function the decision changes: each decided callee (now a parameter) together
/// with all its callers (now an argument). A callee is admitted with its whole
/// group, those whose every site writes in the call's own block first, then
/// shortest first, within [`CALLER_ARGS_BUDGET_PCT`] of what the first pass
/// printed (bodies of at most [`CALLEE_VOTE_MAX_LINES`] lines are free); a
/// callee whose group does not fit states nothing, so a callee and its callers
/// never disagree about the argument. A decision that costs a call of its group
/// an argument ([`super::custom_reg_callers::lost_arguments`]), or a member its
/// redo (it ran out of its budget), is taken back and the group decompiled once
/// more without it.
fn custom_reg_round(
    prog: &mut ConsoleProgram,
    custom_plan: &super::custom_reg_callers::CustomRegPlan,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
) {
    let mut budget = slots.printed() * CALLER_ARGS_BUDGET_PCT / 100;
    let mut keys: BTreeMap<u64, u16> = BTreeMap::new();
    let mut refused = BTreeSet::new();
    // (`usercall`) A second round decides a callee that only hands its EAX, ECX
    // or EDX on to a callee the first round gave that register.
    // The registers a callee's code only pushes for a call come after those, in
    // rounds of their own on a budget of their own, so they never take a redo
    // from a decision the run makes without them.
    let rounds: &[bool] = if custom_plan.usercall() { &[false, false, true, true] } else { &[false] };
    let mut offered = BTreeSet::new();
    let (mut pushes, mut settled) = (false, false);
    for &late in rounds {
        if late && !pushes {
            if !super::custom_reg_callers::any_pushed(prog) {
                return;
            }
            (pushes, settled) = (true, false);
            budget += slots.printed() * PUSHED_ARGS_BUDGET_PCT / 100;
        }
        if settled {
            continue;
        }
        let decision = super::custom_reg_callers::decide(prog, custom_plan, pushes, &mut Default::default());
        let lines: BTreeMap<u64, usize> = plan
            .iter()
            .filter_map(|&(index, _)| vote_key(&targets[index]).map(|k| (k.1, slots.lines(index))))
            .collect();
        let charge = |members: &BTreeSet<u64>, admitted: &BTreeSet<u64>| -> usize {
            members
                .iter()
                .filter(|m| !admitted.contains(m))
                .filter_map(|m| lines.get(m).copied())
                .filter(|&l| l > CALLEE_VOTE_MAX_LINES)
                .sum()
        };
        // Groups whose every site writes in the call's own block go first, so the
        // wider evidence only spends what they leave.
        // (`usercall`) The callees `custom` alone decides go first, in its order.
        let mut groups: Vec<(bool, bool, usize, u64, BTreeSet<u64>)> = decision
            .groups()
            .filter(|&(callee, ..)| {
                !refused.contains(&callee)
                    && match keys.get(&callee) {
                        Some(&held) => decision.pushed(callee) && decision.key(callee) != Some(held),
                        None => decision.pushed(callee) || !late || !offered.contains(&callee),
                    }
            })
            .map(|(callee, members, near, first)| (!first, !near, charge(&members, &BTreeSet::new()), callee, members))
            .collect();
        groups.sort_unstable();
        if !late {
            offered.extend(groups.iter().map(|g| g.3));
        }
        let mut admitted = BTreeSet::new();
        let mut fresh: BTreeMap<u64, u16> = BTreeMap::new();
        for (_, _, _, callee, members) in groups {
            let cost = charge(&members, &admitted);
            if let Some(key) = decision.key(callee).filter(|_| cost <= budget) {
                budget -= cost;
                admitted.extend(members);
                fresh.insert(callee, key);
            }
        }
        settled = fresh.is_empty();
        if settled {
            continue;
        }
        let before = super::custom_reg_callers::printed_calls(prog, &admitted);
        let mut undecided = BTreeMap::new();
        // Each pass after the first takes back the decisions that cost a call an
        // argument or a function its redo, so it runs at most once per decision.
        while !admitted.is_empty() {
            let installed = keys.iter().chain(&fresh).map(|(&c, &k)| (c, k)).collect();
            super::custom_reg_callers::install(prog, &installed);
            let mut lost = BTreeSet::new();
            for &(index, park) in plan {
                let Some(k) = vote_key(&targets[index]).filter(|k| admitted.contains(&k.1)) else { continue };
                undecided.entry(index).or_insert_with(|| {
                    (slots.snapshot(index), kuna_decomp::kuna_protoorder::Statements::of(prog.arch(), &targets[index].addr))
                });
                let redo = Redo::of(prog, &targets[index], park, base);
                match slots.get(index) {
                    // It keeps the body it had without any of this round's decisions,
                    // and what that body stated.
                    Some(first) if !kuna_console::project::redo_replaces(&first, &redo.again) => {
                        redo.discard(prog);
                        let (slot, stated) = &undecided[&index];
                        slots.restore(index, slot.clone());
                        stated.restore(prog.arch_mut());
                        lost.insert(k.1);
                    }
                    _ => slots.put(index, redo.again),
                }
            }
            let failed = lost.clone();
            lost.extend(super::custom_reg_callers::lost_arguments(prog, &admitted, &before, &keys, &installed, &|c| {
                prog.arch().kuna_custom_reg_args.params(c)
            }));
            // A function no decision stands for can lose one in the redo itself,
            // which sees more than its first decompile did: it keeps that one.
            let decided: BTreeSet<u64> =
                decision.groups().filter(|(c, ..)| fresh.contains_key(c)).flat_map(|(_, members, ..)| members).collect();
            for &(index, _) in plan {
                if vote_key(&targets[index]).is_some_and(|k| lost.contains(&k.1) && !decided.contains(&k.1)) {
                    // Restored after other decompiles ran, whose rows stay theirs.
                    let (slot, stated) = &undecided[&index];
                    slots.restore(index, slot.clone());
                    stated.restore(prog.arch_mut());
                }
            }
            admitted.clear();
            for (callee, members, _, _) in decision.groups() {
                if !members.is_disjoint(&lost) && fresh.remove(&callee).is_some() {
                    refused.insert(callee);
                    admitted.extend(members.difference(&failed));
                }
            }
        }
        keys.extend(fresh);
    }
}

/// (`usercall`) What the redo of the functions whose decision rests on a
/// register a callee only pushes for a call may reprint, as a share of what the
/// first pass printed, beside what the rounds before it left of
/// [`CALLER_ARGS_BUDGET_PCT`].
const PUSHED_ARGS_BUDGET_PCT: usize = 2;

/// (kuna `calleevote`) How many times the callers' statements are decided and
/// the functions they name decompiled again: a forwarding wrapper passes on the
/// type its own callers gave it only once it has been decompiled with it.
const CALLEE_VOTE_ROUNDS: usize = 3;

/// (kuna `calleevote`) The longest first decompile that is always done again.
/// A redo costs what the first decompile of that function cost (measured 1.01x
/// over `kmod -O2-noinline`'s 55 redos), and the redo pass is the option's whole
/// cost, so a function's printed length is what it charges. The shapes the vote
/// exists for -- a forwarder, a getter, a comparator -- print a few lines, and
/// those are redone on any binary.
pub(super) const CALLEE_VOTE_MAX_LINES: usize = 32;

/// (kuna `calleevote`) What the redo pass may reprint, as a share of what the
/// first pass printed.
///
/// A flat refusal above [`CALLEE_VOTE_MAX_LINES`] costs the same nine perfect
/// functions on every binary, including the ones with room to spare: `fmt -O2`
/// spends 0.2% of its run on the redo pass and `ls`/`sort`/`bash` less, while
/// `kmod -O2-noinline` spends 3.4%. A share of the binary's own output spends
/// that room where it exists and stops where it does not: a binary whose short
/// functions already fill it buys no long ones, and one that barely uses the
/// vote redoes every candidate it has.
const CALLEE_VOTE_BUDGET_PCT: usize = 5;

/// (kuna `structsynth`) What the callee-first convergence sweep may reprint, as a
/// share of what the first pass printed. A redo costs what the first decompile
/// of that function cost, and a binary whose superseded structures reach its
/// longest bodies would otherwise pay for them twice: an AutoIt-compiled 1.2 MB
/// image names superseded `this` records in 37 bodies of about 1,500 lines that
/// are interior entries of one interpreter routine, and redoing them spent a
/// fifth of the run. Every other binary measured redoes under
/// [`STRUCT_SWEEP_MIN_LINES`], so the budget only reaches such outliers.
const STRUCT_SWEEP_BUDGET_PCT: usize = 5;

/// (kuna `structsynth`) The convergence sweep's budget on a binary whose
/// [`STRUCT_SWEEP_BUDGET_PCT`] is less: a small binary's sweep costs
/// milliseconds, and cutting it would only leave a record with two names.
const STRUCT_SWEEP_MIN_LINES: usize = 2_000;

/// (kuna `callerptr`) The share of the first pass's printed lines a statement
/// made of pointer-class votes alone may spend on redos, apart from
/// [`CALLEE_VOTE_BUDGET_PCT`], so it never takes a redo from a committed type.
const CALLER_PTR_BUDGET_PCT: usize = 2;

/// (kuna `structheadless`) The same for a statement new only in records read
/// past their start, which `structheadless off` never makes: those redos never
/// take one from a statement the binary would get without them. What this
/// budget has left in a round then goes to the statements the other two
/// declined, since the records also move what those queues hold. Under `off`
/// there is no such budget.
const HEADLESS_VOTE_BUDGET_PCT: usize = 2;

/// (kuna `libctypes`) The same for a statement new only in pointers to libc
/// records `libctypes glibc` laid out, which no other layout makes. Those
/// redos come after every other queue of the round and then take what the
/// main budget has left, so they never take a redo from a statement the
/// binary would get without the layouts.
const LIBC_VOTE_BUDGET_PCT: usize = 2;

/// (kuna `calleevote`) What redoing this function is charged: the lines its
/// first decompile printed.
pub(super) fn redo_charge(code: Option<&str>) -> usize {
    code.map_or(0, |c| c.lines().count())
}

/// (kuna `calleevote`) The key the ledger files a function under.
pub(super) fn vote_key(t: &FunctionEntry) -> Option<(i32, u64)> {
    Some((t.addr.get_space()?.get_index(), t.addr.get_offset()))
}

/// Park eligible callback prototypes, then redo only their planned targets.
/// Element-global convergence follows this round.
fn callback_park_round(
    prog: &mut ConsoleProgram,
    graph: &CallbackRefs,
    open: &BTreeSet<u64>,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
) {
    use kuna_decomp::kuna_callbacktype as cb;
    let trace = cb::trace();
    let decided = prog.arch().kuna_callbacktype.decided();
    if decided.is_empty() {
        return;
    }
    let index: BTreeMap<u64, usize> = targets
        .iter()
        .enumerate()
        .filter_map(|(i, t)| vote_key(t).map(|k| (k.1, i)))
        .collect();
    let mut again: BTreeSet<u64> = BTreeSet::new();
    for (value, seen) in decided {
        let Some(&at) = index.get(&value) else {
            if trace {
                eprintln!(
                    "[callbacktype] decline 0x{value:x} not-a-target ({})",
                    seen.declared_by
                );
            }
            continue;
        };
        // Every instruction the image shows taking the address has to be
        // accounted for by a callback argument. The instruction itself cannot
        // be matched -- by the time the argument is read, type propagation has
        // rebuilt it as a `PTRSUB` sited at the call, not at the `lea` -- so
        // the two halves of the question are asked separately: the reference
        // must sit in a function that handed this address to a slot, and there
        // must not be more references than there were arguments. A function
        // holding one `lea` for a `qsort` call and another for a store fails
        // the second. One hoisted `lea` feeding two registrations passes both
        // -- it is ONE instruction -- which is why `park` also asks each body
        // whether it used the address anywhere the slots do not account for.
        let taken = graph.address_taken_refs(value);
        let escapes = open.contains(&value)
            || taken.len() > seen.args
            || !taken
                .iter()
                .all(|(_, owner)| owner.is_some_and(|o| seen.owners.contains(&o)));
        let entry = targets[at].addr.clone();
        let name = targets[at].name.clone();
        let image = cb::ImageFacts {
            escapes,
            is_target: true,
            called_directly: graph.called_directly(value),
            callers: graph.direct_callers(value),
        };
        let outcome = cb::park(prog.arch_mut(), &entry, &name, image);
        match outcome {
            Ok(pieces) => {
                if trace {
                    eprintln!(
                        "[callbacktype] park {name} @0x{value:x} from {} params={}",
                        seen.declared_by,
                        pieces.intypes.len(),
                    );
                }
                again.insert(value);
            }
            Err(reason) => {
                if trace {
                    eprintln!(
                        "[callbacktype] decline {name} @0x{value:x} {} ({}) taken={:x?} owners={:x?} args={}",
                        reason.as_str(),
                        seen.declared_by,
                        taken,
                        seen.owners,
                        seen.args
                    );
                }
            }
        }
    }
    if again.is_empty() {
        return;
    }
    for &(i, park) in plan {
        let Some(key) = vote_key(&targets[i]) else {
            continue;
        };
        if !again.contains(&key.1) {
            continue;
        }
        let redo = Redo::of(prog, &targets[i], park, base);
        if slots.get(i).is_none_or(|first| kuna_console::project::redo_replaces(&first, &redo.again)) {
            slots.put(i, redo.again);
        } else {
            redo.discard(prog);
        }
    }
}

/// Decompile again each endless function whose callers show its parameters
/// ([`kuna_decomp::kuna_terminalargs`]). Its callers already print them.
fn terminal_args_round(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
) {
    if prog.arch().kuna_terminalargs.is_empty() {
        return;
    }
    for &(i, park) in plan {
        let target = &targets[i];
        if !kuna_decomp::kuna_terminalargs::park(prog.arch_mut(), &target.addr, &target.name) {
            continue;
        }
        let redo = Redo::of(prog, target, park, base);
        if slots.get(i).is_none_or(|first| kuna_console::project::redo_replaces(&first, &redo.again)) {
            slots.put(i, redo.again);
        } else {
            redo.discard(prog);
        }
    }
}

/// (kuna `calleevote`) Start recording, mark the functions whose callers are all
/// known direct calls, and return every target's expected call sites. An image
/// that cannot be read again leaves every function open.
fn open_callee_votes(
    prog: &mut ConsoleProgram,
    graph: &CallGraph,
    open: &BTreeSet<u64>,
    targets: &[FunctionEntry],
) -> BTreeMap<(i32, u64), Vec<u64>> {
    let mut expected = BTreeMap::new();
    #[expect(clippy::disallowed_types, reason = "Membership only; the ledger reads closed through contains.")]
    let mut closed = std::collections::HashSet::new();
    for t in targets {
        let Some(key) = vote_key(t) else { continue };
        let Some(sites) = graph.direct_call_sites(key.1, open) else {
            continue;
        };
        if !sites.is_empty() {
            closed.insert(key);
        }
        expected.insert(key, sites);
    }
    let ledger = &mut prog.arch_mut().kuna_calleevote;
    *ledger = kuna_decomp::kuna_calleevote::Ledger::default();
    ledger.closed = closed;
    ledger.recording = true;
    expected
}

/// (kuna `calleevote`) Decide what every function's callers state about it and
/// decompile the functions whose statement is new, in plan order so a redone
/// callee states its types again before its redone callers read them; then
/// decide again over what the redone functions pass, up to
/// [`CALLEE_VOTE_ROUNDS`] times. A redo that fails keeps the first body.
///
/// Each round's redos are admitted shortest first, against one budget for the
/// whole pass: every redo is charged the lines it reprints,
/// [`CALLEE_VOTE_BUDGET_PCT`] of what the first pass printed is what there is to
/// spend, and a function printing at most [`CALLEE_VOTE_MAX_LINES`] lines is
/// admitted even once that is gone. A function the budget cannot reach leaves
/// the ledger with its statement withdrawn, so nothing is stated about it, no
/// later round proposes it again and the convergence sweep has nothing to apply
/// to it -- exactly what a function over the flat bound used to get, on the
/// binaries that have no room for it.
fn callee_vote_rounds(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
    expected: &BTreeMap<(i32, u64), Vec<u64>>,
) {
    let printed = slots.printed();
    let mut budget = printed * CALLEE_VOTE_BUDGET_PCT / 100;
    let mut pointer_budget = printed * CALLER_PTR_BUDGET_PCT / 100;
    let mut headless_budget =
        if prog.arch().struct_headless.fires() { printed * HEADLESS_VOTE_BUDGET_PCT / 100 } else { 0 };
    let mut libc_budget = printed * LIBC_VOTE_BUDGET_PCT / 100;
    let opening = budget;
    let mut spent = 0usize;
    let mut redone = 0usize;
    if kuna_decomp::kuna_calleevote::trace() {
        eprintln!("[calleevote] {printed} lines printed, redo budget {budget} lines");
    }
    let index_of: BTreeMap<u64, usize> =
        targets.iter().enumerate().filter_map(|(i, t)| vote_key(t).map(|k| (k.1, i))).collect();
    let mut retyped = BTreeSet::new();
    for round in 0..CALLEE_VOTE_ROUNDS {
        // A caller the run holds no body for is taken to spell the name.
        let mut printed_by = |callers: &[u64], name: &str| {
            let names = [name.to_string()];
            callers.iter().any(|c| {
                index_of
                    .get(c)
                    .and_then(|&i| slots.get(i))
                    .is_none_or(|r| kuna_console::project::names_any_type(&r, &names))
            })
        };
        let changed = kuna_decomp::kuna_calleevote::decide(
            prog.arch_mut(),
            &|k| expected.get(&k).cloned(),
            &mut printed_by,
        );
        if kuna_decomp::kuna_calleevote::trace() {
            eprintln!(
                "[calleevote] round {}: {} functions decompiled again",
                round + 1,
                changed.len()
            );
        }
        if changed.is_empty() {
            break;
        }
        #[expect(clippy::disallowed_types, reason = "Membership only; the ordered plan determines redo order.")]
        let changed: std::collections::HashSet<(i32, u64)> = changed.into_iter().collect();
        let queue: Vec<(usize, (i32, u64))> = plan
            .iter()
            .filter_map(|&(index, _)| {
                let key = vote_key(&targets[index]).filter(|k| changed.contains(k))?;
                Some((slots.lines(index), key))
            })
            .collect();
        let caller_ptr = prog.arch().caller_ptr;
        let (pointers_only, queue): (Vec<_>, Vec<_>) = queue
            .into_iter()
            .partition(|(_, key)| caller_ptr && prog.arch().kuna_calleevote.pointers_only(*key));
        let (headless_only, queue): (Vec<_>, Vec<_>) =
            queue.into_iter().partition(|(_, key)| prog.arch().kuna_calleevote.headless_only(*key));
        let (libc_only, queue): (Vec<_>, Vec<_>) =
            queue.into_iter().partition(|(_, key)| prog.arch().kuna_calleevote.libc_only(*key));
        let (mut admitted, mut declined) = admit_within_budget(queue, &mut budget, &mut spent);
        let (more, refused) = admit_within_budget(pointers_only, &mut pointer_budget, &mut spent);
        admitted.extend(more);
        declined.extend(refused);
        let (more, refused) = admit_within_budget(headless_only, &mut headless_budget, &mut spent);
        admitted.extend(more);
        let (more, mut declined) = admit_within_budget(declined, &mut headless_budget, &mut spent);
        admitted.extend(more);
        declined.extend(refused);
        let (more, refused) = admit_within_budget(libc_only, &mut libc_budget, &mut spent);
        admitted.extend(more);
        let (more, refused) = admit_within_budget(refused, &mut budget, &mut spent);
        admitted.extend(more);
        declined.extend(refused);
        for (charge, key) in declined {
            if kuna_decomp::kuna_calleevote::trace() {
                eprintln!(
                    "[calleevote] 0x{:x} declined: {charge} lines, {budget} left",
                    key.1
                );
            }
            prog.arch_mut().kuna_calleevote.decline(key);
        }
        for &(index, park) in plan {
            let Some(key) = vote_key(&targets[index]).filter(|k| admitted.contains(k)) else {
                continue;
            };
            let redo = Redo::of(prog, &targets[index], park, base);
            redone += 1;
            match slots.get(index) {
                Some(first) if !same_arity(&first, &redo.again) => {
                    redo.discard(prog);
                    prog.arch_mut().kuna_calleevote.forget(key);
                }
                Some(first)
                    if !kuna_console::project::redo_replaces(&first, &redo.again)
                        || narrow_changed(prog, key, redo.before.narrow()) =>
                {
                    redo.discard(prog)
                }
                _ => {
                    prog.arch_mut().kuna_calleevote.keep(key);
                    retyped.insert(key);
                    slots.put(index, redo.again);
                }
            }
        }
    }
    // A caller that cast its argument to what the callee took it as before names
    // a type the callee no longer has.
    let viewers = prog.arch().kuna_calleevote.viewers(&retyped);
    for &(index, park) in plan {
        if vote_key(&targets[index]).is_none_or(|k| !viewers.contains(&k.1)) {
            continue;
        }
        let redo = Redo::of(prog, &targets[index], park, base);
        redone += 1;
        let kept = slots.get(index).is_none_or(|first| {
            same_arity(&first, &redo.again) && kuna_console::project::redo_replaces(&first, &redo.again)
        });
        let narrow = vote_key(&targets[index]).is_some_and(|k| narrow_changed(prog, k, redo.before.narrow()));
        if kept && !narrow {
            slots.put(index, redo.again);
        } else {
            redo.discard(prog);
        }
    }
    if kuna_decomp::kuna_calleevote::trace() {
        eprintln!("[calleevote] redo pass: {redone} decompiles, {spent} lines reprinted of {opening} budgeted");
    }
    prog.arch_mut().kuna_calleevote.recording = false;
}

#[expect(clippy::disallowed_types, reason = "Admitted membership is unordered; declined charges retain sorted order.")]
type BudgetAdmission<K> = (std::collections::HashSet<K>, Vec<(usize, K)>);

/// (kuna `calleevote`) Split this round's candidates -- one `(charge, key)` pair
/// per function the decision changed, charged the lines its first decompile
/// printed -- into the ones the pass decompiles again and the ones it declines.
///
/// Admitted: every function printing at most [`CALLEE_VOTE_MAX_LINES`] lines --
/// the shapes the vote exists for, which are redone whatever the budget says --
/// plus the longest prefix of the rest, shortest first, that `budget` still
/// covers. `budget` and `spent` carry across rounds, so what an early round
/// bought a later one cannot.
///
/// Ties go to the lower (space, address) key, so admission is a function of the
/// program and not of the order the plan visits it.
fn admit_within_budget<K: Ord + std::hash::Hash>(
    mut queue: Vec<(usize, K)>,
    budget: &mut usize,
    spent: &mut usize,
) -> BudgetAdmission<K> {
    queue.sort_unstable();
    #[expect(clippy::disallowed_types, reason = "Membership only; queue sorting determines admission and decline order.")]
    let mut admitted = std::collections::HashSet::new();
    let mut declined = Vec::new();
    for (charge, key) in queue {
        if charge <= CALLEE_VOTE_MAX_LINES || charge <= *budget {
            *budget = budget.saturating_sub(charge);
            *spent += charge;
            admitted.insert(key);
        } else {
            declined.push((charge, key));
        }
    }
    (admitted, declined)
}

/// (kuna `calleevote`) Does a redo keep the first decompile's parameters and
/// frame variables (`register` rows aside), by count? A caller's vote moves
/// types only, so a redo that moves either is not the vote's doing: decompiling
/// a function a second time in one session can recover a stack parameter the
/// first decompile did not (bash -O2 `sub_7ea70` gains an unused `unsigned int
/// a6`), and such a redo keeps the first body.  The pieces `slotsplit` cut
/// from one frame row count as that row, so the split, which follows the
/// declared types, never decides a redo.
fn same_arity(first: &FuncResult, again: &FuncResult) -> bool {
    let params = |r: &FuncResult| r.variables.iter().filter(|v| v.is_param).count();
    let declared = |r: &FuncResult| {
        let head = r
            .code
            .as_deref()
            .and_then(|c| c.lines().next())
            .unwrap_or("");
        let inner = head
            .find('(')
            .and_then(|o| head.rfind(')').map(|c| &head[o + 1..c]))
            .unwrap_or("");
        if inner.trim().is_empty() || inner.trim() == "void" {
            0
        } else {
            inner.matches(',').count() + 1
        }
    };
    let frame = |r: &FuncResult| r.variables.iter().filter(|v| v.kind() != "register" && !v.split_piece).count();
    frame(first) == frame(again)
        && params(first) == params(again)
        && declared(first) == declared(again)
}

/// (kuna `protoorder` + `structsynth`) The batch's convergence sweep
/// (`converge_synthesized_structs`) for the callee-first order: decompile once
/// more, in plan order and with each target's own park decision, exactly the
/// results that name a superseded structure. A redone callee states its survivor
/// type again before its redone callers read it, and a statement naming a
/// superseded structure is forgotten before anything is redone, so no redo reads
/// one: not a recursive function's own, and not a cycle partner planned after it.
/// Not under `lock`, where a parked prototype is declared and a second decompile
/// would read its own.
///
/// The redos are admitted shortest first within [`STRUCT_SWEEP_BUDGET_PCT`] of
/// what the first pass printed (at least [`STRUCT_SWEEP_MIN_LINES`]), and a
/// function of at most [`CALLEE_VOTE_MAX_LINES`] lines is always admitted. A
/// function the budget cannot reach keeps its first body, which names a
/// superseded structure that is still defined and still answers for it, as a
/// function out of the survivor's reach does.
fn converge_callee_first(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
) {
    if prog.arch().protoorder == kuna_decomp::kuna_protoorder::ProtoOrderMode::Lock {
        return;
    }
    if prog.arch().struct_merge.flows() {
        return super::return_units::converge(prog, targets, plan, base, slots);
    }
    let stale = kuna_console::project::superseded_struct_names(prog);
    if stale.is_empty() {
        return;
    }
    let names = kuna_console::project::TypeNames::new(&stale);
    let naming: BTreeSet<usize> = plan
        .iter()
        .map(|&(index, _)| index)
        .filter(|&index| slots.get(index).is_some_and(|r| names.named_by(&r)))
        .collect();
    let queue = naming
        .iter()
        .filter_map(|&index| Some((slots.lines(index), vote_key(&targets[index])?)))
        .collect();
    let mut budget = sweep_budget(slots);
    let mut spent = 0;
    let (admitted, _) = admit_within_budget(queue, &mut budget, &mut spent);
    if kuna_decomp::kuna_calleevote::trace() {
        eprintln!(
            "[structsweep] {} superseded, {} functions name one, {} redone, {spent} lines",
            stale.len(),
            naming.len(),
            admitted.len()
        );
    }
    forget_statements_naming(prog, &stale);
    // (kuna `pltlocal`) A bound PLT stub has only its export's statement, which
    // the forgetting above may have dropped: it is redone after every other
    // function, once the export has stated again, and keeps its first decompile
    // when the budget left the export out.
    let planned: Vec<(usize, bool, Option<u64>)> = plan
        .iter()
        .map(|&(index, park)| {
            let export = kuna_decomp::kuna_pltlocal::target_of(&prog.arch().plt_local, targets[index].addr.get_offset());
            (index, park, export)
        })
        .collect();
    let naming_at: BTreeSet<u64> = naming.iter().map(|&index| targets[index].addr.get_offset()).collect();
    let mut redone = BTreeSet::new();
    let stubs_last = planned.iter().filter(|p| p.2.is_none()).chain(planned.iter().filter(|p| p.2.is_some()));
    for &(index, park, export) in stubs_last {
        let key = vote_key(&targets[index]);
        if !naming.contains(&index) || key.is_some_and(|k| !admitted.contains(&k)) {
            continue;
        }
        if export.is_some_and(|e| naming_at.contains(&e) && !redone.contains(&e)) {
            continue;
        }
        redone.insert(targets[index].addr.get_offset());
        let redo = Redo::of(prog, &targets[index], park, base);
        let kept = key.is_none_or(|k| !narrow_changed(prog, k, redo.before.narrow()));
        if kept && slots.get(index).is_none_or(|first| kuna_console::project::redo_replaces(&first, &redo.again)) {
            slots.put(index, redo.again);
        } else {
            redo.discard(prog);
        }
    }
}

/// The lines the convergence sweep may reprint.
pub(super) fn sweep_budget(slots: &ResultStore) -> usize {
    (slots.printed() * STRUCT_SWEEP_BUDGET_PCT / 100).max(STRUCT_SWEEP_MIN_LINES)
}

/// Forget every statement that names one of `names`.
pub(super) fn forget_statements_naming(prog: &mut ConsoleProgram, names: &[String]) {
    kuna_decomp::kuna_protoorder::forget_statements_naming(prog.arch_mut(), names);
    kuna_decomp::kuna_calleevote::forget_statements_naming(prog.arch_mut(), names);
    kuna_decomp::kuna_callrettype::forget_statements_naming(prog.arch_mut(), names);
}

/// (kuna `narrowret`) Did the decompile just made of the function keyed `k`
/// change the narrow value it states from `before`?  Outside the voidret
/// settling no reader is decompiled again, and a reader that narrowed its call
/// to the old statement reads a value the new one does not promise, so such a
/// redo is not kept. A callback parked at its slot's prototype is the
/// exception: the slot declares its return.
pub(super) fn narrow_changed(prog: &ConsoleProgram, k: (i32, u64), before: Option<&kuna_decomp::kuna_narrowret::NarrowReturn>) -> bool {
    !kuna_decomp::kuna_narrowret::same_statement(before, kuna_decomp::kuna_narrowret::statement(prog.arch(), k).as_deref())
}

/// What a function stated for its callers, by key.
type Stated = Vec<((i32, u64), std::rc::Rc<kuna_decomp::kuna_protoorder::RecoveredTypes>)>;

/// The statements of the functions a PLT stub is bound to, read before the
/// `structsynth` sweep, which forgets the statement of an export it may leave
/// unredone with its first body.
fn export_statements(prog: &ConsoleProgram) -> Stated {
    let bound_definitions: BTreeSet<u64> = prog.arch().plt_local.iter().map(|&(_, definition)| definition).collect();
    let stated = &prog.arch().kuna_protoorder_types;
    stated.iter().filter(|(k, _)| bound_definitions.contains(&k.1)).map(|(k, v)| (*k, v.clone())).collect()
}

/// (kuna `gottailcall`) Decompile the bound PLT stubs of `plan` once more, after
/// every round, each with the prototype its export's last decompile states.
/// Until then a stub is decompiled as any other function is
/// (`kuna_gottailcall::Ledger::rounds`), so what the rounds read of it does not
/// depend on that prototype. The rounds end here. Nothing reads a stub's last decompile. The entries
/// that jump to another stub (Thumb's, in front of an ARM one) come last.
/// `stated` is what the exports stated before the `structsynth` sweep, for one
/// that has no later statement.
fn decompile_bound_stubs(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    stated: Stated,
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
) {
    let table = std::rc::Rc::clone(&prog.arch().plt_local);
    let at = |index: usize| targets[index].addr.get_offset();
    let bound = |index: usize| kuna_decomp::kuna_pltlocal::target_of(&table, at(index)).is_some();
    let (entries, stubs): (Vec<_>, Vec<_>) = plan
        .iter()
        .filter(|&&(index, _)| bound(index))
        .partition(|&&(index, _)| kuna_decomp::kuna_pltlocal::is_thumb_entry(&table, at(index)));
    if entries.is_empty() && stubs.is_empty() {
        return;
    }
    for (k, types) in stated {
        prog.arch_mut().kuna_protoorder_types.entry(k).or_insert(types);
    }
    let keys = stubs.iter().chain(&entries).filter_map(|&&(index, _)| vote_key(&targets[index])).collect();
    kuna_decomp::kuna_gottailcall::end_rounds(prog.arch_mut(), &keys);
    for &(index, park) in stubs.into_iter().chain(entries) {
        let last = decompile_planned(prog, &targets[index], park, base);
        if slots.get(index).is_none_or(|first| kuna_console::project::redo_replaces(&first, &last)) {
            slots.put(index, last);
        }
    }
}

/// A redo of a planned target in a round that may keep the target's first
/// result, with what the target had stated before the redo
/// ([`kuna_decomp::kuna_protoorder::Statements`]). The redo states anew as it
/// parks and records, so a round that keeps the first result
/// [`Redo::discard`]s the redo, which puts that back: whatever rule drops it
/// (the arity or the narrow return moved, or its C failed after it parked), a
/// caller, a round's vote or a bound PLT stub after it reads what the bodies
/// the run prints state.
pub(super) struct Redo {
    /// The redo's result.
    pub(super) again: FuncResult,
    /// What the target stated before it.
    pub(super) before: kuna_decomp::kuna_protoorder::Statements,
    /// The target's entry, for the trace.
    at: u64,
}

impl Redo {
    /// Decompile `target` again, after reading what it has stated.
    pub(super) fn of(
        prog: &mut ConsoleProgram,
        target: &FunctionEntry,
        park: bool,
        base: &kuna_console::project::DecompileOptions,
    ) -> Redo {
        let before = kuna_decomp::kuna_protoorder::Statements::of(prog.arch(), &target.addr);
        Redo { again: decompile_planned(prog, target, park, base), before, at: target.addr.get_offset() }
    }

    /// Keep the target's first result: put back what it stated before the redo.
    pub(super) fn discard(self, prog: &mut ConsoleProgram) {
        self.before.restore(prog.arch_mut());
        if kuna_decomp::kuna_gottailcall::trace() {
            eprintln!("[gottailcall] a round dropped the redo of 0x{:x}: its statements are put back", self.at);
        }
    }
}

/// Decompile one planned target with its prototype-parking decision.
fn decompile_planned(
    prog: &mut ConsoleProgram,
    target: &FunctionEntry,
    park: bool,
    base: &kuna_console::project::DecompileOptions,
) -> FuncResult {
    let opts = kuna_console::project::DecompileOptions {
        park_recovered_proto: park,
        ..*base
    };
    kuna_console::project::decompile_entry(prog, target.clone(), &opts)
}

#[cfg(test)]
mod calleevote_stored_tests {
    use super::*;

    #[test]
    fn sparse_redos_keep_plan_order_duplicates_spaces_and_park_flags() {
        let ranks = RedoRanks::default();
        let plan: Vec<_> = (0..64).rev().map(|i| (i, i % 3 == 0)).collect();
        let key = |i: usize| (i != 5).then_some(((i % 2) as i32, (i / 2 % 16) as u64));
        let keys = BTreeSet::from([(0, 3), (1, 2), (1, 99)]);
        let expected: Vec<_> = plan.iter().copied().filter(|&(i, _)| key(i).is_some_and(|k| keys.contains(&k))).collect();
        let matched = ranks.select(&plan, &keys, key).unwrap();
        assert_eq!(matched.iter().map(|&r| plan[r]).collect::<Vec<_>>(), expected);
        let other = BTreeSet::from([(0, 2)]);
        assert_eq!(ranks.select(&plan, &other, |_| panic!("plan was rescanned")).unwrap(), [27, 59]);
        let all = (0..64).filter_map(key).collect();
        assert!(ranks.select(&plan, &all, key).is_none());
    }

    #[test]
    fn budget_admission_ties_use_space_then_address() {
        let queue = vec![(40, (2, 0x1000)), (40, (1, 0x3000)), (40, (1, 0x2000))];
        for queue in [queue.clone(), queue.into_iter().rev().collect()] {
            let mut budget = 40;
            let mut spent = 0;
            let (admitted, declined) = admit_within_budget(queue, &mut budget, &mut spent);
            assert_eq!(admitted.len(), 1);
            assert!(admitted.contains(&(1, 0x2000)));
            assert_eq!(declined, [(40, (1, 0x3000)), (40, (2, 0x1000))]);
            assert_eq!((budget, spent), (0, 40));
        }
    }

    /// (kuna `calleevote`) What a redo is charged: the lines it reprints, and a
    /// function that failed has no body to measure.
    #[test]
    fn a_redo_is_charged_the_lines_it_reprints() {
        let getter = "long get_cap(void *a0)\n{\n  return *(long *)((long)a0 + 0x18);\n}\n";
        assert_eq!(redo_charge(Some(getter)), 4);
        let long: String = (0..=CALLEE_VOTE_MAX_LINES)
            .map(|i| format!("  v{i} = v{i} + 1;\n"))
            .collect();
        assert_eq!(redo_charge(Some(&long)), CALLEE_VOTE_MAX_LINES + 1);
        assert_eq!(redo_charge(None), 0);
    }

    /// (kuna `calleevote`) The budget is a share of what the binary printed:
    /// a long body is bought where the run has room for it and refused where it
    /// is not, while a short one is redone either way.
    #[test]
    fn the_budget_is_a_share_of_what_the_first_pass_printed() {
        /// One round through the real admission, over a binary that printed
        /// `printed` lines: the charges admitted and the charges declined (both
        /// sorted), what is left of the budget, and what was spent.
        fn spend(printed: usize, charges: &[usize]) -> (Vec<usize>, Vec<usize>, usize, usize) {
            let queue: Vec<(usize, (i32, u64))> = charges
                .iter()
                .enumerate()
                .map(|(i, &c)| (c, (1i32, 0x1000 + i as u64)))
                .collect();
            let by_key: std::collections::HashMap<(i32, u64), usize> =
                queue.iter().map(|&(c, k)| (k, c)).collect();
            let mut budget = printed * CALLEE_VOTE_BUDGET_PCT / 100;
            let mut spent = 0usize;
            let (admitted, declined) = admit_within_budget(queue, &mut budget, &mut spent);
            let mut taken: Vec<usize> = admitted.iter().map(|k| by_key[k]).collect();
            taken.sort_unstable();
            (
                taken,
                declined.iter().map(|&(c, _)| c).collect(),
                budget,
                spent,
            )
        }
        // A 20,000-line binary buys a 90-line and a 300-line body; a 2,000-line
        // one buys only the 90; a 1,000-line one buys neither.
        assert_eq!(spend(20_000, &[300, 90]).0, vec![90, 300]);
        assert_eq!(spend(2_000, &[300, 90]), (vec![90], vec![300], 10, 90));
        assert_eq!(spend(1_000, &[300, 90]), (vec![], vec![90, 300], 50, 0));
        // The short bodies the vote exists for are redone whatever is left, and
        // what they spend is what leaves no room for a long one. Once the budget
        // is gone it stays at zero rather than wrapping.
        assert_eq!(spend(400, &[30, 30, 90]), (vec![30, 30], vec![90], 0, 60));
        assert_eq!(spend(40, &[30, 30]), (vec![30, 30], vec![], 0, 60));
        // Shortest first is by charge, not by the order the plan lists them:
        // the 40-line body is bought and the 60-line one declined either way.
        let budgeted = spend(1_000, &[60, 40]);
        assert_eq!(budgeted, (vec![40], vec![60], 10, 40));
        assert_eq!(spend(1_000, &[40, 60]), budgeted);
    }

    /// (kuna `structsynth`) The convergence sweep redoes what its share of the
    /// first pass covers, shortest first, and declines the long bodies past it.
    #[test]
    fn the_struct_sweep_declines_long_bodies_past_its_share() {
        let mut budget = (40_000 * STRUCT_SWEEP_BUDGET_PCT / 100).max(STRUCT_SWEEP_MIN_LINES);
        let queue = vec![(1_500, (1, 0x4000)), (12, (1, 0x1000)), (1_500, (1, 0x3000)), (300, (1, 0x2000))];
        let (admitted, declined) = admit_within_budget(queue, &mut budget, &mut 0);
        let mut admitted: Vec<u64> = admitted.into_iter().map(|k| k.1).collect();
        admitted.sort_unstable();
        assert_eq!(admitted, [0x1000, 0x2000, 0x3000]);
        assert_eq!(declined, [(1_500, (1, 0x4000))]);
    }

    /// (kuna `calleevote`) The budget is one pass-wide allowance: what an early
    /// round spends a later one no longer has.
    #[test]
    fn the_budget_carries_across_rounds() {
        let mut budget = 100usize;
        let mut spent = 0usize;
        let first = admit_within_budget(vec![(90, (1, 0x2000))], &mut budget, &mut spent);
        assert_eq!(
            (first.0.len(), first.1.len(), budget, spent),
            (1, 0, 10, 90)
        );
        let second = admit_within_budget(vec![(90, (1, 0x3000))], &mut budget, &mut spent);
        assert_eq!(
            (second.0.len(), second.1.len(), budget, spent),
            (0, 1, 10, 90)
        );
    }
}
