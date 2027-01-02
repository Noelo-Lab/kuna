//! (kuna `calleereginputs custom`, `usercall`) The call sites a run that
//! decompiles a selection needs: those of the selected functions and of the
//! functions they call, and only where a custom register could be decided.
//!
//! A whole-binary run reads every function's call sites off the call graph,
//! whose walk decodes the whole program and costs about what loading it does.
//! A selection asks about a few callees, so it asks their code first
//! ([`reads_on_entry`]) and the calls that set a register second, and finds the
//! references to those left with one pass over the image's bytes. The pass
//! takes any bytes that spell a reference, so it lists every site the graph
//! would; one that is not a call a function is seen to make, or an address
//! anywhere, bars the callee, as an address-taken callee is barred there.
//!
//! The pass does not depend on how many functions the run discovered. A site
//! the inventory has no function for (`fast_funcdisc off`) gets one from the
//! bytes ([`Starts`]), or bars the callee.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_analysis::loader::macho_fat::SlicePref;
use kuna_console::engine::{ConsoleProgram, EntrySelector, FunctionEntry};
use kuna_decomp::kuna_calleereginputs::{callee_register_model, custom_applies, usercall_applies, PUSHED_SHIFT};
use kuna_decomp::kuna_mayread::{code_size, may_read, reads_on_entry, uses_on_entry};
use object::{Object, ObjectSection};

use super::{
    borland_image, custom_regs, scan_caller, CustomRegPlan, Kills, Work, Written, CUSTOM_MASK, EAX_BIT, USERCALL_MASK,
};
use crate::callgraph::CallGraph;
use crate::image::image_bytes;

/// Calls a callee may hand a register on through ([`may_read`]): the decision's
/// second round takes a callee that only forwards one.
const THROUGH: u8 = 1;

