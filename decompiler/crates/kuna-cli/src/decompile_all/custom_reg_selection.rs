//! (kuna `calleereginputs custom`, `usercall`) The call sites a run that
//! decompiles a selection needs: those of the selected functions and of the
//! functions they call, and only where a custom register could be decided.
//!
//! A whole-binary run reads every function's call sites off the call graph,
//! whose walk decodes the whole program and costs about what loading it does.
//! A selection asks about a few callees, so it asks their code first
//! ([`may_read`]) and the calls that set a register second, and finds the
//! references to those left with one pass over the image's bytes. The pass
//! takes any bytes that spell a reference, so it lists every site the graph
//! would; one that is not a call some inventory function makes, or an address
//! anywhere, bars the callee, as an address-taken callee is barred there.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_analysis::loader::macho_fat::SlicePref;
use kuna_console::engine::{ConsoleProgram, EntrySelector, FunctionEntry};
use kuna_decomp::kuna_calleereginputs::{callee_register_model, custom_applies, usercall_applies, PUSHED_SHIFT};
use kuna_decomp::kuna_mayread::may_read;
use object::{Object, ObjectSection};

use super::{borland_image, custom_regs, scan_caller, CustomRegPlan, Kills, Written, CUSTOM_MASK, EAX_BIT, USERCALL_MASK};
use crate::callgraph::CallGraph;
use crate::image::image_bytes;

/// Calls a callee may hand a register on through ([`may_read`]): the decision's
/// second round takes a callee that only forwards one.
const THROUGH: u8 = 1;

