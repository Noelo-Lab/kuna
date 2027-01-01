//! (kuna `calleereginputs custom`) The whole-image caller side of the custom
//! register-argument rule, and the decision that joins it with the callee side.
//!
//! A callee-saved register (EBX, ESI, EDI) is a custom argument of a direct call
//! only when BOTH halves hold: the callee's own body genuinely reads the
//! register's entry value (the post-heritage entry reads, filed per function in
//! the first callee-first pass as [`Architecture::kuna_custom_reg_reads`]), AND
//! at every direct call site in the whole image, every path from the caller's
//! entry writes the register before the call, and no call between that write and
//! this one may change it under its model (so a value the caller's own entry, or
//! a helper that restores saved registers, left in the register does not count).
//!
//! Before the pass, while the call graph is alive, [`analyze`] lists each
//! eligible callee's direct call sites and the functions they sit in. A callee
//! whose complete caller set the graph cannot list is not eligible: its address
//! is taken in code or stored as a pointer word in the image, it is exported or
//! the entry point, a call to it comes from no known function, a branch reaches
//! it, or it is an interior chunk inside another function's extent. After the
//! pass [`decide`] takes only the callees that read a custom register, drops a
//! stack-moving CRT helper (`_chkstk`/`__SEH_prolog`) and a callee that also
//! reads ECX or EDX, and decodes just those callees' callers to see whether
//! every site sets every register the callee reads. [`install`] primes
//! the per-callee models the engine applies
//! ([`Architecture::kuna_custom_reg_callers`]).

use std::collections::{BTreeMap, BTreeSet};

use kuna_analysis::loader::macho_fat::SlicePref;
use kuna_base::address::Address;
use kuna_console::engine::{ConsoleProgram, EntrySelector};
use kuna_decomp::kuna_calleereginputs::{PrintedCall, CUSTOM, USERCALL};
use kuna_decomp::kuna_mayread::may_read;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::kuna_mappedimage::MappedBytes;
use kuna_sleigh::translate::PcodeEmit;
use object::{Object, ObjectSection};

use kuna_console::engine::FunctionEntry;

use crate::callgraph::CallGraph;
use crate::image::image_bytes;

/// (a selection) The call sites of a few callees, without a call graph.
#[path = "custom_reg_selection.rs"]
mod selection;
pub(crate) use selection::plan_selection;

/// Instructions decoded per caller body before the scan gives up on it.
const BUDGET: usize = 1 << 16;

/// Each eligible callee's direct call sites, taken off the call graph before the
/// first pass.
pub(crate) struct CustomRegPlan {
    /// Per eligible callee entry: `(call instruction, owning function entry)`.
    sites: BTreeMap<u64, Vec<(u64, u64)>>,
    /// Every inventory function as `(entry, extent)`, ascending by entry.
    entries: std::rc::Rc<Vec<(u64, u64)>>,
    /// (a selection) The functions the inventory does not have, or has shorter.
    added: BTreeMap<u64, u64>,
    /// (`usercall`) EAX, ECX and EDX are decided too: the value is `usercall`
    /// and the image is not a Delphi or C++Builder one.
    usercall: bool,
    /// The run decompiles a selection, so what other functions read is asked of
    /// their code; a whole-binary run has decompiled them all.
    selection: bool,
    /// ([`Verdicts`]) The calls its run printed were checked against the sites.
    checked: bool,
    /// (a selection) The registers each callee's code may read on entry; a whole
    /// run asks the code when it decides.
    may: BTreeMap<u64, u8>,
    /// (a selection) What is left to spend on the decision.
    work: Work,
}

/// (a selection) The work the decision of one selected function may spend,
/// counted in instructions of the functions it decompiles besides the run's own
/// first pass: never in time, so the output does not depend on the machine, and
/// whether or not another function's decision had one decompiled already, so it
/// does not depend on what else is selected.
#[derive(Default)]
pub(crate) struct Work {
    left: usize,
    /// The instructions of each function the decision may decompile.
    costs: BTreeMap<u64, usize>,
}

impl Work {
    /// The work of a decision that has spent nothing.
    fn full() -> Self {
        Work { left: SELECTION_WORK, costs: BTreeMap::new() }
    }

    /// The instructions of a callee small enough to be decompiled for its
    /// reads.
    fn cost(arch: &kuna_decomp::architecture::Architecture, callee: &Address) -> Option<usize> {
        let size = kuna_decomp::kuna_mayread::code_size(arch, callee, SELECTION_WORK)?;
        size.whole.then_some(size.instructions)
    }

    /// Pay for decompiling `entry` once more, if it can be paid for.
    fn spend(&mut self, entry: u64) -> bool {
        let Some(left) = self.costs.get(&entry).and_then(|&cost| self.left.checked_sub(cost)) else { return false };
        self.left = left;
        true
    }
}

impl CustomRegPlan {
    pub(crate) fn empty() -> Self {
        CustomRegPlan {
            sites: BTreeMap::new(),
            entries: Default::default(),
            added: BTreeMap::new(),
            usercall: false,
            selection: false,
            checked: false,
            may: BTreeMap::new(),
            work: Work::default(),
        }
    }

    /// (a selection) Take the function at `entry`, found in the bytes, for
    /// `extent` of them.
    fn add_entry(&mut self, entry: u64, extent: u64) {
        let extent = extent.max(self.extent(entry));
        self.added.insert(entry, extent);
    }