/// The plan of each of `targets`, which were decompiled once, by entry: the call
/// sites of each function it calls that shows it reads a custom register every
/// site sets, and of itself where it reads one, or may once such a callee takes
/// it. A function has none where there is no such callee, which most have not,
/// before anything of the image is read, and where the work of printing it
/// again is more than its decision may spend ([`Work`]).
///
/// Each plan is the one the function gets when it is selected alone: the others
/// share what was read for it, and count towards its limits all the same.
pub(crate) fn plan_selection(
    prog: &ConsoleProgram,
    binary: &str,
    pref: SlicePref,
    seeds: &[EntrySelector],
    targets: &[FunctionEntry],
) -> BTreeMap<u64, CustomRegPlan> {
    let none = BTreeMap::new();
    let arch = prog.arch();
    if !custom_applies(arch) {
        return none;
    }
    let usercall = usercall_applies(arch);
    let tracked = if usercall { CUSTOM_MASK | USERCALL_MASK } else { CUSTOM_MASK };
    let (Some(code), Some(registers)) =
        (arch.manage().get_default_code_space().cloned(), arch.manage().get_space_by_name("register").cloned())
    else {
        return none;
    };
    let regs = custom_regs(prog, usercall);
    // What a call keeps is asked when a callee is decided.
    let kills = Kills {
        prog,
        code: code.clone(),
        regs: &regs,
        reads: BTreeMap::new(),
        seen: Default::default(),
        result: if usercall { EAX_BIT } else { 0 },
        selection: true,
        lenient: true,
    };
    let mut scans = Scans { map: BTreeMap::new(), scan: |entry: u64, extent: u64| {
        scan_caller(prog, &code, registers.get_index(), &regs, &kills, entry, extent)
    } };
    let selected: BTreeMap<u64, u64> = targets.iter().map(|t| (t.addr.get_offset(), t.size)).collect();
    let mut calls: BTreeMap<u64, BTreeMap<u64, Vec<u64>>> = BTreeMap::new();
    for (&callee, sites) in &arch.kuna_custom_reg_calls {
        for &(caller, site) in sites.iter().filter(|(caller, _)| selected.contains_key(caller)) {
            calls.entry(caller).or_default().entry(callee).or_default().push(site);
        }
    }
    let mut asks: Vec<Ask> = selected
        .iter()
        .filter_map(|(&entry, &extent)| {
            Ask::of(prog, &code, tracked, (entry, extent), calls.remove(&entry).unwrap_or_default(), &mut scans)
        })
        .collect();
    if asks.is_empty() {
        return none;
    }
    if prog.image_view().is_some() || prog.headerless_image().is_some() {
        // No object file to scan: the graph walks the loaded bytes.
        let Ok(graph) = CallGraph::build(prog, binary, pref) else { return none };
        let whole = super::analyze(prog, &graph, binary, pref, seeds);
        return asks
            .into_iter()
            .map(|ask| {
                let sites = whole.sites.iter().filter(|(callee, _)| **callee == ask.entry || ask.may.contains_key(callee));
                let plan = CustomRegPlan {
                    sites: sites.map(|(&callee, sites)| (callee, sites.clone())).collect(),
                    entries: whole.entries.clone(),
                    usercall: whole.usercall,
                    may: ask.may,
                    work: ask.work,
                    ..CustomRegPlan::empty()
                };
                (ask.entry, plan)
            })
            .filter(|(_, plan)| !plan.is_empty())
            .collect();
    }
    let Ok(bytes) = image_bytes(binary, pref) else { return none };
    let Ok(file) = kuna_analysis::loadimage_object::parse_object(&bytes) else { return none };
    let usercall = usercall && !borland_image(&file, &bytes);

    let mut entries: Vec<(u64, u64)> =
        prog.function_entries_canonical().iter().map(|e| (e.addr.get_offset(), e.size)).collect();
    entries.sort_unstable();
    entries.dedup_by_key(|(entry, _)| *entry);
    let entries = std::rc::Rc::new(entries);
    // How far the functions in front of each one reach.
    let reach: Vec<u64> = std::iter::once(0)
        .chain(entries.iter().scan(0u64, |reach, &(entry, extent)| {
            *reach = (*reach).max(entry.saturating_add(extent));
            Some(*reach)
        }))
        .collect();
    let sections: Vec<(u64, &[u8], bool)> = file
        .sections()
        .filter(|section| section.kind() != object::SectionKind::UninitializedData)
        .filter_map(|section| Some((section.address(), section.data().ok()?, section.kind() == object::SectionKind::Text)))
        .collect();
    let starts = Starts::new(&sections);
    for ask in &mut asks {
        let (own, extent) = (ask.entry, ask.extent);
        ask.may.retain(|&entry, _| {
            let at = entries.partition_point(|(e, _)| *e < entry);
            if entry != own && entries.get(at).is_none_or(|(e, _)| *e != entry) {
                return starts.holds(entry);
            }
            let own = if own < entry { own.saturating_add(extent) } else { 0 };
            entry >= reach[at].max(own) || starts.holds(entry)
        });
    }

    let outside: BTreeSet<u64> =
        file.exports().unwrap_or_default().iter().map(|e| e.address()).chain([file.entry()]).collect();
    let mut references = References::new(asks.iter().flat_map(|ask| ask.may.keys().copied()).collect());
    for &(base, data, text) in &sections {
        references.scan(base, data, text);
    }
    references.barred.extend(&outside);
    // A function nothing refers to, such as the copy of one inlined everywhere,
    // never runs, so what it leaves unset decides nothing.
    let mut named: Option<Named> = None;
    let mut nothing_refers = |owner: u64| {
        !outside.contains(&owner) && named.get_or_insert_with(|| Named::new(&sections)).lacks(owner)
    };
    let mut found: BTreeMap<(u64, u64, u64), Found> = BTreeMap::new();

    let mut plans = BTreeMap::new();
    for ask in asks {
        let Ask { entry: own, extent, may, needs, work, printed, mut read } = ask;
        let mut plan = CustomRegPlan { entries: entries.clone(), usercall, work, ..CustomRegPlan::empty() };
        if entries.binary_search_by_key(&own, |(e, _)| *e).is_err() {
            plan.add_entry(own, extent);
        }
        let mut never_runs = |owner: u64| !starts.called(owner) && nothing_refers(owner);
        // The callees with the fewest calls to read first.
        let mut order: Vec<(usize, u64, u8)> =
            may.iter().map(|(&callee, &may)| (references.calls.get(&callee).map_or(0, Vec::len), callee, may)).collect();
        order.sort_unstable();
        for (_, callee, may) in order {
            if references.barred.contains(&callee) {
                continue;
            }
            let mut enough = Enough::new(needs.get(&callee).copied().unwrap_or(0) & may, may);
            // A function's own call to its entry is a recursion, and its own branch a loop.
            let mut owned = |site: u64| {
                if read.instructions > SCANNED_MAX {
                    return None;
                }
                let listed = printed.contains(&site).then_some(own).or_else(|| plan.owner_of(site));
                let listed = listed.map(|owner| (owner, plan.extent(owner)));
                let found = listed.and_then(|(owner, extent)| Some((owner, scans.at(owner, extent, site, &mut read)?)));
                let (owner, written) = match found {
                    Some(found) => found,
                    None => {
                        let (owner, extent) = starts.before(site)?;
                        let written = scans.at(owner, extent, site, &mut read)?;
                        plan.add_entry(owner, extent);
                        (owner, written)
                    }
                };
                let sets = written.every_path & may;
                if owner != callee && sets != may && owner != own && never_runs(owner) {
                    return Some(None);
                }
                (owner == callee || enough.with(sets)).then_some(Some((site, owner)))
            };
            let sites: Option<Vec<Option<(u64, u64)>>> =
                references.calls.get(&callee).into_iter().flatten().map(|&site| owned(site)).collect();
            let Some(sites) = sites else { continue };
            let sites: Vec<(u64, u64)> = sites.into_iter().flatten().filter(|&(_, owner)| owner != callee).collect();
            let mut jumped = || {
                references.jumps.get(&callee).into_iter().flatten().any(|&from| {
                    let listed = plan.owner_of(from).map(|owner| (owner, plan.extent(owner)));
                    let seen: Vec<(u64, Found)> = listed
                        .into_iter()
                        .chain(starts.before(from))
                        .map(|(owner, extent)| {
                            let at = found.entry((owner, extent, from));
                            (owner, *at.or_insert_with(|| bytes_of(prog, &code, owner, extent, from)))
                        })
                        .collect();
                    !seen.iter().any(|&(owner, found)| found == Found::Inside || found == Found::Instruction && owner == callee)
                        || seen.iter().any(|&(owner, found)| found == Found::Instruction && owner != callee)
                })
            };
            if !sites.is_empty() && !jumped() {
                plan.sites.insert(callee, sites);
            }
        }
        plan.may = may;
        if !plan.is_empty() {
            plans.insert(own, plan);
        }
    }
    plans
}

