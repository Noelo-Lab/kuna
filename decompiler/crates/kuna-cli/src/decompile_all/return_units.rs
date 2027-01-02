//! (kuna `structmerge flow`) The convergence sweep that never leaves a caller
//! behind.
//!
//! C reads a call's result at the type the callee declares: after `unsigned int
//! *f()` becomes `struct_2 *f()`, the `f(x)[2]` a caller printed is another
//! address, and `long v = f(x)` is not C. So a function whose return type the
//! sweep changes is decompiled again together with every function whose C rests
//! on that type ([`kuna_decomp::kuna_structflow::Uses`]), and with the same of
//! each of those that hands the result on, since its own return follows. The
//! budget admits or declines such a unit as a whole: it decides how many
//! functions take a new return type, never how many callers keep the old one.
//!
//! The units are chosen before anything is printed, from what the first pass
//! printed. A redo can still move a return nothing foretold. Its readers are
//! then redone with what the budget has left, or, where that is not enough, the
//! function, everything printed against its new return and everything that
//! rests on those go back to their first bodies.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_console::engine::{ConsoleProgram, FunctionEntry};
use kuna_decomp::dtype::Datatype;
use kuna_decomp::kuna_structflow::{same_output, Source};

use super::callee_first::{
    forget_statements_naming, narrow_changed, sweep_budget, vote_key, Redo, CALLEE_VOTE_MAX_LINES,
};
use super::result_store::{ResultStore, Slot};

type Key = (i32, u64);
type Output = Option<Rc<Datatype>>;
/// Callee -> each function whose C rests on its return type, and whether that
/// function hands the result on.
type Readers = BTreeMap<Key, Vec<(Key, bool)>>;

/// How many times the readers of a return nothing foretold are redone.
const LATE_ROUNDS: usize = 4;

/// The run's functions, in the order the sweep redoes them: callees first, and
/// a bound PLT stub, which only states what its export states, after its export.
struct Order {
    at: BTreeMap<Key, (usize, bool)>,
    keys: Vec<Key>,
    /// Bound PLT stub -> its export.
    bound: BTreeMap<Key, Key>,
}

impl Order {
    fn of(prog: &ConsoleProgram, targets: &[FunctionEntry], plan: &[(usize, bool)]) -> Order {
        let at: BTreeMap<Key, (usize, bool)> =
            plan.iter().filter_map(|&(i, park)| Some((vote_key(&targets[i])?, (i, park)))).collect();
        let table = &prog.arch().plt_local;
        let bound: BTreeMap<Key, Key> = at
            .keys()
            .filter_map(|&k| Some((k, (k.0, kuna_decomp::kuna_pltlocal::target_of(table, k.1)?))))
            .filter(|(k, export)| k != export && at.contains_key(export))
            .collect();
        let mut stubs: BTreeMap<Key, Vec<Key>> = BTreeMap::new();
        for (&stub, &export) in &bound {
            stubs.entry(export).or_default().push(stub);
        }
        let mut keys = Vec::new();
        for k in plan.iter().filter_map(|&(i, _)| vote_key(&targets[i])).filter(|k| !bound.contains_key(k)) {
            let mut work = vec![k];
            while let Some(k) = work.pop() {
                keys.push(k);
                work.extend(stubs.remove(&k).into_iter().flatten().rev());
            }
        }
        Order { at, keys, bound }
    }

    /// Every callee whose return type the latest C of `k` rests on, and whether
    /// `k` hands the result on.
    fn reads(&self, prog: &ConsoleProgram, k: Key) -> Vec<(Key, bool)> {
        let uses = prog.arch().kuna_structflow.uses.get(&k);
        let own = uses.into_iter().flat_map(|u| u.reads.iter().map(|(&c, &on)| (c, on)));
        own.chain(self.bound.get(&k).map(|&export| (export, true))).collect()
    }

    fn readers(&self, prog: &ConsoleProgram) -> Readers {
        let mut out = Readers::new();
        for &k in &self.keys {
            for (callee, on) in self.reads(prog, k) {
                out.entry(callee).or_default().push((k, on));
            }
        }
        out
    }
}

