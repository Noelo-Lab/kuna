//! A hardware loop's registers across the calls in its body.
//!
//! The end of a Carmel block repeat jumps through `lsa`, decides on `pstatus`,
//! `lc` and `lea`, and closes into the registers of the outer level. All of them
//! are globals, so a call in the body may have changed them, the jump has no
//! known target, and the loop is lost. A callee that is read to its returns
//! without naming any of these registers has neither changed the level nor
//! looked at it, and the body goes on with the values it had.
//!
//! One access is enough to decline here, also one that restores what it changed: a
//! block of its own can overwrite the outer start (`carmel-repeat.sinc
//! (CountAtEnd)`). Whether it does is for the walk over the p-code of both
//! functions to say (`kuna_carmelloops.rs (Callees)`), which closes the loop
//! before this file is asked. A computed call or jump and an unknown operation decline too. A
//! direct call is read the same way. The count itself is never assumed.
//!
//! The body can call through a register that holds one constant, as in a routine
//! that calls a function for each element. Only the analysis of the caller shows
//! the constant, and it has seen just the first pass while the jump is open.
//! That target may also run blocks of its own, if every state it can leave is known
//! (`kuna_carmelloops.rs (has_known_exits)`).
//! [`settle`] therefore assumes the target, has the function followed again, and
//! looks at the call once more with every pass in the graph. Each assumed call has
//! to be there and go to that target only. Otherwise all assumptions are withdrawn
//! for good, also when the call is gone and nothing can be compared.
//!
//! For the same reason `ActionDeindirect` must not turn the call into a direct one
//! while the jump is open ([`holds_back`]): the loop would close around the target
//! of the first pass, with no pointer left to compare. Once nothing more can be
//! assumed, the constant targets of known functions become direct calls. Nothing
//! is assumed after that, so no other loop closes and changes them.
//!
//! TASKING C (`carmelc tasking`) has a contract instead for a call of an unknown target:
//! it returns with the loop level and the loop registers it was given. The compiler never puts a call in
//! a hardware loop and never leaves one by a jump, so compiled code keeps to it.
//! Every callee with a known entry is still read as above.

use std::collections::BTreeMap;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::VarnodeId;
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;

const REGISTERS: [&str; 16] = [
    "pstatus", "lc", "lsa", "lea", "lc1", "lc2", "lc3", "lc4",
    "lsa1", "lsa2", "lsa3", "lsa4", "lea1", "lea2", "lea3", "lea4",
];

/// The lift writes it beside each change of a mode, a table or a CE bit.
pub(crate) const CONDITION: &str = "ceWritten";

/// Instructions read of one callee; the double division alone has 382.
pub(crate) const MAX_INSTRUCTIONS: u32 = 512;

/// Bodies read for one callee, its own and those of its direct calls. The walk
/// over its ages has the same bound of its own, which also limits its depth.
pub(crate) const MAX_BODIES: usize = 16;

/// Copies followed from a call to its target.
const MAX_COPIES: usize = 64;

/// Where the calls at each address go, `None` for a target that is not known.
type Sites = BTreeMap<(int4, uintb), Vec<Option<Address>>>;

/// The constant targets assumed for computed calls, by the address of the call.
/// They outlast `Funcdata::clear`, so that a re-followed function starts with them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Assumed {
    targets: BTreeMap<(int4, uintb), Address>,
    withdrawn: bool,
    released: bool,
}

/// The direct callees of one function proven not to name a loop register.
#[derive(Clone, Debug, Default)]
pub(crate) struct Kept {
    /// Flow proved a single loop start and replaced the jump through lsa.
    pub(crate) direct: bool,
    /// A block's jump has no known target yet.
    open: bool,
    /// Sorted, with adjacent registers joined.
    registers: Vec<(int4, uintb, int4)>,
    callees: Vec<(int4, uintb)>,
    /// Those proven not to change a condition of their caller.
    conditions: Vec<(int4, uintb)>,
    /// Computed calls with an unknown target keep the registers, too.
    contract: bool,
}