/// What the decision of one selected function asks of the image.
struct Ask {
    entry: u64,
    extent: u64,
    /// The registers each callee it may decide may read, itself included.
    may: BTreeMap<u64, u8>,
    /// Those each of them uses; the selected function's body says which.
    needs: BTreeMap<u64, u8>,
    work: Work,
    /// The calls it prints.
    printed: BTreeSet<u64>,
    read: Read,
}

impl Ask {
    /// What the selected function at `entry`, which prints `calls`, asks; `None`
    /// where nothing is to be decided for it.
    fn of<F: Fn(u64, u64) -> (BTreeMap<u64, Written>, usize)>(
        prog: &ConsoleProgram,
        code: &std::rc::Rc<kuna_base::space::AddrSpace>,
        tracked: u8,
        (entry, extent): (u64, u64),
        calls: BTreeMap<u64, Vec<u64>>,
        scans: &mut Scans<F>,
    ) -> Option<Ask> {
        let arch = prog.arch();
        let at = |vma: u64| Address::new(code.clone(), vma);
        let own = arch.kuna_custom_reg_reads.get(&entry).copied().unwrap_or(0);
        let mut asked = (own as u8 | (own >> PUSHED_SHIFT) as u8) & tracked != 0;
        let (mut may, mut needs) = (BTreeMap::new(), BTreeMap::from([(entry, own as u8 & tracked)]));
        let (mut work, mut read) = (Work::full(), Read::default());
        for (&callee, sites) in calls.iter().filter(|(callee, _)| **callee != entry) {
            // What every one of them sets; only that is looked for.
            let written: Option<Vec<u8>> =
                sites.iter().map(|&site| Some(scans.at(entry, extent, site, &mut read)?.every_path)).collect();
            let Some(written) = written else { continue };
            let set = written.iter().fold(tracked, |all, w| all & w);
            let to = at(callee);
            let shown = reads_on_entry(arch, &to, THROUGH, set);
            if shown == 0 || callee_register_model(arch, &to).is_some() {
                continue;
            }
            let reads = may_read(arch, &to, THROUGH) & tracked;
            let need = uses_on_entry(arch, &to) & reads;
            let mut enough = Enough::new(need, reads);
            if shown & reads == 0 || !written.iter().all(|&w| enough.with(w)) {
                continue;
            }
            if let Some(cost) = Work::cost(arch, &to) {
                work.costs.insert(callee, cost);
                needs.insert(callee, need);
                may.insert(callee, reads);
                asked = true;
            }
        }
        if !asked {
            return None;
        }
        // Printing the function again is paid for first.
        let cost = code_size(arch, &at(entry), work.left)?;
        work.costs.insert(entry, cost.instructions);
        if !work.spend(entry) {
            return None;
        }
        // It can read a register only to hand it to one of those.
        let reads = may_read(arch, &at(entry), THROUGH) & tracked;
        if reads != 0 {
            may.insert(entry, reads);
        }
        let printed = calls.into_values().flatten().collect();
        Some(Ask { entry, extent, may, needs, work, printed, read })
    }
}