/// What the sweep admits, unit by unit.
struct Units<'a> {
    readers: &'a Readers,
    /// The functions whose return type a redo changes.
    changing: &'a BTreeSet<Key>,
    lines: &'a BTreeMap<Key, usize>,
    admitted: BTreeSet<Key>,
    budget: usize,
    spent: usize,
}

impl Units<'_> {
    /// What redoing `members` is charged: the lines of those longer than
    /// [`CALLEE_VOTE_MAX_LINES`], which the budget has to cover, and of all.
    fn charge<'k>(&self, members: impl Iterator<Item = &'k Key>) -> (usize, usize) {
        members.filter(|m| !self.admitted.contains(m)).fold((0, 0), |(long, all), m| {
            let l = self.lines.get(m).copied().unwrap_or(0);
            (long + if l > CALLEE_VOTE_MAX_LINES { l } else { 0 }, all + l)
        })
    }

    /// Everything to redo with `root`, whose own return changes when `moves`;
    /// `None` once it is more than `budget` covers.
    fn unit(&self, root: Key, moves: bool, budget: usize) -> Option<BTreeSet<Key>> {
        let mut members = BTreeSet::from([root]);
        let mut open: Vec<Key> = moves.then_some(root).into_iter().collect();
        let mut opened: BTreeSet<Key> = open.iter().copied().collect();
        while let Some(k) = open.pop() {
            for &(reader, on) in self.readers.get(&k).into_iter().flatten() {
                members.insert(reader);
                if (on || self.changing.contains(&reader)) && opened.insert(reader) {
                    open.push(reader);
                }
            }
            if self.charge(members.iter()).0 > budget {
                return None;
            }
        }
        Some(members)
    }

    /// Admit the units of `roots`, cheapest first, within `share` of the budget.
    fn admit(&mut self, roots: impl Iterator<Item = (Key, bool)>, share: usize) {
        let mut share = share.min(self.budget);
        let mut queue: Vec<((usize, usize), Key, BTreeSet<Key>)> = roots
            .filter_map(|(k, moves)| self.unit(k, moves, share).map(|u| (self.charge(u.iter()), k, u)))
            .collect();
        queue.sort_unstable();
        for (_, _, members) in queue {
            let (long, all) = self.charge(members.iter());
            if long <= share {
                share = share.saturating_sub(all);
                self.budget = self.budget.saturating_sub(all);
                self.spent += all;
                self.admitted.extend(members);
            }
        }
    }
}

/// The redos of one sweep, and how to take them back.
struct Sweep<'a> {
    order: &'a Order,
    targets: &'a [FunctionEntry],
    base: &'a kuna_console::project::DecompileOptions,
    /// What every function returned before the sweep.
    first_output: BTreeMap<Key, Output>,
    /// The body and the statements of each function touched, before the sweep.
    first: BTreeMap<Key, (Option<Slot>, kuna_decomp::kuna_protoorder::Statements)>,
    /// Each function whose redo is kept -> what the callees its C rests on
    /// returned when it was made.
    kept: BTreeMap<Key, BTreeMap<Key, Output>>,
}