    /// (a selection) Decide only among `known`, the functions the run
    /// decompiles.
    pub(crate) fn limit_to(&mut self, known: BTreeSet<u64>) {
        self.sites.retain(|callee, _| known.contains(callee));
        self.selection = true;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    pub(crate) fn usercall(&self) -> bool {
        self.usercall
    }

    /// The function whose extent holds `vma`, the nearest entry below it.
    fn owner_of(&self, vma: u64) -> Option<u64> {
        let at = self.entries.partition_point(|(entry, _)| *entry <= vma);
        let listed = at.checked_sub(1).map(|i| self.entries[i]);
        let added = self.added.range(..=vma).next_back().map(|(&entry, &extent)| (entry, extent));
        let (entry, extent) = match (listed, added) {
            (Some(listed), Some(added)) if listed.0 > added.0 => listed,
            (listed, added) => added.or(listed)?,
        };
        (vma == entry || vma - entry < extent).then_some(entry)
    }

    /// The extent of the function at `entry`.
    fn extent(&self, entry: u64) -> u64 {
        let listed = || self.entries.binary_search_by_key(&entry, |(e, _)| *e).map_or(0, |i| self.entries[i].1);
        self.added.get(&entry).copied().unwrap_or_else(listed)
    }
}

/// The decided callees with their input-register keys, and the functions that
/// call each.
pub(crate) struct Decision {
    keys: BTreeMap<u64, u16>,
    callers: BTreeMap<u64, BTreeSet<u64>>,
    /// The callees every one of whose sites writes the registers in the call's
    /// own block, the nearest evidence there is: their groups are admitted to
    /// the redo budget first.
    near: BTreeSet<u64>,
    /// (`usercall`) The callees `custom` alone would decide, whatever key
    /// `usercall` gives them: admitted ahead of the rest, in `custom`'s order,
    /// so `usercall` never spends the budget `custom`'s decisions need. Their
    /// `near` is the one `custom` computes.
    first: BTreeSet<u64>,
    /// (`usercall`) The callees whose key has a register only their pushes state
    /// (`kuna_pushedentry`).
    pushed: BTreeSet<u64>,
}

impl Decision {
    /// Each decided callee with the functions whose output the decision changes
    /// (itself and every function that calls it), and whether every site writes
    /// its registers in the call's own block.
    pub(crate) fn groups(&self) -> impl Iterator<Item = (u64, BTreeSet<u64>, bool, bool)> + '_ {
        self.keys.keys().map(|&callee| {
            let mut members = self.callers.get(&callee).cloned().unwrap_or_default();
            members.insert(callee);
            (callee, members, self.near.contains(&callee), self.first.contains(&callee))
        })
    }

    /// (`usercall`) Does a register only `callee`'s pushes state widen its key?
    pub(crate) fn pushed(&self, callee: u64) -> bool {
        self.pushed.contains(&callee)
    }

    /// The input-register key the decision gives `callee`.
    pub(crate) fn key(&self, callee: u64) -> Option<u16> {
        self.keys.get(&callee).copied()
    }
}

/// Build the synthesized model of each key the decided callees take and prime
/// both maps on the architecture; a callee left out states nothing, on either
/// side.
pub(crate) fn install(prog: &mut ConsoleProgram, keys: &BTreeMap<u64, u16>) {
    let models = models(prog, keys.values());
    let map = keys.iter().filter(|(_, key)| models.contains_key(key)).map(|(&c, &k)| (c, k)).collect();
    prog.arch_mut().kuna_custom_reg_callers = std::rc::Rc::new(map);
    prog.arch_mut().kuna_custom_reg_models = std::rc::Rc::new(models.into_iter().collect());
}

/// (a selection) [`install`] for each function of `decided` its own keys, which
/// are in place while it is decompiled. Where it is the only one they are in
/// place at once, for a console that decompiles it by itself.
pub(crate) fn install_each<'a>(
    prog: &mut ConsoleProgram,
    decided: impl Iterator<Item = (u64, &'a BTreeMap<u64, u16>)> + Clone,
) {
    let models = models(prog, decided.clone().flat_map(|(_, keys)| keys.values()));
    let each: BTreeMap<u64, _> = decided
        .map(|(f, keys)| {
            let map = keys.iter().filter(|(_, key)| models.contains_key(key)).map(|(&c, &k)| (c, k)).collect();
            (f, std::rc::Rc::new(map))
        })
        .collect();
    let arch = prog.arch_mut();
    arch.kuna_custom_reg_callers = each.values().next().filter(|_| each.len() == 1).cloned().unwrap_or_default();
    arch.kuna_custom_reg_each = each.into_iter().collect();
    arch.kuna_custom_reg_models = std::rc::Rc::new(models.into_iter().collect());
}

/// The synthesized model of each of `keys` that has one.
fn models<'a>(
    prog: &ConsoleProgram,
    keys: impl Iterator<Item = &'a u16>,
) -> BTreeMap<u16, std::rc::Rc<kuna_decomp::fspec::ProtoModel>> {
    let keys: BTreeSet<u16> = keys.copied().collect();
    let model = |key: u16| {
        let (regs, thisptr) = kuna_decomp::kuna_calleereginputs::key_registers(key);
        prog.arch().kuna_build_reginput_model(&format!("__kuna_reg_{key:x}"), &regs, thisptr)
    };
    keys.into_iter().filter_map(|key| Some((key, std::rc::Rc::new(model(key)?)))).collect()
}

/// The calls `callers` print now, by `(caller, call instruction)`.
pub(crate) fn printed_calls(prog: &ConsoleProgram, callers: &BTreeSet<u64>) -> BTreeMap<(u64, u64), PrintedCall> {
    let printed = &prog.arch().kuna_custom_reg_args;
    callers.iter().flat_map(|&c| printed.of(c).map(move |(site, call)| ((c, site), call))).collect()
}