/// Whether the calls of a callee seen so far set what its decision needs: under
/// `usercall` every register it reads, or, as `custom` decides, the callee-saved
/// ones of a callee that reads neither ECX nor EDX. What a callee only may read
/// has to be set in part.
struct Enough {
    need: u8,
    may: u8,
    every: bool,
    saved: bool,
}

impl Enough {
    fn new(need: u8, may: u8) -> Self {
        let scratch = USERCALL_MASK & !EAX_BIT;
        Enough { need, may, every: true, saved: may & CUSTOM_MASK != 0 && need & scratch == 0 }
    }

    /// Add a call that sets `written`; can the callee still be decided?
    fn with(&mut self, written: u8) -> bool {
        self.every &= written & self.need == self.need;
        self.saved &= written & self.need & CUSTOM_MASK == self.need & CUSTOM_MASK;
        (self.every || self.saved) && written & self.may != 0
    }
}

/// Instructions the callers of the callees a selected function asks about are
/// read for; a callee whose calls take more is left alone.
const SCANNED_MAX: usize = 60_000;

/// What the callers read so far write before each of their calls, by
/// `(entry, extent)`, with the instructions each took.
struct Scans<F> {
    map: BTreeMap<(u64, u64), (BTreeMap<u64, Written>, usize)>,
    scan: F,
}

/// The callers one selected function's decision read, whether or not another's
/// had read them before.
#[derive(Default)]
struct Read {
    callers: BTreeSet<(u64, u64)>,
    instructions: usize,
}

impl<F: Fn(u64, u64) -> (BTreeMap<u64, Written>, usize)> Scans<F> {
    /// What the function at `entry` has written at its call `site`; `None`
    /// where its code does not reach one.
    fn at(&mut self, entry: u64, extent: u64, site: u64, read: &mut Read) -> Option<Written> {
        let (calls, instructions) = self.map.entry((entry, extent)).or_insert_with(|| (self.scan)(entry, extent));
        if read.callers.insert((entry, extent)) {
            read.instructions += *instructions;
        }
        calls.get(&site).copied()
    }
}