impl Sweep<'_> {
    fn keep_first(&mut self, prog: &ConsoleProgram, slots: &ResultStore, k: Key) {
        let index = self.order.at[&k].0;
        self.first.entry(k).or_insert_with(|| {
            (slots.snapshot(index), kuna_decomp::kuna_protoorder::Statements::of(prog.arch(), &self.targets[index].addr))
        });
    }

    fn put_back(&mut self, prog: &mut ConsoleProgram, slots: &mut ResultStore, k: Key) {
        if let Some((slot, stated)) = self.first.get(&k) {
            slots.restore(self.order.at[&k].0, slot.clone());
            stated.restore(prog.arch_mut());
        }
        self.kept.remove(&k);
    }

    /// Decompile `keys` again, callees first. A redo that fails or moves the
    /// narrow return keeps the function's last body.
    fn redo(&mut self, prog: &mut ConsoleProgram, slots: &mut ResultStore, keys: &BTreeSet<Key>) {
        for &k in self.order.keys.iter().filter(|k| keys.contains(k)) {
            // A bound PLT stub says what its export does, once that has stated again.
            if self.order.bound.get(&k).is_some_and(|e| keys.contains(e) && !self.kept.contains_key(e)) {
                self.put_back(prog, slots, k);
                continue;
            }
            self.keep_first(prog, slots, k);
            let (index, park) = self.order.at[&k];
            let own = prog.arch().kuna_structflow.output(k).cloned();
            let redo = Redo::of(prog, &self.targets[index], park, self.base);
            if narrow_changed(prog, k, redo.before.narrow())
                || !slots.get(index).is_none_or(|first| kuna_console::project::redo_replaces(&first, &redo.again))
            {
                if self.kept.contains_key(&k) {
                    redo.discard(prog);
                } else {
                    self.put_back(prog, slots, k);
                }
                continue;
            }
            slots.put(index, redo.again);
            let seen = self.order.reads(prog, k).into_iter().map(|(c, _)| {
                (c, if c == k { own.clone() } else { prog.arch().kuna_structflow.output(c).cloned() })
            });
            let seen = seen.collect();
            self.kept.insert(k, seen);
        }
    }

    /// Every function whose C was printed against a return type its callee no
    /// longer has, with that callee.
    fn stale(&self, prog: &ConsoleProgram) -> Vec<(Key, Key)> {
        let flow = &prog.arch().kuna_structflow;
        let none = None;
        let mut out = Vec::new();
        for &k in &self.order.keys {
            let seen = self.kept.get(&k);
            for (c, _) in self.order.reads(prog, k) {
                let was = seen.and_then(|s| s.get(&c)).unwrap_or_else(|| self.first_output.get(&c).unwrap_or(&none));
                if self.order.at.contains_key(&c) && !same_output(was.as_ref(), flow.output(c)) {
                    out.push((k, c));
                }
            }
        }
        out
    }

    /// Put back `roots`, then everything printed against what they returned and
    /// everything whose return what is put back does not know.
    fn roll_back(&mut self, prog: &mut ConsoleProgram, slots: &mut ResultStore, roots: BTreeSet<Key>) {
        let mut gone: BTreeSet<Key> = BTreeSet::new();
        let mut next = roots;
        while !next.is_empty() {
            for k in std::mem::take(&mut next) {
                self.put_back(prog, slots, k);
                gone.insert(k);
            }
            for (k, c) in self.stale(prog) {
                if gone.contains(&c) && self.kept.contains_key(&k) {
                    next.insert(k);
                } else if gone.contains(&k) && self.kept.contains_key(&c) {
                    next.insert(c);
                }
            }
        }
    }

    /// Redo, or else take back, until no function is printed against a return
    /// type its callee does not have.
    fn settle(
        &mut self,
        prog: &mut ConsoleProgram,
        slots: &mut ResultStore,
        lines: &BTreeMap<Key, usize>,
        mut budget: usize,
    ) -> (usize, usize) {
        let (mut late, mut undone) = (0, 0);
        for round in 0.. {
            let stale = self.stale(prog);
            if stale.is_empty() {
                break;
            }
            let mut groups: BTreeMap<Key, BTreeSet<Key>> = BTreeMap::new();
            for (k, c) in stale {
                groups.entry(c).or_default().insert(k);
            }
            let charge = |members: &BTreeSet<Key>, again: &BTreeSet<Key>| -> usize {
                let of = |m: &Key| lines.get(m).copied().filter(|&l| l > CALLEE_VOTE_MAX_LINES);
                members.iter().filter(|m| !again.contains(m)).filter_map(of).sum()
            };
            let mut queue: Vec<(usize, Key)> = groups.iter().map(|(&c, m)| (charge(m, &BTreeSet::new()), c)).collect();
            queue.sort_unstable();
            let (mut again, mut refused) = (BTreeSet::new(), BTreeSet::new());
            for (_, c) in queue {
                let cost = charge(&groups[&c], &again);
                if round < LATE_ROUNDS && cost <= budget {
                    budget -= cost;
                    again.extend(groups[&c].iter().copied());
                } else if self.kept.contains_key(&c) {
                    refused.insert(c);
                } else {
                    // The callee is back at its first body: its reader goes back too.
                    refused.extend(groups[&c].iter().copied());
                }
            }
            if !refused.is_empty() {
                let before = self.kept.len();
                self.roll_back(prog, slots, refused);
                undone += before - self.kept.len();
                continue;
            }
            late += again.len();
            self.redo(prog, slots, &again);
        }
        (late, undone)
    }
}