/// The plan of a run that decompiled only `targets`, once: the call sites of
/// each function they call that may read a custom register every site sets, and
/// of each of them that read one, or may once such a callee takes it. Empty where there is none, which most
/// selections are, before anything of the image is read.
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
    // What a call keeps is not known yet: one is taken to change the fewest.
    let kills = Kills {
        prog,
        code: code.clone(),
        regs: &regs,
        reads: BTreeMap::new(),
        seen: Default::default(),
        result: if usercall { EAX_BIT } else { 0 },
        known: None,
    };
    let scan = |entry: u64, extent: u64| {
        scan_caller(prog, &code, registers.get_index(), &regs, &kills, entry, extent)
    };
    let selected: BTreeMap<u64, u64> = targets.iter().map(|t| (t.addr.get_offset(), t.size)).collect();
    let mut scanned: BTreeMap<u64, BTreeMap<u64, Written>> = BTreeMap::new();
    // Per callee to ask about, the registers it may read.
    let mut asked: BTreeMap<u64, u8> = BTreeMap::new();
    for &entry in selected.keys() {
        let read = arch.kuna_custom_reg_reads.get(&entry).map_or(0, |&m| (m as u8 | (m >> PUSHED_SHIFT) as u8) & tracked);
        if read != 0 {
            asked.insert(entry, read);
        }
    }
    for (&callee, sites) in &arch.kuna_custom_reg_calls {
        let mut sites = sites.iter().filter(|(caller, _)| selected.contains_key(caller)).peekable();
        if selected.contains_key(&callee) || sites.peek().is_none() {
            continue;
        }
        let entry = Address::new(code.clone(), callee);
        let may = may_read(arch, &entry, THROUGH) & tracked;
        if may == 0 || callee_register_model(arch, &entry).is_some() {
            continue;
        }
        let set = sites.all(|&(caller, site)| {
            let written = scanned.entry(caller).or_insert_with(|| scan(caller, selected[&caller]));
            written.get(&site).is_some_and(|w| w.every_path & may != 0)
        });
        if set {
            asked.insert(callee, may);
        }
    }
    if asked.is_empty() {
        return CustomRegPlan::empty();
    }
    // A selected function can read a register only to hand it to one of those.
    for &entry in selected.keys() {
        let may = may_read(arch, &Address::new(code.clone(), entry), THROUGH) & tracked;
        if may != 0 {
            asked.insert(entry, may);
        } else {
            asked.remove(&entry);
        }
    }
    if prog.image_view().is_some() || prog.headerless_image().is_some() {
        // No object file to scan: the graph walks the loaded bytes.
        return CallGraph::build(prog, binary, pref)
            .map(|graph| CustomRegPlan { may: asked, ..super::analyze(prog, &graph, binary, pref, seeds) })
            .unwrap_or_else(|_| CustomRegPlan::empty());
    }
    let Ok(bytes) = image_bytes(binary, pref) else { return CustomRegPlan::empty() };
    let Ok(file) = kuna_analysis::loadimage_object::parse_object(&bytes) else { return CustomRegPlan::empty() };
    let usercall = usercall && !borland_image(&file, &bytes);

    let mut entries: Vec<(u64, u64)> =
        prog.function_entries_canonical().iter().map(|e| (e.addr.get_offset(), e.size)).collect();
    entries.sort_unstable();
    entries.dedup_by_key(|(entry, _)| *entry);
    let mut reach = 0u64;
    for &(entry, extent) in &entries {
        if entry < reach {
            asked.remove(&entry);
        }
        reach = reach.max(entry.saturating_add(extent));
    }
    let mut plan = CustomRegPlan { sites: BTreeMap::new(), entries, usercall, known: None, may: BTreeMap::new() };
    asked.retain(|entry, _| plan.entries.binary_search_by_key(entry, |(e, _)| *e).is_ok());

    let mut references = References::new(asked.keys().copied().collect());
    for section in file.sections() {
        if let (true, Ok(data)) = (section.kind() != object::SectionKind::UninitializedData, section.data()) {
            references.scan(section.address(), data, section.kind() == object::SectionKind::Text);
        }
    }
    for export in file.exports().unwrap_or_default() {
        references.barred.insert(export.address());
    }
    references.barred.insert(file.entry());

    for (&callee, &may) in &asked {
        let listed = |site: u64| plan.owner_of(site).map(|owner| (site, owner));
        let Some(sites) = references
            .calls
            .get(&callee)
            .filter(|_| !references.barred.contains(&callee))
            .and_then(|sites| sites.iter().map(|&site| listed(site)).collect::<Option<Vec<_>>>())
        else {
            continue;
        };
        // A function's own branch to its entry is a loop, and its own call a recursion.
        let jumps = references.jumps.iter().filter(|(_, to)| *to == callee);
        let jumped = jumps.map(|&(from, _)| (from, plan.owner_of(from))).any(|(from, owner)| {
            owner.is_none_or(|owner| owner != callee && instruction_of(prog, &code, owner, plan.extent(owner), from))
        });
        let sites: Vec<(u64, u64)> = sites.into_iter().filter(|&(_, owner)| owner != callee).collect();
        let set = |&(site, owner): &(u64, u64)| {
            let written = scanned.entry(owner).or_insert_with(|| scan(owner, plan.extent(owner)));
            written.get(&site).is_some_and(|w| w.every_path & may != 0)
        };
        if !jumped && !sites.is_empty() && sites.iter().all(set) {
            plan.sites.insert(callee, sites);
        }
    }
    plan.may = asked;
    plan
}

/// Is `at` an instruction the function at `entry` reaches inside its extent?
/// `true` where the decode gives up first.
fn instruction_of(
    prog: &ConsoleProgram,
    code: &std::rc::Rc<kuna_base::space::AddrSpace>,
    entry: u64,
    extent: u64,
    at: u64,
) -> bool {
    use kuna_num::opcodes::OpCode;
    let end = entry.wrapping_add(extent);
    let mut seen = BTreeSet::new();
    let mut work = vec![entry];
    let mut ops = super::Collect::default();
    while let Some(pc) = work.pop() {
        if !(entry..end).contains(&pc) || !seen.insert(pc) {
            continue;
        }
        if pc == at || seen.len() > super::BUDGET {
            return true;
        }
        ops.0.clear();
        let Ok(len) = prog.arch().translate().one_instruction(&mut ops, &Address::new(code.clone(), pc)) else { continue };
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
                OpCode::CPUI_BRANCHIND => return true,
                _ => {}
            }
        }
        if falls {
            work.push(pc.wrapping_add(len.max(1) as u64));
        }
    }
    false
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
                    .filter(|&to| asked(to)),
                _ => None,
            };
            self.jumps.extend(jump.map(|to| (at, to)));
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
}