/// Where functions start, from the bytes alone: the target of a `call rel32`
/// that follows a return, a jump or padding, and an aligned address after
/// `int3` padding. One `int3` can also stand inside a function, past a call
/// that does not return, so a single one counts after a return or a jump only.
/// A function that ends on the boundary has none after it, and there the next
/// one counts by the frame it opens with (`push ebp; mov ebp,esp`), as it does
/// on a boundary after a jump table.
struct Starts<'a> {
    sections: &'a [(u64, &'a [u8], bool)],
    /// Each start, and whether a call has it as its target.
    found: std::cell::OnceCell<BTreeMap<u64, bool>>,
}

impl<'a> Starts<'a> {
    fn new(sections: &'a [(u64, &'a [u8], bool)]) -> Self {
        Starts { sections, found: Default::default() }
    }

    fn text(&self) -> impl Iterator<Item = (u64, &'a [u8])> + '_ {
        self.sections.iter().filter(|(_, _, text)| *text).map(|&(base, data, _)| (base, data))
    }

    /// Does `at`, the target of a call, follow the end of other code?
    fn holds(&self, at: u64) -> bool {
        self.text().any(|(base, data)| at.checked_sub(base).is_some_and(|i| after_code(data, i as usize)))
    }

    /// Is the word in front of `at` an address in the code, as in a jump table?
    fn after_table(&self, data: &[u8], at: usize) -> bool {
        let word = at.checked_sub(4).and_then(|i| data.get(i..at)?.try_into().ok()).map(u32::from_le_bytes);
        word.is_some_and(|to| self.text().any(|(base, data)| (base..base + data.len() as u64).contains(&(to as u64))))
    }

    /// The start nearest below `site`, with the distance from it to the first
    /// one past `site`. Whether its code reaches `site` is for the caller to
    /// read.
    fn before(&self, site: u64) -> Option<(u64, u64)> {
        let (base, data) = self.text().find(|(base, data)| (*base..base + data.len() as u64).contains(&site))?;
        let found = self.all();
        let start = *found.range(base..=site).next_back()?.0;
        let end = found.range(site + 1..).next().map_or(u64::MAX, |(&to, _)| to).min(base + data.len() as u64);
        Some((start, end - start))
    }

    /// Is `start` the target of a call?
    fn called(&self, start: u64) -> bool {
        self.all().get(&start) == Some(&true)
    }

    fn all(&self) -> &BTreeMap<u64, bool> {
        self.found.get_or_init(|| {
            let (called, padded): (Vec<_>, Vec<_>) =
                self.text().flat_map(|(base, data)| self.list(base, data)).partition(|(_, called)| *called);
            padded.into_iter().chain(called).collect()
        })
    }

    fn list(&self, base: u64, data: &'a [u8]) -> impl Iterator<Item = (u64, bool)> + '_ {
        let called = data.windows(5).enumerate().filter(|(_, w)| w[0] == 0xe8).filter_map(move |(i, w)| {
            let to = (base + i as u64 + 5).wrapping_add_signed(i32::from_le_bytes([w[1], w[2], w[3], w[4]]) as i64);
            let to = to & 0xffff_ffff;
            self.holds(to).then_some((to, true))
        });
        let framed = data.windows(5).enumerate().filter(move |&(i, w)| {
            (w.starts_with(&[0x55, 0x8b, 0xec]) || w == [0x8b, 0xff, 0x55, 0x8b, 0xec])
                && (after_code(data, i) || (base + i as u64).is_multiple_of(16) && self.after_table(data, i))
        });
        let padded = (0..data.len()).filter(move |&i| {
            (base + i as u64).is_multiple_of(16) && data[i] != 0xcc && i > 0 && data[i - 1] == 0xcc && {
                let code = data[..i].iter().rposition(|&b| b != 0xcc).map_or(0, |last| last + 1);
                i - code >= 2 || after_code(data, code)
            }
        });
        called.chain(padded.chain(framed.map(|(i, _)| i)).map(move |i| (base + i as u64, false)))
    }
}

/// Is offset `at` where the code in front has ended: the start of the section,
/// or past a return, a jump or padding?
fn after_code(data: &[u8], at: usize) -> bool {
    let back = |n: usize| at.checked_sub(n).and_then(|i| data.get(i)).copied();
    at < data.len()
        && (at == 0
            || matches!(back(1), Some(0xc3 | 0xcc | 0x90))
            || back(3) == Some(0xc2)
            || back(5) == Some(0xe9)
            || back(2) == Some(0xeb)
            || back(6) == Some(0xff) && back(5) == Some(0x25))
}

/// What a decode from a function's entry finds at an address.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Found {
    /// It is an instruction, or the decode gave up first.
    Instruction,
    /// It is a byte inside one.
    Inside,
    Nothing,
}