/// Does `t` name one of `names`, through any depth of pointer?
fn names_one(t: &Datatype, names: &BTreeSet<&str>) -> bool {
    names.contains(t.get_name()) || t.get_ptr_to().is_some_and(|p| names_one(&p, names))
}

/// The convergence sweep under `structmerge flow`: decide the merge, and
/// decompile again every function that names a superseded record, every function
/// whose return takes a union and every function whose C rests on either's
/// return type, within the sweep's budget.
pub(super) fn converge(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
) {
    prog.arch_mut().kuna_structflow.recording = false;
    let flowed = kuna_decomp::kuna_structflow::decide(prog.arch_mut());
    // The records merged with the records of the values passed to them are as
    // stale as a superseded one, and a union may supersede a record no flow
    // reached.
    let mut stale = kuna_console::project::superseded_struct_names(prog);
    stale.extend(flowed.records);
    stale.sort();
    stale.dedup();
    if stale.is_empty() && flowed.returning.is_empty() {
        return;
    }
    let order = Order::of(prog, targets, plan);
    let names = kuna_console::project::TypeNames::new(&stale);
    let naming: BTreeSet<Key> = order
        .keys
        .iter()
        .copied()
        .filter(|k| slots.get(order.at[k].0).is_some_and(|r| names.named_by(&r)))
        .collect();
    let gone: BTreeSet<&str> = stale.iter().map(String::as_str).collect();
    let flow = &prog.arch().kuna_structflow;
    // A function that returns a record the merge renamed, or a parameter whose
    // record it renamed, returns another type once it is redone.
    let renamed = |k: &Key| {
        flow.output(*k).is_some_and(|t| names_one(t, &gone))
            || flow.summaries.get(k).is_some_and(|s| {
                s.returns.iter().any(|r| matches!(r, Source::Param(j) if s.params.get(*j).is_some_and(|p| {
                    p.record.as_ref().is_some_and(|r| gone.contains(r.get_name()))
                })))
            })
    };
    let (renaming, others): (BTreeSet<Key>, BTreeSet<Key>) = naming.iter().partition(|k| renamed(k));
    let changing: BTreeSet<Key> =
        renaming.iter().chain(&flowed.returning).copied().filter(|k| order.at.contains_key(k)).collect();
    let readers = order.readers(prog);
    let lines: BTreeMap<Key, usize> = order.at.iter().map(|(&k, &(index, _))| (k, slots.lines(index))).collect();
    let mut units = Units {
        readers: &readers,
        changing: &changing,
        lines: &lines,
        admitted: BTreeSet::new(),
        budget: sweep_budget(slots),
        spent: 0,
    };
    // A return every caller reads comes before a name only its own body spells.
    let share = units.budget / 4;
    units.admit(changing.iter().map(|&k| (k, true)), share);
    // Then the rest, and the functions that only convert a changed result, which
    // read fine as they are and better redone.
    for late in [false, true] {
        let moved = |units: &Units, c: &Key| changing.contains(c) && units.admitted.contains(c);
        let mut queue: BTreeMap<Key, bool> = BTreeMap::new();
        for (&k, u) in &prog.arch().kuna_structflow.uses {
            for (_, &on) in u.converts.iter().filter(|(c, _)| moved(&units, c)) {
                *queue.entry(k).or_default() |= on;
            }
        }
        if late {
            // A function that cannot take the record it returns may still take
            // those of its parameters.
            let refused: Vec<Key> = changing.difference(&units.admitted).copied().collect();
            for k in refused {
                prog.arch_mut().kuna_structflow.withdraw_return(k);
                if !renaming.contains(&k) && naming.contains(&k) {
                    queue.entry(k).or_default();
                }
            }
        } else {
            queue.extend(others.iter().map(|&k| (k, changing.contains(&k))));
            queue.extend(changing.iter().map(|&k| (k, true)));
        }
        let queue: Vec<(Key, bool)> =
            queue.into_iter().filter(|(k, _)| order.at.contains_key(k) && !units.admitted.contains(k)).collect();
        let budget = units.budget;
        units.admit(queue.into_iter(), budget);
    }
    let Units { admitted, budget, spent, .. } = units;
    let first_output = order.keys.iter().map(|&k| (k, prog.arch().kuna_structflow.output(k).cloned())).collect();
    let mut sweep =
        Sweep { order: &order, targets, base, first_output, first: BTreeMap::new(), kept: BTreeMap::new() };
    for &k in &admitted {
        sweep.keep_first(prog, slots, k);
    }
    // A function the sweep does not redo keeps its first body, so what it stated
    // about its parameters and its return still holds for a caller redone
    // against it: only a redone function's statement is forgotten.
    let arch = prog.arch();
    let unredone = |k: &Key| !admitted.contains(k);
    let protos: Vec<_> =
        arch.kuna_protoorder_types.iter().filter(|(k, _)| unredone(k)).map(|(k, v)| (*k, v.clone())).collect();
    let variadic: Vec<_> =
        arch.kuna_protoorder_variadic.iter().filter(|(k, _)| unredone(k)).map(|(k, v)| (*k, v.clone())).collect();
    let rets: Vec<_> =
        arch.kuna_callret_types.iter().filter(|(k, _)| unredone(k)).map(|(k, v)| (*k, v.clone())).collect();
    forget_statements_naming(prog, &stale);
    prog.arch_mut().kuna_protoorder_types.extend(protos);
    prog.arch_mut().kuna_protoorder_variadic.extend(variadic);
    prog.arch_mut().kuna_callret_types.extend(rets);
    sweep.redo(prog, slots, &admitted);
    let (late, undone) = sweep.settle(prog, slots, &lines, budget);
    // A later round that decompiles one of these again must not lose its union.
    let kept = &sweep.kept;
    prog.arch_mut().kuna_structflow.decided.retain(|k, _| kept.contains_key(k));
    if kuna_decomp::kuna_calleevote::trace() {
        eprintln!(
            "[structsweep] {} superseded, {} functions name one, {} returns change, {} redone, {spent} lines, {late} late, {undone} taken back",
            stale.len(),
            naming.len(),
            changing.len(),
            admitted.len()
        );
    }
}