/// The functions of `callers` a decision (`installed`, with `held` the keys
/// already in place when the calls were taken `before`) cost an argument: a call
/// prints fewer than it did and the registers its callee was given, leaving out the junk
/// of a slot the caller reserved, and fewer than its callee takes. That is the
/// parameters the callee recovered, or the stack slots its returns or the caller
/// take off after the call where it pops more than it reads or has no body (an
/// import, a pointer), or `params` does not know it; where neither shows, every argument counts. Where the
/// stack solver guessed a callee's pop, a register reloaded from the frame can
/// come from a slot another call's argument was pushed to, and reading it there
/// takes that argument from its call.
pub(crate) fn lost_arguments(
    prog: &ConsoleProgram,
    callers: &BTreeSet<u64>,
    before: &BTreeMap<(u64, u64), PrintedCall>,
    held: &BTreeMap<u64, u16>,
    installed: &BTreeMap<u64, u16>,
    params: &dyn Fn(u64) -> Option<usize>,
) -> BTreeSet<u64> {
    use kuna_decomp::kuna_calleereginputs::{key_registers, pushed_slots};
    let printed = &prog.arch().kuna_custom_reg_args;
    let registers = |keys: &BTreeMap<u64, u16>, callee: Option<u64>| {
        callee.and_then(|c| keys.get(&c)).map_or(0, |&k| key_registers(k).0.len())
    };
    let lost = |(caller, site): (u64, u64), now: PrintedCall| {
        let Some(was) = before.get(&(caller, site)) else { return false };
        let given = registers(installed, now.callee).saturating_sub(registers(held, now.callee));
        let real = |call: PrintedCall| call.arguments - call.junk;
        if now.arguments >= was.arguments + given || real(now) >= real(*was) + given {
            return false;
        }
        let params = now.callee.and_then(params);
        params.is_some_and(|p| now.arguments < p)
            || match pushed_slots(prog.arch(), now.callee.filter(|_| params.is_some()), site) {
                None => params.is_none(),
                Some(slots) => now.arguments < slots + registers(installed, now.callee),
            }
    };
    callers.iter().copied().filter(|&c| printed.of(c).any(|(site, now)| lost((c, site), now))).collect()
}

#[derive(Default)]
struct Collect(Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>);

impl PcodeEmit for Collect {
    fn dump(&mut self, _at: &Address, opcode: OpCode, out: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        self.0.push((opcode, out.cloned(), inputs.to_vec()));
    }
}

/// The custom registers as `(register-space offset, size, mask-bit)`, with
/// EAX, ECX and EDX under `usercall`.
fn custom_regs(prog: &ConsoleProgram, usercall: bool) -> Vec<(u64, u32, u8)> {
    let t = prog.arch().translate();
    CUSTOM
        .iter()
        .chain(USERCALL.iter().filter(|_| usercall))
        .filter_map(|&(name, bit)| t.get_register_data(name).ok().map(|v| (v.offset, v.size, bit)))
        .collect()
}

/// (`usercall`) The bits of [`USERCALL`].
const USERCALL_MASK: u8 = (1 << 4) | (1 << 5) | (1 << 6);
/// (`usercall`) EAX's bit: a call's result writes it.
const EAX_BIT: u8 = 1 << 4;

/// List every eligible callee's direct call sites off the call graph. Decodes
/// nothing; empty unless the `custom` extension is on for a 32-bit Windows image.
pub(crate) fn analyze(
    prog: &ConsoleProgram,
    graph: &CallGraph,
    binary: &str,
    pref: SlicePref,
    seeds: &[EntrySelector],
) -> CustomRegPlan {
    if !kuna_decomp::kuna_calleereginputs::custom_applies(prog.arch()) {
        return CustomRegPlan::empty();
    }
    let entries = std::rc::Rc::new(graph.entry_extents().to_vec());
    let entry_set: BTreeSet<u64> = entries.iter().map(|(e, _)| *e).collect();
    let (taken, borland) = match prog.headerless_image() {
        Some(image) => {
            let seeds = seeds.iter().filter_map(|s| match s {
                EntrySelector::Numeric(vma) => prog.input_code_offset(*vma).ok(),
                _ => None,
            });
            headerless_address_taken(&image, seeds, &entry_set)
        }
        None => address_taken(binary, pref, &entry_set),
    };
    let usercall = kuna_decomp::kuna_calleereginputs::usercall_applies(prog.arch()) && !borland;
    let mut reach = 0u64;
    let mut sites = BTreeMap::new();
    for &(entry, extent) in entries.iter() {
        let interior = entry < reach;
        reach = reach.max(entry.saturating_add(extent));
        if interior || taken.contains(&entry) {
            continue;
        }
        match graph.reg_call_sites(entry) {
            Some(s) if !s.is_empty() => {
                sites.insert(entry, s);
            }
            _ => {}
        }
    }
    CustomRegPlan { sites, entries, usercall, ..CustomRegPlan::empty() }
}

/// (a selection) The instructions the decision of a selected function may
/// decompile, its callees and its own redo counted each time.
const SELECTION_WORK: usize = 1000;

/// (a selection) What was decided for one selected function.
pub(crate) struct Decided {
    /// The key of each callee that takes registers, the function itself
    /// included; never empty.
    pub(crate) keys: BTreeMap<u64, u16>,
    /// The parameters each function decompiled for the decision recovered.
    pub(crate) params: BTreeMap<u64, usize>,
}

/// (a selection) What the last decompile of a function recorded for a decision:
/// the registers it reads on entry, and its parameter count.
type Record = (Option<u16>, Option<usize>);

fn record_of(prog: &ConsoleProgram, entry: u64) -> Record {
    let arch = prog.arch();
    (arch.kuna_custom_reg_reads.get(&entry).copied(), arch.kuna_custom_reg_args.params(entry))
}