/// What the function at `entry` has at `at`, which its code may reach.
fn bytes_of(
    prog: &ConsoleProgram,
    code: &std::rc::Rc<kuna_base::space::AddrSpace>,
    entry: u64,
    extent: u64,
    at: u64,
) -> Found {
    use kuna_num::opcodes::OpCode;
    let end = entry.wrapping_add(extent);
    let mut seen = BTreeSet::new();
    let mut work = vec![entry];
    let mut ops = super::Collect::default();
    let (mut inside, mut table) = (false, false);
    while let Some(pc) = work.pop() {
        if !(entry..end).contains(&pc) || !seen.insert(pc) {
            continue;
        }
        if pc == at || seen.len() > super::BUDGET {
            return Found::Instruction;
        }
        ops.0.clear();
        let Ok(len) = prog.arch().translate().one_instruction(&mut ops, &Address::new(code.clone(), pc)) else { continue };
        inside |= (pc + 1..pc + len.max(1) as u64).contains(&at);
        let mut falls = true;
        for (opc, _, ins) in &ops.0 {
            let target = ins
                .first()
                .filter(|d| d.space.as_ref().map(|s| s.get_index()) == Some(code.get_index()))
                .map(|d| d.offset);
            match opc {
                OpCode::CPUI_BRANCH if target.is_some() => {
                    falls = false;
                    work.extend(target);
                }
                OpCode::CPUI_CBRANCH => work.extend(target),
                OpCode::CPUI_RETURN => falls = false,
                // A jump table the scan does not read.
                OpCode::CPUI_BRANCHIND => {
                    falls = false;
                    table = true;
                }
                _ => {}
            }
        }
        if falls {
            work.push(pc.wrapping_add(len.max(1) as u64));
        }
    }
    match (inside, table) {
        (true, _) => Found::Inside,
        (false, true) => Found::Instruction,
        _ => Found::Nothing,
    }
}

/// How the bytes of an image name an address.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reference {
    Call,
    Jump,
    /// A pointer word, an immediate operand.
    Word,
}

/// Every byte pattern of the section at `base`, at any offset, that names an
/// address `asked` holds, to `found` as `(how, from, to)`.
fn references(
    base: u64,
    data: &[u8],
    code: bool,
    asked: impl Fn(u64) -> bool,
    mut found: impl FnMut(Reference, u64, u64),
) {
    for (i, w) in data.windows(4).enumerate() {
        let word = u32::from_le_bytes([w[0], w[1], w[2], w[3]]) as u64;
        if asked(word) {
            found(Reference::Word, base + i as u64, word);
        }
    }
    if !code {
        return;
    }
    for (i, &byte) in data.iter().enumerate() {
        let at = base + i as u64;
        let relative = |skip: usize| {
            let d = data.get(i + skip..i + skip + 4)?;
            let d = i32::from_le_bytes([d[0], d[1], d[2], d[3]]) as i64;
            Some((at + skip as u64 + 4).wrapping_add_signed(d) & 0xffff_ffff).filter(|&to| asked(to))
        };
        let jump = match byte {
            0xe8 => {
                if let Some(to) = relative(1) {
                    found(Reference::Call, at, to);
                }
                None
            }
            0xe9 => relative(1),
            0x0f if data.get(i + 1).is_some_and(|b| b & 0xf0 == 0x80) => relative(2),
            0x70..=0x7f | 0xe0..=0xe3 | 0xeb => data
                .get(i + 1)
                .map(|&d| (at + 2).wrapping_add_signed(d as i8 as i64) & 0xffff_ffff)
                // A jump to what follows it is the end of some other instruction.
                .filter(|&to| to != at + 2 && asked(to)),
            _ => None,
        };
        // `jmp` over the padding up to a function is part of the padding.
        let pads = |to: u64| {
            byte == 0xeb && data.get(i + 2..i + to.wrapping_sub(at) as usize).is_some_and(|p| p.iter().all(|b| matches!(b, 0x90 | 0xcc)))
        };
        if let Some(to) = jump.filter(|&to| to <= at || !pads(to)) {
            found(Reference::Jump, at, to);
        }
    }
}