/// What every function returns, as its latest decompile prints it.
pub(super) fn outputs(prog: &ConsoleProgram) -> BTreeMap<Key, Output> {
    prog.arch().kuna_structflow.uses.iter().map(|(&k, u)| (k, u.output.clone())).collect()
}

/// Decompile again the functions whose C rests on a return type a round after
/// the sweep changed from `before`; a redo that changes its own return in turn
/// is dropped.
pub(super) fn follow(
    prog: &mut ConsoleProgram,
    targets: &[FunctionEntry],
    plan: &[(usize, bool)],
    base: &kuna_console::project::DecompileOptions,
    slots: &mut ResultStore,
    before: &BTreeMap<Key, Output>,
) {
    let flow = &prog.arch().kuna_structflow;
    let moved: BTreeSet<Key> = before
        .iter()
        .filter(|(k, was)| !same_output(was.as_ref(), flow.output(**k)))
        .map(|(&k, _)| k)
        .collect();
    if moved.is_empty() {
        return;
    }
    let mut dropped = 0;
    for &(index, park) in plan {
        let Some(k) = vote_key(&targets[index]) else { continue };
        let uses = prog.arch().kuna_structflow.uses.get(&k);
        if moved.contains(&k) || !uses.is_some_and(|u| u.reads.keys().any(|c| moved.contains(c))) {
            continue;
        }
        let was = prog.arch().kuna_structflow.output(k).cloned();
        let redo = Redo::of(prog, &targets[index], park, base);
        if same_output(was.as_ref(), prog.arch().kuna_structflow.output(k))
            && !narrow_changed(prog, k, redo.before.narrow())
            && slots.get(index).is_none_or(|first| kuna_console::project::redo_replaces(&first, &redo.again))
        {
            slots.put(index, redo.again);
        } else {
            redo.discard(prog);
            dropped += 1;
        }
    }
    if kuna_decomp::kuna_calleevote::trace() {
        eprintln!("[structsweep] {} returns changed later, {dropped} readers kept their C", moved.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: u64) -> Key {
        (1, k)
    }

    /// Callee -> (caller, hands the result on), and each function's lines.
    fn admitted(
        readers: &[(u64, &[(u64, bool)])],
        changing: &[u64],
        lines: &[(u64, usize)],
        budget: usize,
        roots: &[(u64, bool)],
    ) -> Vec<u64> {
        let readers: Readers =
            readers.iter().map(|(c, r)| (key(*c), r.iter().map(|&(k, on)| (key(k), on)).collect())).collect();
        let changing = changing.iter().map(|&k| key(k)).collect();
        let lines = lines.iter().map(|&(k, l)| (key(k), l)).collect();
        let mut units =
            Units { readers: &readers, changing: &changing, lines: &lines, admitted: BTreeSet::new(), budget, spent: 0 };
        units.admit(roots.iter().map(|&(k, moves)| (key(k), moves)), budget);
        units.admitted.iter().map(|k| k.1).collect()
    }

    /// A function whose return changes is admitted with every caller or not at
    /// all, however many of them the budget would cover.
    #[test]
    fn a_changed_return_takes_all_its_readers_or_none() {
        let readers: &[(u64, &[(u64, bool)])] = &[(1, &[(2, false), (3, false)])];
        let lines = &[(1, 10), (2, 100), (3, 100)];
        assert_eq!(admitted(readers, &[1], lines, 200, &[(1, true)]), [1, 2, 3]);
        assert_eq!(admitted(readers, &[1], lines, 199, &[(1, true)]), [0; 0]);
        // A redo that leaves the return alone needs none of them.
        assert_eq!(admitted(readers, &[], lines, 199, &[(1, false)]), [1]);
    }

    /// A caller that hands the result on returns another type in turn, and so
    /// does one that takes a union of its own.
    #[test]
    fn the_readers_of_a_reader_whose_return_follows_come_too() {
        let readers: &[(u64, &[(u64, bool)])] = &[(1, &[(2, true)]), (2, &[(3, false)]), (3, &[(4, false)])];
        let lines = &[(1, 9), (2, 9), (3, 9), (4, 9)];
        assert_eq!(admitted(readers, &[1], lines, 100, &[(1, true)]), [1, 2, 3]);
        assert_eq!(admitted(readers, &[1, 3], lines, 100, &[(1, true)]), [1, 2, 3, 4]);
        let cycle: &[(u64, &[(u64, bool)])] = &[(1, &[(2, true), (1, true)]), (2, &[(1, true)])];
        assert_eq!(admitted(cycle, &[1], lines, 100, &[(1, true)]), [1, 2]);
    }

    /// The cheapest unit goes first, and what two units share is charged once.
    #[test]
    fn units_are_admitted_cheapest_first() {
        let readers: &[(u64, &[(u64, bool)])] = &[(1, &[(3, false), (4, false)]), (2, &[(3, false)])];
        let lines = &[(1, 40), (2, 50), (3, 100), (4, 100)];
        assert_eq!(admitted(readers, &[1, 2], lines, 290, &[(1, true), (2, true)]), [1, 2, 3, 4]);
        assert_eq!(admitted(readers, &[1, 2], lines, 289, &[(1, true), (2, true)]), [2, 3]);
    }
}
