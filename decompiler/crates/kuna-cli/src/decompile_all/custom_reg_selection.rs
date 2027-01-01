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

/// The plan of a run that decompiled only `targets`, once: the call sites of
/// each function they call that shows it reads a custom register every site
/// sets, and of each of them that reads one, or may once such a callee takes
/// it. Empty where there is none, which most selections are, before anything of
/// the image is read, and where the work of printing the selection again is
/// more than the decision may spend ([`Work`]).
pub(crate) fn plan_selection(
    prog: &ConsoleProgram,
    binary: &str,
    pref: SlicePref,
    seeds: &[EntrySelector],
    targets: &[FunctionEntry],
) -> CustomRegPlan {
    let arch = prog.arch();
    if !custom_applies(arch) {
        return CustomRegPlan::empty();
    }
    let usercall = usercall_applies(arch);
    let tracked = if usercall { CUSTOM_MASK | USERCALL_MASK } else { CUSTOM_MASK };
    let (Some(code), Some(registers)) =
        (arch.manage().get_default_code_space().cloned(), arch.manage().get_space_by_name("register").cloned())
    else {
        return CustomRegPlan::empty();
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
        known: None,
        lenient: true,
    };
    let mut scans = Scans { map: BTreeMap::new(), instructions: 0, scan: |entry: u64, extent: u64| {
        scan_caller(prog, &code, registers.get_index(), &regs, &kills, entry, extent)
    } };
    let at = |vma: u64| Address::new(code.clone(), vma);
    let selected: BTreeMap<u64, u64> = targets.iter().map(|t| (t.addr.get_offset(), t.size)).collect();
    // Per callee to ask about, the registers it may read, and those it uses; a
    // selected function's body says which.
    let mut asked: BTreeMap<u64, u8> = BTreeMap::new();
    let mut needs: BTreeMap<u64, u8> = BTreeMap::new();
    for &entry in selected.keys() {
        let read = arch.kuna_custom_reg_reads.get(&entry).copied().unwrap_or(0);
        if (read as u8 | (read >> PUSHED_SHIFT) as u8) & tracked != 0 {
            asked.insert(entry, tracked);
            needs.insert(entry, read as u8 & tracked);
        }
    }
    // The selected function each printed call is in.
    let mut printed: BTreeMap<u64, u64> = BTreeMap::new();
    let mut work = Work::of(selected.len());
    for (&callee, sites) in &arch.kuna_custom_reg_calls {
        let mut sites = sites.iter().filter(|(caller, _)| selected.contains_key(caller)).peekable();
        printed.extend(sites.clone().map(|&(caller, site)| (site, caller)));
        if selected.contains_key(&callee) || sites.peek().is_none() {
            continue;
        }
        // What every one of them sets; only that is looked for.
        let written: Option<Vec<u8>> =
            sites.map(|&(caller, site)| Some(scans.at(caller, selected[&caller], site)?.every_path)).collect();
        let Some(written) = written else { continue };
        let set = written.iter().fold(tracked, |all, w| all & w);
        let entry = at(callee);
        let shown = reads_on_entry(arch, &entry, THROUGH, set);
        if shown == 0 || callee_register_model(arch, &entry).is_some() {
            continue;
        }
        let may = may_read(arch, &entry, THROUGH) & tracked;
        let need = uses_on_entry(arch, &entry) & may;
        let mut enough = Enough::new(need, may);
        if shown & may == 0 || !written.iter().all(|&w| enough.with(w)) {
            continue;
        }
        if let Some(cost) = Work::cost(arch, &entry) {
            work.costs.insert(callee, cost);
            needs.insert(callee, need);
            asked.insert(callee, may);
        }
    }
    if asked.is_empty() {
        return CustomRegPlan::empty();
    }
    // Printing the selection again is paid for first.
    for &entry in selected.keys() {
        let Some(cost) = code_size(arch, &at(entry), work.left) else { return CustomRegPlan::empty() };
        work.costs.insert(entry, cost.instructions);
        if !work.spend(entry) {
            return CustomRegPlan::empty();
        }
    }
    // A selected function can read a register only to hand it to one of those.
    for &entry in selected.keys() {
        let may = may_read(arch, &at(entry), THROUGH) & tracked;
        if may != 0 {
            asked.insert(entry, may);
        } else {
            asked.remove(&entry);
        }
    }
    if prog.image_view().is_some() || prog.headerless_image().is_some() {
        // No object file to scan: the graph walks the loaded bytes.
        return CallGraph::build(prog, binary, pref)
            .map(|graph| CustomRegPlan { may: asked, work, ..super::analyze(prog, &graph, binary, pref, seeds) })
            .unwrap_or_else(|_| CustomRegPlan::empty());
    }
    let Ok(bytes) = image_bytes(binary, pref) else { return CustomRegPlan::empty() };
    let Ok(file) = kuna_analysis::loadimage_object::parse_object(&bytes) else { return CustomRegPlan::empty() };
    let usercall = usercall && !borland_image(&file, &bytes);

    let mut entries: Vec<(u64, u64)> =
        prog.function_entries_canonical().iter().map(|e| (e.addr.get_offset(), e.size)).collect();
    entries.extend(selected.iter().map(|(&entry, &extent)| (entry, extent)));
    entries.sort_unstable();
    entries.dedup_by_key(|(entry, _)| *entry);
    let sections: Vec<(u64, &[u8], bool)> = file
        .sections()
        .filter(|section| section.kind() != object::SectionKind::UninitializedData)
        .filter_map(|section| Some((section.address(), section.data().ok()?, section.kind() == object::SectionKind::Text)))
        .collect();
    let starts = Starts::new(&sections);
    let mut reach = 0u64;
    for &(entry, extent) in &entries {
        if entry < reach && !starts.holds(entry) {
            asked.remove(&entry);
        }
        reach = reach.max(entry.saturating_add(extent));
    }
    asked.retain(|entry, _| entries.binary_search_by_key(entry, |(e, _)| *e).is_ok() || starts.holds(*entry));

    let mut plan = CustomRegPlan { entries, usercall, work, ..CustomRegPlan::empty() };
    let outside: BTreeSet<u64> =
        file.exports().unwrap_or_default().iter().map(|e| e.address()).chain([file.entry()]).collect();
    let refer = |asked: BTreeSet<u64>| {
        let mut references = References::new(asked);
        for &(base, data, text) in &sections {
            references.scan(base, data, text);
        }
        references.barred.extend(&outside);
        references
    };
    let references = refer(asked.keys().copied().collect());
    // A function nothing refers to, such as the copy of one inlined everywhere,
    // never runs, so what it leaves unset decides nothing.
    let mut dead: BTreeMap<u64, bool> = BTreeMap::new();
    let mut never_runs = |owner: u64| {
        let looked = dead.len();
        *dead.entry(owner).or_insert_with(|| {
            looked < DEAD_MAX && !starts.called(owner) && {
                let to = refer(BTreeSet::from([owner]));
                to.calls.is_empty() && to.jumps.is_empty() && !to.barred.contains(&owner)
            }
        })
    };

    // The callees with the fewest calls to read first.
    let mut order: Vec<(usize, u64, u8)> =
        asked.iter().map(|(&callee, &may)| (references.calls.get(&callee).map_or(0, Vec::len), callee, may)).collect();
    order.sort_unstable();
    for (_, callee, may) in order {
        if references.barred.contains(&callee) {
            continue;
        }
        let mut enough = Enough::new(needs.get(&callee).copied().unwrap_or(0) & may, may);
        // A function's own call to its entry is a recursion, and its own branch a loop.
        let mut owned = |site: u64| {
            if scans.instructions > SCANNED_MAX * selected.len().max(1) {
                return None;
            }
            let listed = printed.get(&site).copied().or_else(|| plan.owner_of(site)).map(|owner| (owner, plan.extent(owner)));
            let found = listed.and_then(|(owner, extent)| Some((owner, scans.at(owner, extent, site)?)));
            let (owner, written) = match found {
                Some(found) => found,
                None => {
                    let (owner, extent) = starts.before(site)?;
                    let written = scans.at(owner, extent, site)?;
                    plan.add_entry(owner, extent);
                    (owner, written)
                }
            };
            let sets = written.every_path & may;
            if owner != callee && sets != may && !selected.contains_key(&owner) && never_runs(owner) {
                return Some(None);
            }
            (owner == callee || enough.with(sets)).then_some(Some((site, owner)))
        };
        let sites: Option<Vec<Option<(u64, u64)>>> =
            references.calls.get(&callee).into_iter().flatten().map(|&site| owned(site)).collect();
        let Some(sites) = sites else { continue };
        let sites: Vec<(u64, u64)> = sites.into_iter().flatten().filter(|&(_, owner)| owner != callee).collect();
        let jumped = || {
            references.jumps.iter().filter(|(_, to)| *to == callee).any(|&(from, _)| {
                let listed = plan.owner_of(from).map(|owner| (owner, plan.extent(owner)));
                let owners = listed.into_iter().chain(starts.before(from));
                let seen = owners.map(|(owner, extent)| (owner, bytes_of(prog, &code, owner, extent, from)));
                !seen.clone().any(|(owner, found)| found == Found::Inside || found == Found::Instruction && owner == callee)
                    || seen.clone().any(|(owner, found)| found == Found::Instruction && owner != callee)
            })
        };
        if !sites.is_empty() && !jumped() {
            plan.sites.insert(callee, sites);
        }
    }
    plan.may = asked;
    plan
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

/// Instructions the callers of the callees asked about are read for, per
/// selected function; a callee whose calls take more is left alone.
const SCANNED_MAX: usize = 60_000;

/// Callers looked at for whether anything refers to them, each a pass over the
/// image.
const DEAD_MAX: usize = 8;

/// What the callers read so far write before each of their calls, by
/// `(entry, extent)`.
struct Scans<F> {
    map: BTreeMap<(u64, u64), BTreeMap<u64, Written>>,
    instructions: usize,
    scan: F,
}

impl<F: Fn(u64, u64) -> (BTreeMap<u64, Written>, usize)> Scans<F> {
    /// What the function at `entry` has written at its call `site`; `None`
    /// where its code does not reach one.
    fn at(&mut self, entry: u64, extent: u64, site: u64) -> Option<Written> {
        let calls = self.map.entry((entry, extent)).or_insert_with(|| {
            let (calls, instructions) = (self.scan)(entry, extent);
            self.instructions += instructions;
            calls
        });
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

/// What the image's bytes say of the `asked` entries, at any offset.
#[derive(Default)]
struct References {
    asked: BTreeSet<u64>,
    /// The `call rel32` sites of each, ascending within a section.
    calls: BTreeMap<u64, Vec<u64>>,
    /// Each jump to one of them, as `(from, to)`.
    jumps: Vec<(u64, u64)>,
    /// Those whose address is somewhere: a pointer word, an immediate operand.
    barred: BTreeSet<u64>,
}

impl References {
    fn new(asked: BTreeSet<u64>) -> Self {
        References { asked, ..Default::default() }
    }

    fn scan(&mut self, base: u64, data: &[u8], code: bool) {
        let (Some(&lo), Some(&hi)) = (self.asked.first(), self.asked.last()) else { return };
        let asked = |to: u64| (lo..=hi).contains(&to) && self.asked.contains(&to);
        for w in data.windows(4) {
            let word = u32::from_le_bytes([w[0], w[1], w[2], w[3]]) as u64;
            if asked(word) {
                self.barred.insert(word);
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
                        self.calls.entry(to).or_default().push(at);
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
            self.jumps.extend(jump.filter(|&to| to <= at || !pads(to)).map(|to| (at, to)));
        }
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
        assert_eq!(found.jumps, [(0x400005, 0x401010), (0x40102c, 0x401030)]);
        assert_eq!(found.barred, BTreeSet::from([0x401000, 0x401020]));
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