/// (kuna `calleereginputs custom`, `usercall`) Decide, on a run that decompiles
/// only `targets` and has already decompiled them once, the custom registers
/// each of them and its direct callees take; returns what was decided for each
/// that has any. Each direct callee `plans` lists for it is decompiled first,
/// the smallest ones while the function's [`Work`] lasts, so its own reads are
/// known; the caller half is the whole-binary one over every call site the plan
/// lists, except that a call may change every register the code of the function
/// it reaches may read ([`may_read`]). Under `usercall` each function that calls
/// one the first decision named is decompiled again under it, where the work
/// lasts, and decided once more ([`SELECTION_ROUNDS`]).
///
/// What is decided for a function is what is decided when it is selected alone.
/// A callee several of them call is decompiled once, and decided once where the
/// evidence is the same ([`Verdicts`]).
pub(crate) fn decide_selection(
    prog: &mut ConsoleProgram,
    mut plans: BTreeMap<u64, CustomRegPlan>,
    targets: &[FunctionEntry],
) -> BTreeMap<u64, Decided> {
    let mut entries: BTreeMap<u64, FunctionEntry> = targets.iter().map(|t| (t.addr.get_offset(), t.clone())).collect();
    let decompile = |prog: &mut ConsoleProgram, entries: Vec<FunctionEntry>| {
        if !entries.is_empty() {
            #[cfg(test)]
            super::selection_cost_tests::decompiled(&entries);
            // These are no part of the run's batch: what they say of a global does not
            // count in it, and their own tail callees are not decompiled.
            let arch = prog.arch_mut();
            let batch = (std::mem::take(&mut arch.kuna_elemptr), std::mem::take(&mut arch.kuna_tail_callee_batch));
            let _ = kuna_console::project::decompile_targets_with(prog, entries, &Default::default());
            let arch = prog.arch_mut();
            (arch.kuna_elemptr, arch.kuna_tail_callee_batch) = batch;
        }
    };
    // The callees each function's work pays for.
    let mut fresh: BTreeMap<u64, FunctionEntry> = BTreeMap::new();
    for (&own, plan) in &mut plans {
        let mut callees: Vec<(usize, u64)> = plan
            .sites
            .keys()
            .filter(|callee| **callee != own)
            .map(|callee| (plan.work.costs.get(callee).copied().unwrap_or(usize::MAX), *callee))
            .collect();
        callees.sort_unstable();
        let mut known = BTreeSet::from([own]);
        for (_, callee) in callees {
            if !plan.work.spend(callee) {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(slot) = entries.entry(callee) {
                let Ok(entry) = prog.resolve_entry(&EntrySelector::Numeric(callee)) else { continue };
                fresh.insert(callee, entry.clone());
                slot.insert(entry);
            }
            known.insert(callee);
        }
        plan.limit_to(known);
    }
    decompile(prog, fresh.into_values().collect());
    let first: BTreeMap<u64, Record> =
        plans.iter().flat_map(|(own, plan)| plan.sites.keys().chain([own])).map(|&e| (e, record_of(prog, e))).collect();
    // What a function records once it is decompiled under the keys of the
    // callees it calls.
    let mut under: BTreeMap<(u64, Vec<(u64, u16)>), Record> = BTreeMap::new();
    let mut verdicts = Verdicts::default();
    let mut out = BTreeMap::new();
    for (own, mut plan) in plans {
        let mut records: BTreeMap<u64, Record> =
            plan.sites.keys().chain([&own]).map(|e| (*e, first[e])).collect();
        let mut keys: BTreeMap<u64, u16> = BTreeMap::new();
        for round in 0..if plan.usercall { SELECTION_ROUNDS } else { 1 } {
            if round > 0 {
                // (`usercall`) A function that hands its EAX, ECX or EDX on to one the
                // last round decided reads it once decompiled under that decision.
                let calls = &prog.arch().kuna_custom_reg_calls;
                let mut hands: BTreeMap<u64, Vec<(u64, u16)>> = BTreeMap::new();
                for (&callee, &key) in &keys {
                    let callers: BTreeSet<u64> = calls.get(&callee).into_iter().flatten().map(|&(caller, _)| caller).collect();
                    for caller in callers {
                        if plan.sites.contains_key(&caller) && !keys.contains_key(&caller) {
                            hands.entry(caller).or_default().push((callee, key));
                        }
                    }
                }
                hands.retain(|&caller, _| plan.work.spend(caller));
                if hands.is_empty() {
                    break;
                }
                for (caller, given) in hands {
                    let record = *under.entry((caller, given)).or_insert_with_key(|(caller, given)| {
                        install(prog, &given.iter().copied().collect());
                        decompile(prog, entries.get(caller).cloned().into_iter().collect());
                        install(prog, &BTreeMap::new());
                        record_of(prog, *caller)
                    });
                    records.insert(caller, record);
                }
            }
            // A later round only adds callees, as the whole-binary run's does.
            let before = keys.len();
            for &callee in plan.sites.keys() {
                if let std::collections::btree_map::Entry::Vacant(slot) = keys.entry(callee) {
                    if let Some(key) = verdicts.of(prog, &plan, own, callee, records[&callee].0) {
                        slot.insert(key);
                    }
                }
            }
            if keys.len() == before {
                break;
            }
        }
        if !keys.is_empty() {
            let params = records.into_iter().filter_map(|(e, (_, params))| Some((e, params?))).collect();
            out.insert(own, Decided { keys, params });
        }
    }
    out
}

/// (a selection) The callees decided so far, each with the evidence it was
/// decided on: two functions that call one can see its call sites differently,
/// as where one of them is no function the inventory has.
#[derive(Default)]
struct Verdicts {
    scanned: Scanned,
    of: BTreeMap<u64, Vec<(Evidence, Option<u16>)>>,
}

#[derive(PartialEq, Eq)]
struct Evidence {
    /// `(call instruction, owning function entry, its extent)`.
    sites: Vec<(u64, u64, u64)>,
    extent: u64,
    may: Option<u8>,
    reads: Option<u16>,
}

impl Verdicts {
    /// The key `callee` takes by what `plan`, the one of the function at `own`,
    /// lists for it, when its body recorded `reads`.
    fn of(
        &mut self,
        prog: &mut ConsoleProgram,
        plan: &CustomRegPlan,
        own: u64,
        callee: u64,
        reads: Option<u16>,
    ) -> Option<u16> {
        let sites = &plan.sites[&callee];
        // A call one of this function's decompiles printed from elsewhere.
        let printed = prog.arch().kuna_custom_reg_calls.get(&callee);
        if printed.into_iter().flatten().any(|&(caller, site)| {
            caller != callee && (caller == own || plan.sites.contains_key(&caller)) && !sites.contains(&(site, caller))
        }) {
            return None;
        }
        let evidence = Evidence {
            sites: sites.iter().map(|&(site, owner)| (site, owner, plan.extent(owner))).collect(),
            extent: plan.extent(callee),
            may: plan.may.get(&callee).copied(),
            reads,
        };
        let held = self.of.entry(callee).or_default();
        if let Some((_, key)) = held.iter().find(|(seen, _)| *seen == evidence) {
            return *key;
        }
        let reads = &mut prog.arch_mut().kuna_custom_reg_reads;
        match evidence.reads {
            Some(mask) => reads.insert(callee, mask),
            None => reads.remove(&callee),
        };
        let one = CustomRegPlan {
            sites: BTreeMap::from([(callee, sites.clone())]),
            entries: plan.entries.clone(),
            added: plan.added.clone(),
            usercall: plan.usercall,
            selection: true,
            checked: true,
            may: evidence.may.map(|may| (callee, may)).into_iter().collect(),
            work: Work::default(),
        };
        let key = decide(prog, &one, true, &mut self.scanned).key(callee);
        held.push((evidence, key));
        key
    }
}

/// (a selection, `usercall`) The decisions made for a function: the second
/// decides a callee that only hands a scratch register on to a decided one, as
/// the whole-binary run's second round does.
const SELECTION_ROUNDS: usize = 2;

/// The calls a whole run follows a register through to see whether a function
/// whose body shows a read of it may make one ([`may_read`]).
const HANDED_ON: u8 = 2;

/// (`usercall`) Does a function push a scratch register its caller set as an
/// argument a call takes, where its body shows it only as one?
pub(crate) fn any_pushed(prog: &ConsoleProgram) -> bool {
    use kuna_decomp::kuna_calleereginputs::PUSHED_SHIFT;
    prog.arch().kuna_custom_reg_reads.values().any(|&m| (m >> PUSHED_SHIFT) as u8 & USERCALL_MASK != 0)
}

/// What each caller's code writes before its calls, by entry, extent and
/// [`Kills::lenient`].
pub(crate) type Scanned = BTreeMap<(u64, u64, bool), BTreeMap<u64, Written>>;

/// Join the callee half the first pass recorded with the caller half, decoding
/// only the callers of callees that read a custom register. With `pushes`
/// (`usercall`), a scratch register the callee's code pushes as an argument a
/// call takes widens its key where every site sets it too; without, such a
/// register counts for nothing. `scanned` keeps what the callers' code was seen
/// to write, for another call under the same installed keys.
pub(crate) fn decide(
    prog: &ConsoleProgram,
    plan: &CustomRegPlan,
    pushes: bool,
    scanned: &mut Scanned,
) -> Decision {
    use kuna_decomp::kuna_calleereginputs::{
        ecx_edx_key, ecx_edx_key_past_helper, mask_key, KEY_ECX, KEY_EDX, PUSHED_SHIFT, READS_ECX_EDX,
        SCRATCH_STACK_ARGUMENT,
    };
    let mut decision = Decision {
        keys: BTreeMap::new(),
        callers: BTreeMap::new(),
        near: BTreeSet::new(),
        first: BTreeSet::new(),
        pushed: BTreeSet::new(),
    };
    let (Some(code), Some(space)) = (
        prog.arch().manage().get_default_code_space().cloned(),
        prog.arch().manage().get_space_by_name("register").cloned(),
    ) else {
        return decision;
    };
    let usercall = plan.usercall;
    let tracked = if usercall { CUSTOM_MASK | USERCALL_MASK } else { CUSTOM_MASK };
    let regs = custom_regs(prog, usercall);
    let kills = |lenient: bool| Kills {
        prog,
        code: code.clone(),
        regs: &regs,
        reads: prog.arch().kuna_custom_reg_reads.iter().filter(|_| !plan.selection).map(|(&e, &m)| (e, m as u8 & tracked)).filter(|&(_, m)| m != 0).collect(),
        seen: Default::default(),
        result: if usercall { EAX_BIT } else { 0 },
        selection: plan.selection,
        lenient,
    };
    let (kills, lenient) = (kills(false), plan.selection.then(|| kills(true)));
    // `custom` leaves a callee that reads ECX or EDX alone; `usercall` decides
    // those registers too.
    let recorded = &prog.arch().kuna_custom_reg_reads;
    let reads: Vec<(u64, u8, u8)> = plan
        .sites
        .keys()
        .filter_map(|&e| Some((e, *recorded.get(&e)?)))
        .map(|(e, m)| (e, m as u8, if pushes && usercall { (m >> PUSHED_SHIFT) as u8 } else { 0 }))
        .filter(|&(_, m, handed)| (usercall || m & READS_ECX_EDX == 0) && (m | handed) & tracked != 0)
        .collect();
    for (entry, m, handed) in reads {
        // A body can show the entry value of a register the code only saves: a
        // guessed pop puts a local in the slot it was pushed to, and a path
        // past a call that does not return reads what nothing set.
        let addr = Address::new(code.clone(), entry);
        let may = plan.may.get(&entry).copied().unwrap_or_else(|| may_read(prog.arch(), &addr, HANDED_ON));
        let callee_mask = m & tracked & may;
        let sites = &plan.sites[&entry];
        let printed = prog.arch().kuna_custom_reg_calls.get(&entry).filter(|_| !plan.checked);
        if printed.is_some_and(|calls| {
            calls.iter().any(|&(caller, site)| caller != entry && !sites.contains(&(site, caller)))
        }) {
            continue;
        }
        if kuna_decomp::kuna_calleepurge::moves_stack(prog.arch(), &addr) {
            continue;
        }
        let walk = ecx_edx_key(prog.arch(), &addr);
        // What `custom` alone decides for this callee.
        let custom_mask = if m & READS_ECX_EDX == 0 && walk == 0 { callee_mask & CUSTOM_MASK } else { 0 };
        let (mut user_mask, mut wide_mask) = (0, 0);
        if usercall {
            // A callee `on` already gives `__thiscall` or `__fastcall` keeps that
            // model; one whose opening line also reads ECX or EDX, past a stack
            // probe or frame prologue too, carries them;
            // an SEH helper (it reads or writes `fs:[0]`), and a callee that
            // hands a scratch register's entry value to a call only as a stack
            // argument, take nothing beyond what `custom` gives them.
            let extent = plan.extent(entry);
            if kuna_decomp::kuna_calleereginputs::callee_register_model(prog.arch(), &addr).is_none()
                && (m & SCRATCH_STACK_ARGUMENT == 0
                    || handed & USERCALL_MASK != 0 && handed & SCRATCH_STACK_ARGUMENT == 0)
                && !frame_helper(prog, &code, entry, extent)
            {
                let mut used = callee_mask;
                let opening = ecx_edx_key_past_helper(prog.arch(), &addr);
                if opening & KEY_ECX != 0 {
                    used |= 1 << 5;
                }
                if opening & KEY_EDX != 0 {
                    used |= 1 << 6;
                }
                if m & SCRATCH_STACK_ARGUMENT == 0 && used & USERCALL_MASK != 0 {
                    user_mask = used;
                }
                if handed & SCRATCH_STACK_ARGUMENT == 0 && handed & USERCALL_MASK & !used != 0 {
                    wide_mask = used | handed & USERCALL_MASK;
                }
            }
        }
        let mut callers = BTreeSet::new();
        // Whether every site sets `mask`, and every site sets it in the call's
        // own block.
        let mut sets = |mask: u8| -> (bool, bool) {
            let mut near = true;
            let all = lenient.iter().chain([&kills]).all(|kills| {
                sites.iter().all(|&(site, owner)| {
                    callers.insert(owner);
                    let extent = plan.extent(owner);
                    let masks = scanned.entry((owner, extent, kills.lenient)).or_insert_with(|| {
                        scan_caller(prog, &code, space.get_index(), &regs, kills, owner, extent).0
                    });
                    let Some(w) = masks.get(&site) else { return false };
                    near &= w.in_block & mask == mask;
                    w.every_path & mask == mask
                })
            });
            (all, near)
        };
        let custom_ok = custom_mask != 0 && sets(custom_mask).0;
        let (user_ok, user_near) = if user_mask != 0 { sets(user_mask) } else { (false, false) };
        let (wide_ok, wide_near) = if wide_mask != 0 { sets(wide_mask) } else { (false, false) };
        // `usercall` takes the wider key where every site sets it, else what
        // `custom` takes: a failed EAX, ECX or EDX never costs a callee-saved one,
        // nor one that is only pushed a used one.
        let callee_mask = match (wide_ok, user_ok) {
            (true, _) => wide_mask,
            (false, true) => user_mask,
            _ => custom_mask,
        };
        if wide_ok || user_ok || custom_ok {
            let near = match (custom_ok, user_ok) {
                (true, _) => sets(custom_mask).1,
                (false, true) => user_near,
                _ => wide_near,
            };
            if wide_ok {
                decision.pushed.insert(entry);
            }
            if custom_ok {
                decision.first.insert(entry);
            }
            if near {
                decision.near.insert(entry);
            }
            decision.keys.insert(entry, mask_key(callee_mask));
            decision.callers.insert(entry, callers);
        }
    }
    decision
}

/// The callee entries whose address is stored as a 4-byte pointer word in the
/// image (any word of a data section, an aligned word of a code section),
/// exported, or the image entry point: callees reachable other than by the
/// direct calls the graph lists, so their convention is fixed. Also whether the
/// image is a Delphi or C++Builder one ([`borland_image`]).
fn address_taken(binary: &str, pref: SlicePref, entries: &BTreeSet<u64>) -> (BTreeSet<u64>, bool) {
    let mut out = BTreeSet::new();
    let Ok(bytes) = image_bytes(binary, pref) else { return (out, false) };
    let Ok(file) = kuna_analysis::loadimage_object::parse_object(&bytes) else { return (out, false) };
    let borland = borland_image(&file, &bytes);
    let (lo, hi) = match (entries.iter().min(), entries.iter().max()) {
        (Some(&lo), Some(&hi)) => (lo, hi),
        _ => return (out, borland),
    };
    for section in file.sections() {
        let step = match section.kind() {
            object::SectionKind::UninitializedData => continue,
            object::SectionKind::Text => 4,
            _ => 1,
        };
        let Ok(data) = section.data() else { continue };
        for w in data.windows(4).step_by(step) {
            let v = u32::from_le_bytes([w[0], w[1], w[2], w[3]]) as u64;
            if (lo..=hi).contains(&v) && entries.contains(&v) {
                out.insert(v);
            }
        }
    }
    for export in file.exports().unwrap_or_default() {
        out.insert(export.address());
    }
    out.insert(file.entry());
    (out, borland)
}

/// (`usercall`) Is this a Delphi or C++Builder image? Their `register`
/// convention passes EAX, EDX and ECX in every unit, method `Self` included,
/// and their RTL helpers take and return values in registers no prototype
/// states, so `usercall` leaves EAX, ECX and EDX alone there. Read off the
/// linker's section names (`CODE`, `.itext`), the `DVCLAL` resource every VCL
/// image carries, and the vendor strings, in an image without the Rich header
/// Microsoft's linker writes (an MSVC tool may name Borland in its strings).
fn borland_image(file: &object::File<'_>, bytes: &[u8]) -> bool {
    let pe = bytes.get(0x3c..0x40).map_or(0, |w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]) as usize);
    if has(&bytes[..pe.min(bytes.len())], b"Rich") {
        return false;
    }
    file.sections().any(|s| matches!(s.name(), Ok("CODE") | Ok(".itext"))) || borland_strings(bytes)
}