impl Kept {
    pub(crate) fn by(&self, entry: &Address) -> bool {
        !self.callees.is_empty()
            && entry.get_space().is_some_and(|s| self.callees.contains(&(s.get_index(), entry.get_offset())))
    }

    pub(crate) fn keeps_conditions(&self, entry: &Address) -> bool {
        key(entry).is_some_and(|at| self.conditions.contains(&at))
    }

    fn covers(&self, at: &Address, size: int4) -> bool {
        let Some(space) = at.get_space().map(|s| s.get_index()) else { return false };
        size > 0 && self.registers.iter().any(|&(idx, first, len)| {
            idx == space && first <= at.get_offset() && at.get_offset() - first + size as u64 <= len as u64
        })
    }
}

fn key(at: &Address) -> Option<(int4, uintb)> {
    Some((at.get_space()?.get_index(), at.get_offset()))
}

fn registers(arch: &Architecture, names: &[&str]) -> Option<Vec<(int4, uintb, int4)>> {
    names.iter().map(|name| {
        let reg = arch.translate().get_register_data(name).ok()?;
        Some((reg.space?.get_index(), reg.offset, reg.size as int4))
    }).collect()
}

/// Where `call` goes: the entry of a direct call, or the target assumed for a
/// computed one.
pub(crate) fn target<'a>(data: &'a Funcdata, call: &'a FuncCallSpecs) -> Option<&'a Address> {
    let op = data.obank().get(call.get_op())?;
    match op.code() {
        OpCode::CPUI_CALL => Some(call.get_entry_address()),
        OpCode::CPUI_CALLIND => data.kuna_loop_targets.targets.get(&key(op.get_addr())?),
        _ => None,
    }
}

/// Does a computed call with an unknown target keep the loop registers?
pub(crate) fn contract(arch: &Architecture) -> bool {
    arch.tasking_c && arch.print().out_lang() == crate::kuna_lang::OutLang::C
}

/// Are the body at `entry` and those of its direct calls read to their returns
/// without naming one of `registers`?
fn leaves_alone(arch: &mut Architecture, entry: &Address, registers: &[(int4, uintb, int4)], balanced: bool) -> bool {
    let Some(first) = key(entry).map(|(space, at)| (space, at, registers[0].1, balanced)) else { return false };
    if let Some(&kept) = arch.kuna_loopkeep_cache.get(&first) { return kept; }
    let inert = crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::stops(arch);
    let (mut seen, mut work) = (Vec::new(), vec![entry.clone()]);
    let mut kept = true;
    while let Some(at) = work.pop().filter(|_| kept) {
        if seen.contains(&at) { continue; }
        let nested = (seen.len() < MAX_BODIES && !arch.kuna_is_import_slot(&at)).then(|| {
            let _context = arch.translate().decode_context_scope();
            crate::kuna_rustabi::probe_leaves_alone(
                arch.translate(), &at, crate::kuna_rustabi::probe_user_ops(arch), &inert, balanced, registers, MAX_INSTRUCTIONS,
            )
        }).flatten();
        match nested {
            Some(calls) => work.extend(calls),
            None => kept = false,
        }
        seen.push(at);
    }
    arch.kuna_loopkeep_cache.insert(first, kept);
    kept
}

fn join(mut registers: Vec<(int4, uintb, int4)>) -> Vec<(int4, uintb, int4)> {
    registers.sort_unstable();
    registers.dedup_by(|next, last| {
        let adjacent = next.0 == last.0 && last.1 + last.2 as u64 == next.1;
        if adjacent { last.2 += next.2; }
        adjacent
    });
    registers
}