/// What the image's bytes say of the `asked` entries.
#[derive(Default)]
struct References {
    asked: BTreeSet<u64>,
    /// The low bits of each, so that an address that is none is told apart
    /// without a search.
    low: Vec<bool>,
    /// The `call rel32` sites of each, ascending within a section.
    calls: BTreeMap<u64, Vec<u64>>,
    /// The jumps to each.
    jumps: BTreeMap<u64, Vec<u64>>,
    /// Those whose address is somewhere.
    barred: BTreeSet<u64>,
}

impl References {
    fn new(asked: BTreeSet<u64>) -> Self {
        let mut low = vec![false; 1 << 16];
        asked.iter().for_each(|entry| low[*entry as usize & 0xffff] = true);
        References { asked, low, ..Default::default() }
    }

    fn scan(&mut self, base: u64, data: &[u8], code: bool) {
        let References { asked, low, calls, jumps, barred } = self;
        references(base, data, code, |to| low[to as usize & 0xffff] && asked.contains(&to), |how, from, to| match how {
            Reference::Call => calls.entry(to).or_default().push(from),
            Reference::Jump => jumps.entry(to).or_default().push(from),
            Reference::Word => {
                barred.insert(to);
            }
        });
    }
}

/// Every address of the code the image's bytes name.
struct Named {
    /// Per code section, its base and whether each of its bytes is named.
    sections: Vec<(u64, Vec<bool>)>,
}

impl Named {
    fn new(sections: &[(u64, &[u8], bool)]) -> Self {
        let code = sections.iter().filter(|(_, _, text)| *text);
        let mut named = Named { sections: code.map(|&(base, data, _)| (base, vec![false; data.len()])).collect() };
        let ranges: Vec<(u64, u64)> = named.sections.iter().map(|(base, seen)| (*base, *base + seen.len() as u64)).collect();
        for &(base, data, text) in sections {
            let asked = |to: u64| ranges.iter().any(|&(lo, hi)| (lo..hi).contains(&to));
            references(base, data, text, asked, |_, _, to| {
                if let Some(seen) = named.at(to) {
                    *seen = true;
                }
            });
        }
        named
    }

    fn at(&mut self, to: u64) -> Option<&mut bool> {
        self.sections.iter_mut().find_map(|(base, seen)| seen.get_mut(usize::try_from(to.checked_sub(*base)?).ok()?))
    }