fn has(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// The VCL resource and vendor strings [`borland_image`] reads.
fn borland_strings(bytes: &[u8]) -> bool {
    has(bytes, b"D\0V\0C\0L\0A\0L\0") || has(bytes, b"Borland") || has(bytes, b"Embarcadero")
}

/// [`address_taken`] for a headerless image (`--raw-image`), whose code and
/// data share one region: a pointer word at any offset of the loaded bytes,
/// and the `--entry` addresses. A raw dump has no section names or Rich
/// header, so a Delphi or C++Builder one is known by its strings alone.
fn headerless_address_taken(
    image: &MappedBytes,
    seeds: impl Iterator<Item = u64>,
    entries: &BTreeSet<u64>,
) -> (BTreeSet<u64>, bool) {
    let mut out: BTreeSet<u64> = seeds.collect();
    let mut borland = false;
    for bytes in image.regions().iter().filter_map(|r| r.as_bytes()) {
        borland |= borland_strings(bytes);
        for w in bytes.windows(4) {
            let v = u32::from_le_bytes([w[0], w[1], w[2], w[3]]) as u64;
            if entries.contains(&v) {
                out.insert(v);
            }
        }
    }
    (out, borland)
}

/// What a call does to the custom registers, as a mask of the ones it may
/// change: the registers its model does not list as unaffected, every one for a
/// stack-moving CRT helper (`__SEH_epilog4` pops the caller's saved values back),
/// and the ones the callee's own body reads on entry, since a callee the decision
/// gives that register as an input no longer states that it keeps it. Cached per
/// callee; `None` is an indirect call, which takes the default model.
struct Kills<'a> {
    prog: &'a ConsoleProgram,
    code: std::rc::Rc<kuna_base::space::AddrSpace>,
    regs: &'a [(u64, u32, u8)],
    reads: BTreeMap<u64, u8>,
    seen: std::cell::RefCell<BTreeMap<Option<u64>, (u8, u8)>>,
    /// (`usercall`) The registers a call's result writes: EAX.
    result: u8,
    /// (a selection) What a call may change is every register the callee's code
    /// may read on entry: which bodies are at hand depends on what is selected.
    selection: bool,
    /// Take every callee to keep what its model says. Whether one moves the
    /// stack, and what one may read, take a walk through the
    /// callee's own callees, so a selection reads a caller this way first: a
    /// register it leaves unset here it leaves unset.
    lenient: bool,
}