/// The known callees of `data` that leave `registers` alone.
fn keepers(arch: &mut Architecture, data: &Funcdata, registers: &[(int4, uintb, int4)], balanced: bool) -> Vec<(int4, uintb)> {
    let mut callees = Vec::new();
    for call in data.call_specs() {
        let Some(entry) = target(data, call) else { continue };
        let Some(key) = key(entry) else { continue };
        if !callees.contains(&key) && leaves_alone(arch, entry, registers, balanced) { callees.push(key); }
    }
    callees
}

/// Read the direct callees of `data` for what they do to a condition and, if it
/// jumps through `lsa`, even after flow resolved the jump, to the loop registers.
pub(crate) fn seed(arch: &mut Architecture, data: &mut Funcdata) {
    if !arch.archid.starts_with("Carmel:") { return; }
    let direct = data.kuna_loopkeep.direct;
    data.kuna_loopkeep = Kept { direct, ..Kept::default() };
    if data.num_calls() == 0 { return; }
    let Some(registers) = registers(arch, &REGISTERS) else { return };
    if let Some(mark) = self::registers(arch, &[CONDITION]) {
        data.kuna_loopkeep.conditions = keepers(arch, data, &mark, false);
    }
    let start = registers[2];
    let (mut jumps, mut open) = (direct, false);
    for id in data.obank().iter_alive() {
        let op = data.obank().get(id).unwrap();
        // Flow has made a call of a jump that it could not follow.
        if !matches!(op.code(), OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALLIND) { continue; }
        if op.get_in(0).and_then(|v| data.vbank().get(v)).is_some_and(|v| {
            (v.get_space().get_index(), v.get_offset(), v.get_size()) == start
        }) {
            jumps |= op.code() == OpCode::CPUI_BRANCHIND;
            open |= op.code() == OpCode::CPUI_CALLIND || data.find_jump_table(id).is_none();
        }
    }
    data.kuna_loopkeep.open = open;
    if !jumps { return; }
    data.kuna_loopkeep.contract = contract(arch);
    data.kuna_loopkeep.callees = keepers(arch, data, &registers, contract(arch));
    data.kuna_loopkeep.registers = join(registers);
}

/// Is a constant call target in `data` still only that of a loop's first pass?
pub(crate) fn holds_back(data: &Funcdata) -> bool {
    data.kuna_loopkeep.open && !data.kuna_loop_targets.released
}

/// Do the loop registers in `[at, at+size)` hold the same words behind `call`?
pub(crate) fn preserves(data: &Funcdata, call: &FuncCallSpecs, at: &Address, size: int4) -> bool {
    data.kuna_loopkeep.covers(at, size)
        && !call.proto().has_effect_override()
        && match target(data, call) {
            Some(entry) => data.kuna_loopkeep.by(entry),
            None => data.kuna_loopkeep.contract && !ends_loop(data, call),
        }
}

/// Is `call` the end of a block that flow could not follow, a jump through `lsa`?
fn ends_loop(data: &Funcdata, call: &FuncCallSpecs) -> bool {
    data.obank().get(call.get_op()).and_then(|op| op.get_in(0)).and_then(|v| data.vbank().get(v))
        .is_none_or(|v| data.kuna_loopkeep.covers(v.get_addr(), v.get_size()))
}

/// The value `vn` copies, or `None` past [`MAX_COPIES`]. The address of a known
/// function is a `PTRSUB` of its number from 0.
fn source(data: &Funcdata, mut vn: VarnodeId) -> Option<VarnodeId> {
    let zero = |v: VarnodeId| data.vbank().get(v).is_some_and(|n| n.is_constant() && n.get_offset() == 0);
    for _ in 0..=MAX_COPIES {
        let Some(op) = data.vbank().get(vn)?.get_def().and_then(|d| data.obank().get(d)) else { return Some(vn) };
        vn = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => op.get_in(0)?,
            OpCode::CPUI_PTRSUB if op.get_in(0).is_some_and(zero) => op.get_in(1)?,
            _ => return Some(vn),
        };
    }
    None
}