    /// Is `entry` code nothing names?
    fn lacks(&mut self, entry: u64) -> bool {
        self.at(entry).is_some_and(|seen| !*seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_found_at_any_offset() {
        let mut found = References::new(BTreeSet::from([0x401000, 0x401010, 0x401020, 0x401030]));
        let code = [
            0xe8, 0xfb, 0x0f, 0x00, 0x00, // 0x400000: call 0x401000
            0x0f, 0x85, 0x05, 0x10, 0x00, 0x00, // 0x400005: jne 0x401010
            0x68, 0x20, 0x10, 0x40, 0x00, // 0x40000b: push 0x401020
            0xe8, 0x00, 0x00, 0x00, 0x00, // 0x400010: call 0x400015
        ];
        found.scan(0x400000, &code, true);
        found.scan(0x40102c, &[0xeb, 0x02], true); // jmp 0x401030
        // A data section holds pointers, not calls.
        found.scan(0x500000, &[0xe8, 0x08, 0x00, 0xf0, 0xff, 0x00, 0x10, 0x40, 0x00], false);
        assert_eq!(found.calls, BTreeMap::from([(0x401000, vec![0x400000])]));
        assert_eq!(found.jumps, BTreeMap::from([(0x401010, vec![0x400005]), (0x401030, vec![0x40102c])]));
        assert_eq!(found.barred, BTreeSet::from([0x401000, 0x401020]));
    }

    #[test]
    fn code_nothing_names_is_told_apart() {
        let mut code = [0xcc; 0x40];
        code[..5].copy_from_slice(&[0xe8, 0x0b, 0x00, 0x00, 0x00]); // 0x401000: call 0x401010
        code[5..7].copy_from_slice(&[0x74, 0x19]); // 0x401005: je 0x401020
        let pointer = 0x401030u32.to_le_bytes();
        let mut named = Named::new(&[(0x401000, &code, true), (0x402001, &pointer, false)]);
        assert!([0x401010, 0x401020, 0x401030].iter().all(|&entry| !named.lacks(entry)));
        assert!(named.lacks(0x401000) && !named.lacks(0x402001), "only code can be unnamed");
    }

    #[test]
    fn a_callee_needs_every_register_it_reads_set() {
        let (ebx, eax, ecx) = (1, EAX_BIT, 1 << 5);
        let decides = |need: u8, calls: &[u8]| {
            let mut enough = Enough::new(need, need);
            calls.iter().all(|&written| enough.with(written))
        };
        assert!(decides(eax | ecx, &[eax | ecx, eax | ecx | ebx]));
        assert!(!decides(eax | ecx, &[eax | ecx, eax]));
        assert!(decides(ebx | eax, &[ebx | eax, ebx]), "`custom` decides EBX alone");
        assert!(!decides(ebx | ecx, &[ebx | ecx, ebx]), "but not beside ECX");
        assert!(!decides(ebx | eax, &[ebx, eax]));
    }

    /// A start is a call's target past the end of other code, or aligned past
    /// padding; one `int3` counts as padding after a return only.
    #[test]
    fn function_starts_are_read_off_the_bytes() {
        let mut code = vec![0x90; 0x80];
        code[0x00..0x05].copy_from_slice(&[0xe8, 0x0b, 0x00, 0x00, 0x00]); // call 0x401010
        code[0x05..0x0a].copy_from_slice(&[0xe8, 0x01, 0x00, 0x00, 0x00]); // call 0x40100b, inside code
        code[0x0a..0x10].copy_from_slice(&[0x40, 0x40, 0x40, 0x40, 0x40, 0xc3]);
        code[0x1e..0x20].copy_from_slice(&[0xc3, 0xcc]); // 0x401020: one int3 after a return
        code[0x2e..0x30].copy_from_slice(&[0x40, 0xcc]); // 0x401030: one int3 after other code
        code[0x3e..0x40].copy_from_slice(&[0xcc, 0xcc]); // 0x401040
        code[0x4d..0x50].copy_from_slice(&[0xeb, 0xf1, 0xcc]); // 0x401050: one int3 after a jump
        code[0x5c..0x63].copy_from_slice(&[0x10, 0x10, 0x40, 0x00, 0x55, 0x8b, 0xec]); // 0x401060: a frame after a table
        code[0x6c..0x73].copy_from_slice(&[0x10, 0x10, 0x00, 0x00, 0x55, 0x8b, 0xec]); // 0x401070: after other words
        code[0x50..0x54].copy_from_slice(&[0xc3, 0x55, 0x8b, 0xec]); // 0x401051: a frame after a return
        let sections = [(0x401000, &code[..], true), (0x402000, &[0xcc; 0x40][..], false)];
        let starts = Starts::new(&sections);
        let listed: Vec<u64> = starts.all().keys().copied().collect();
        assert_eq!(listed, [0x401010, 0x401020, 0x401040, 0x401050, 0x401051, 0x401060]);
        assert!(starts.called(0x401010) && !starts.called(0x401020));
        assert_eq!(starts.before(0x401035), Some((0x401020, 0x20)));
        assert_eq!(starts.before(0x401045), Some((0x401040, 0x10)));
        assert_eq!(starts.before(0x401005), None);
        assert_eq!(starts.before(0x402010), None, "data holds no functions");
    }
}