impl Kills<'_> {
    /// The registers a call to `target` may change, and the ones its result
    /// sets (none for a stack-moving helper, which leaves EAX holding whatever
    /// it last loaded).
    fn of(&self, target: Option<u64>) -> (u8, u8) {
        if let Some(&k) = self.seen.borrow().get(&target) {
            return k;
        }
        let arch = self.prog.arch();
        let addr = target.map(|t| Address::new(self.code.clone(), t));
        let kill = match &addr {
            Some(a) if !self.lenient && kuna_decomp::kuna_calleepurge::moves_stack(arch, a) => (ALL, 0),
            _ => {
                let model = addr
                    .as_ref()
                    .and_then(|a| kuna_decomp::kuna_calleereginputs::callee_register_model(arch, a))
                    .or_else(|| arch.default_fp().cloned());
                let changed = model.map_or(ALL, |m| {
                    self.regs
                        .iter()
                        .filter(|&&(off, size, _)| {
                            let space = arch.manage().get_space_by_name("register").cloned();
                            space.is_none_or(|sp| {
                                m.has_effect(&Address::new(sp, off), size as i32)
                                    != kuna_decomp::fspec::effect_type::UNAFFECTED
                            })
                        })
                        .fold(0u8, |acc, &(_, _, bit)| acc | bit)
                });
                let unknown = !self.lenient && self.selection;
                let read = match &addr {
                    Some(a) if unknown => may_read(arch, a, 0),
                    _ => target.and_then(|t| self.reads.get(&t).copied()).unwrap_or(0),
                };
                (changed | read, self.result)
            }
        };
        self.seen.borrow_mut().insert(target, kill);
        kill
    }
}