/// Where every call left in `data` goes, and whether one goes through `start`,
/// the open jump of a block.
fn sites(data: &Funcdata, start: (int4, uintb, int4)) -> (Sites, bool) {
    let (mut found, mut open) = (Sites::new(), false);
    for id in data.obank().iter_alive() {
        let Some(op) = data.obank().get(id) else { continue };
        let to = match op.code() {
            OpCode::CPUI_CALL => data.get_call_specs_index(id).map(|i| data.get_call_specs(i).get_entry_address().clone()),
            OpCode::CPUI_CALLIND => op.get_in(0).and_then(|vn| source(data, vn)).and_then(|vn| data.vbank().get(vn)).and_then(|v| {
                open |= (v.get_space().get_index(), v.get_offset(), v.get_size()) == start;
                let code = data.get_address().get_space().filter(|_| v.is_constant())?;
                // A code pointer holds a word address.
                let at = kuna_base::space::AddrSpace::address_to_byte(v.get_offset(), code.get_word_size());
                Some(Address::new(code.clone(), at))
            }),
            _ => continue,
        };
        if let Some(site) = key(op.get_addr()) { found.entry(site).or_default().push(to); }
    }
    (found, open)
}

/// Is every assumed call still in the function, and does each of its copies go
/// to the assumed target?
fn holds(assumed: &BTreeMap<(int4, uintb), Address>, found: &Sites) -> bool {
    assumed.iter().all(|(site, to)| found.get(site).is_some_and(|all| all.iter().all(|at| at.as_ref() == Some(to))))
}

/// Compare the finished `data` with what was assumed for it. True asks for the
/// function to be followed again: an assumed call does not hold ([`holds`]), or a
/// block still has an open jump and, if `more` passes are allowed, a computed call
/// in the function has a constant target that leaves the loop alone or in known states.
pub(crate) fn settle(arch: &mut Architecture, data: &mut Funcdata, more: bool) -> bool {
    if !arch.archid.starts_with("Carmel:") || data.kuna_loop_targets.withdrawn { return false; }
    let Some(registers) = registers(arch, &REGISTERS) else { return false };
    let (found, open) = sites(data, registers[2]);
    if !holds(&data.kuna_loop_targets.targets, &found) {
        data.kuna_loop_targets = Assumed { withdrawn: true, ..Assumed::default() };
        return true;
    }
    // No loop may close anymore around a call that got its name from an open one.
    if !open || !more || data.kuna_loop_targets.released { return false; }
    let mut added = BTreeMap::new();
    let mut named = Vec::new();
    for (site, all) in found {
        // Direct calls were asked about before. They need no assumption.
        let Some(Some(to)) = all.first().filter(|to| all.iter().all(|at| at == *to)) else { continue };
        if !computed(data, site) { continue; }
        if !data.kuna_loop_targets.targets.contains_key(&site)
            && (leaves_alone(arch, to, &registers, contract(arch)) || crate::decompile_drive::has_known_exits(arch, to))
        {
            added.insert(site, to.clone());
        } else if let (Some((_, entry, _)), Some(code)) = (data.get_arch().query_function(to), to.get_space()) {
            named.push((Address::new(code.clone(), site.1), entry));
        }
    }
    if added.is_empty() {
        // `ActionDeindirect` can convert a call without another pass, and then
        // nothing is known of what the callee leaves pending.
        data.kuna_loop_targets.released = !named.is_empty();
        for (site, entry) in named { data.get_override_mut().insert_indirect_override(site, entry); }
        return data.kuna_loop_targets.released;
    }
    data.kuna_loop_targets.targets.extend(added);
    true
}

/// Are all the calls at `site` computed?
fn computed(data: &Funcdata, site: (int4, uintb)) -> bool {
    data.obank().iter_alive().filter_map(|id| data.obank().get(id))
        .filter(|op| key(op.get_addr()) == Some(site))
        .all(|op| op.code() != OpCode::CPUI_CALL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2_lift::kuna_returnbranch::tests::{emit, function};

    #[test]
    fn a_gap_between_two_registers_is_not_covered() {
        assert_eq!(join(vec![(1, 8, 3), (1, 4, 2), (1, 6, 2), (2, 11, 1)]), [(1, 4, 7), (2, 11, 1)]);
        assert_eq!(join(vec![(1, 8, 3), (1, 4, 2)]), [(1, 4, 2), (1, 8, 3)]);
    }

    #[test]
    fn an_assumed_call_has_to_be_there_with_that_target_only() {
        let fd = function();
        let code = fd.get_address().get_space().unwrap().clone();
        let at = |offset| Address::new(code.clone(), offset);
        let assumed = BTreeMap::from([((2, 0x10), at(0x100)), ((2, 0x20), at(0x200))]);
        let holds = |calls: Vec<(u64, Vec<Option<Address>>)>| {
            super::holds(&assumed, &calls.into_iter().map(|(site, to)| ((2, site), to)).collect())
        };
        let other = || (0x20, vec![Some(at(0x200))]);
        assert!(holds(vec![(0x10, vec![Some(at(0x100)); 2]), other()]));
        assert!(!holds(vec![other()]), "gone");
        assert!(!holds(vec![(0x10, vec![Some(at(0x104))]), other()]), "elsewhere");
        assert!(!holds(vec![(0x10, vec![None]), other()]), "unknown");
        assert!(!holds(vec![(0x10, vec![Some(at(0x100)), None]), other()]), "one of two copies");
    }

    #[test]
    fn a_callee_with_known_exits_preserves_nothing() {
        // Only `leaves_alone` puts a callee in `callees`. An assumed target alone, which
        // may have changed every loop register in a known way, is not one.
        let fd = function();
        let code = fd.get_address().get_space().unwrap().clone();
        let at = |offset| Address::new(code.clone(), offset);
        let kept = Kept { registers: vec![(2, 0x10, 4)], callees: vec![key(&at(0x100)).unwrap()], ..Kept::default() };
        assert!(kept.by(&at(0x100)));
        assert!(!kept.by(&at(0x200)), "a computed call that goes elsewhere");
        assert!(!Kept::default().by(&at(0x200)));
    }

    #[test]
    fn a_target_is_read_through_a_bounded_number_of_copies() {
        for (copies, known) in [(1, true), (MAX_COPIES, true), (MAX_COPIES + 1, false)] {
            let mut fd = function();
            let mut vn = fd.new_constant(8, 0x2000);
            for _ in 0..copies {
                let op = emit(&mut fd, 0x1000, OpCode::CPUI_COPY, Some((0x100, 8)), &[(true, 0, 8)]);
                fd.op_set_input(op, vn, 0).unwrap();
                vn = fd.obank().get(op).unwrap().get_out().unwrap();
            }
            assert_eq!(source(&fd, vn).is_some_and(|v| fd.vbank().get(v).unwrap().is_constant()), known, "{copies}");
        }
        let mut fd = function();
        let op = emit(&mut fd, 0x1000, OpCode::CPUI_COPY, Some((0x100, 8)), &[(true, 0, 8)]);
        let own = fd.obank().get(op).unwrap().get_out().unwrap();
        fd.op_set_input(op, own, 0).unwrap();
        assert_eq!(source(&fd, own), None, "a copy of itself");
        for (base, known) in [(0, true), (4, false)] {
            let mut fd = function();
            let op = emit(&mut fd, 0x1000, OpCode::CPUI_PTRSUB, Some((0x100, 8)), &[(true, base, 8), (true, 0x2000, 8)]);
            let out = fd.obank().get(op).unwrap().get_out().unwrap();
            assert_eq!(source(&fd, out) != Some(out), known, "from {base}");
        }
    }
}