/// (`usercall`) Is the body at `entry` part of the compiler's frame protocol:
/// does it read or write the SEH frame register (`fs:[0]` is `FS_OFFSET` plus
/// 0), or compare EAX with the page size as a stack probe does? An SEH helper
/// (`__SEH_prolog4`, `__EH_prolog`, `_EH4_LocalUnwind`) takes the frame, the
/// handler or a scope in EAX, ECX or EDX, and a probe (`___chkstk_ms`,
/// `_alloca`) the frame size in EAX, not as an argument of the routine its
/// caller is. Decoded by recursive descent inside the extent, at most
/// [`FS_BUDGET`] instructions; a body the decode cannot finish counts as one.
fn frame_helper(prog: &ConsoleProgram, code: &std::rc::Rc<kuna_base::space::AddrSpace>, entry: u64, extent: u64) -> bool {
    let translate = prog.arch().translate();
    let Ok(fs) = translate.get_register_data("FS_OFFSET") else { return false };
    let Ok(eax) = translate.get_register_data("EAX") else { return false };
    let same = |v: &VarnodeData, r: &VarnodeData| {
        v.space.as_ref().zip(r.space.as_ref()).is_some_and(|(a, b)| a.get_index() == b.get_index()) && v.offset == r.offset
    };
    let is_fs = |v: &VarnodeData| same(v, &fs);
    let page = |v: &VarnodeData| {
        v.offset == 0x1000 && v.space.as_ref().is_some_and(|s| s.get_type() == kuna_base::space::spacetype::IPTR_CONSTANT)
    };
    let end = entry.wrapping_add(extent.max(1));
    let mut seen = BTreeSet::new();
    let mut work = vec![entry];
    let mut collect = Collect::default();
    while let Some(mut at) = work.pop() {
        while at >= entry && at < end && seen.insert(at) {
            if seen.len() > FS_BUDGET {
                return true;
            }
            collect.0.clear();
            let Ok(len) = translate.one_instruction(&mut collect, &Address::new(code.clone(), at)) else { break };
            let mut falls = true;
            for (opc, outv, ins) in &collect.0 {
                if outv.iter().chain(ins).any(is_fs)
                    || (ins.iter().any(|v| same(v, &eax) && v.size == eax.size) && ins.iter().any(page))
                {
                    return true;
                }
                let target = ins
                    .first()
                    .filter(|d| d.space.as_ref().map(|s| s.get_index()) == Some(code.get_index()))
                    .map(|d| d.offset);
                match opc {
                    OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => falls = false,
                    OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH => {
                        falls &= *opc == OpCode::CPUI_CBRANCH || target.is_none();
                        work.extend(target);
                    }
                    _ => {}
                }
            }
            if !falls {
                break;
            }
            at = at.wrapping_add(len.max(1) as u64);
        }
    }
    false
}

/// (`usercall`) Instructions [`frame_helper`] decodes per callee.
const FS_BUDGET: usize = 4096;

/// Every custom register bit.
const CUSTOM_MASK: u8 = 0b111;
/// Every bit a register mask can hold.
const ALL: u8 = u8::MAX;

/// The custom registers a caller has written when it reaches one of its direct
/// calls.
#[derive(Clone, Copy)]
pub(crate) struct Written {
    /// Written on every path from the entry, with no call since that may change
    /// them.
    every_path: u8,
    /// Written in the call's own basic block.
    in_block: u8,
}

/// Decode one caller body by recursive descent from its entry, inside its
/// extent, and return for each direct call the custom registers every path from
/// the entry writes before the call with no call between the write and this
/// one that may change it ([`Kills`]): a write in the call's own block, one
/// before calls that keep the register, or a loop counter whose every reaching
/// write (the one before the loop and the one at its back edge) qualifies. A
/// path that starts anywhere but the entry or leaves the decoded body does not
/// exist for this scan, so a branch into the body from elsewhere is not seen.
/// Also how many instructions it decoded.
fn scan_caller(
    prog: &ConsoleProgram,
    code: &std::rc::Rc<kuna_base::space::AddrSpace>,
    reg_idx: i32,
    regs: &[(u64, u32, u8)],
    kills: &Kills<'_>,
    entry: u64,
    extent: u64,
) -> (BTreeMap<u64, Written>, usize) {
    struct Insn {
        len: u64,
        writes: u8,
        /// A call: `Some(target)` for a direct one, `None` for an indirect one.
        call: Option<Option<u64>>,
        succ: Vec<u64>,
    }
    let translate = prog.arch().translate();
    let end = entry.wrapping_add(extent);
    let in_body = |t: u64| t >= entry && t < end;
    let mut insns: BTreeMap<u64, Insn> = BTreeMap::new();
    let mut work = vec![entry];
    let mut collect = Collect::default();
    'paths: while let Some(mut at) = work.pop() {
        while in_body(at) && !insns.contains_key(&at) {
            if insns.len() >= BUDGET {
                break 'paths;
            }
            collect.0.clear();
            let Ok(len) = translate.one_instruction(&mut collect, &Address::new(code.clone(), at)) else { break };
            let len = len.max(1) as u64;
            let mut insn = Insn { len, writes: 0, call: None, succ: Vec::new() };
            let mut falls = true;
            for (opc, outv, ins) in &collect.0 {
                if let Some(o) = outv.as_ref().filter(|o| o.space.as_ref().is_some_and(|s| s.get_index() == reg_idx)) {
                    for &(off, size, bit) in regs {
                        if o.offset.max(off) < (o.offset + o.size as u64).min(off + size as u64) {
                            insn.writes |= bit;
                        }
                    }
                }
                let target = ins
                    .first()
                    .filter(|d| d.space.as_ref().map(|s| s.get_index()) == Some(code.get_index()))
                    .map(|d| d.offset);
                match opc {
                    OpCode::CPUI_CALL => insn.call = Some(target),
                    OpCode::CPUI_CALLIND => insn.call = Some(None),
                    OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN => falls = false,
                    OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH if target.is_some() => {
                        falls &= *opc == OpCode::CPUI_CBRANCH;
                        let t = target.unwrap_or_default();
                        if in_body(t) {
                            insn.succ.push(t);
                            work.push(t);
                        }
                    }
                    _ => {}
                }
            }
            let next = at.wrapping_add(len);
            if falls && in_body(next) {
                insn.succ.push(next);
            }
            insns.insert(at, insn);
            if !falls {
                break;
            }
            at = next;
        }
    }
    // Forward must-analysis: what every path into an instruction has written.
    let mut state: BTreeMap<u64, u8> = insns.keys().map(|&a| (a, if a == entry { 0 } else { ALL })).collect();
    let mut queue: BTreeSet<u64> = insns.keys().copied().collect();
    while let Some(at) = queue.pop_first() {
        let insn = &insns[&at];
        let mut out = state[&at] | insn.writes;
        if let Some(target) = insn.call {
            let (kill, result) = kills.of(target);
            out = (out & !kill) | result;
        }
        for &s in &insn.succ {
            let Some(cur) = state.get_mut(&s) else { continue };
            let met = *cur & out & if s == entry { 0 } else { ALL };
            if met != *cur {
                *cur = met;
                queue.insert(s);
            }
        }
    }
    // The registers written in each call's own block: a block starts at the
    // entry, at a branch target, after a branch or call, and wherever the decoded
    // instructions are not contiguous.
    let leaders: BTreeSet<u64> = insns
        .iter()
        .flat_map(|(&a, i)| i.succ.iter().copied().filter(move |&t| t != a.wrapping_add(i.len) || i.succ.len() > 1))
        .collect();
    let mut out = BTreeMap::new();
    let mut block = 0u8;
    let mut expected = None;
    for (&at, insn) in &insns {
        if at == entry || leaders.contains(&at) || expected != Some(at) {
            block = 0;
        }
        if matches!(insn.call, Some(Some(_))) {
            out.insert(at, Written { every_path: state[&at], in_block: block });
        }
        block |= insn.writes;
        if insn.call.is_some() {
            block = 0;
        }
        expected = Some(at.wrapping_add(insn.len));
    }
    (out, insns.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The budget is a count of instructions: a function it cannot pay for is
    /// passed over, and the next may still fit.
    #[test]
    fn work_runs_out_by_instructions_not_time() {
        let mut work = Work { left: 100, costs: BTreeMap::from([(0x10, 60), (0x20, 50), (0x30, 40)]) };
        assert!(work.spend(0x10));
        assert!(!work.spend(0x20), "more than is left");
        assert!(work.spend(0x30), "a smaller one still fits");
        assert!(!work.spend(0x40), "a function of no known cost is not decompiled");
        assert_eq!(work.left, 0);
    }
}
