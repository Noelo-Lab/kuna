//! Register values a caller states for the entry of one function, or with `*`
//! of every function (`--assert 'entry-register <func> <register> <value>'`).
//!
//! They join the tracked values of that entry in the handle its own decompile
//! reads, and nowhere else: the context database, which the analyses of other
//! functions read too, never holds them. A nested drive that recovers a callee's
//! contract for its caller is built with those stated for every function, which
//! hold for the caller's calls as well, and without those stated for the callee
//! alone.
//!
//! A register with a stated value keeps a constant across a call if nothing that the
//! call runs writes it: the callee is a local body, read whole with the direct calls it
//! makes ([`seed`], [`crosses`]). The INDIRECT at the call stays, because the callee
//! may read the register and so needs what this function wrote there. What reads the
//! register behind the call gets the constant ([`RuleEntryAcrossCall`]).

use kuna_base::address::{calc_mask, Address};
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::globalcontext::{tracked_value, TrackedContext, TrackedSet};

use crate::architecture::Architecture;
use crate::action::{ActionGroupList, Rule};
use crate::context::{OpId, VarnodeId};
use crate::fspec::{Containment, FuncCallSpecs};
use crate::funcdata::Funcdata;

fn end(loc: &VarnodeData) -> u64 {
    loc.offset.saturating_add(u64::from(loc.size))
}

fn same_space(a: &VarnodeData, b: &VarnodeData) -> bool {
    matches!((&a.space, &b.space), (Some(a), Some(b)) if a.get_index() == b.get_index())
}

pub fn overlaps(a: &VarnodeData, b: &VarnodeData) -> bool {
    same_space(a, b) && a.offset < end(b) && b.offset < end(a)
}

fn contains(outer: &VarnodeData, inner: &VarnodeData) -> bool {
    same_space(outer, inner) && outer.offset <= inner.offset && end(inner) <= end(outer)
}

/// The bits of `loc`'s value that its bytes `[from, to)` hold: how far above
/// bit 0 they start, and their mask there.
fn bits(loc: &VarnodeData, from: u64, to: u64) -> (u64, u64) {
    let big = loc.space.as_ref().is_some_and(|space| space.is_big_endian());
    let shift = 8 * if big { end(loc) - to } else { from - loc.offset };
    (shift, calc_mask((to - from) as int4))
}

/// Give `track` the `stated` values, over what the specification or the loader
/// says of the same bytes. They go first: a lookup answers with the first
/// entry that holds the storage, and `ActionConstbase` puts the first entry's
/// COPY last.
pub fn merge(track: &mut TrackedSet, stated: &[TrackedContext]) {
    for value in stated {
        track.retain(|old| !contains(&value.loc, &old.loc));
        for old in track.iter_mut().filter(|old| old.loc.size <= 8 && overlaps(&old.loc, &value.loc)) {
            let (from, to) = (old.loc.offset.max(value.loc.offset), end(&old.loc).min(end(&value.loc)));
            let (source, mask) = bits(&value.loc, from, to);
            let (target, _) = bits(&old.loc, from, to);
            old.val = (old.val & !(mask << target)) | ((value.val >> source & mask) << target);
        }
    }
    track.splice(0..0, stated.iter().cloned());
}

/// The values stated for `entry`, those for every function included. A value
/// stated for this function alone replaces what is stated of its bytes for
/// every function; without `own`, those bytes have no stated value.
pub fn at_entry(arch: &Architecture, entry: &Address, own: bool) -> TrackedSet {
    let mut values = arch.assumed_entry_registers.clone();
    if let Some(refuted) = arch.refuted_entry_registers.as_ref().and_then(|all| all.get(entry)) {
        leave_out(&mut values, refuted);
    }
    match arch.stated_entry_registers.get(entry) {
        Some(stated) if own => merge(&mut values, stated),
        Some(stated) => leave_out(&mut values, stated),
        None => {}
    }
    values
}

/// Note where a value stated for every function is false: `passed` has the values that the
/// known callers of a function pass in the register at `loc`.
pub(crate) fn refute<'a>(arch: &mut Architecture, loc: &VarnodeData, passed: impl Iterator<Item = (Address, &'a [u64])>) {
    let refuted = arch.refuted_entry_registers.get_or_insert_with(Default::default);
    let Some(stated) = arch.assumed_entry_registers.iter().find(|value| value.loc == *loc) else { return };
    for (entry, values) in passed {
        for &val in values.iter().filter(|&&val| val != stated.val) {
            refuted.entry(entry.clone()).or_default().push(TrackedContext { loc: loc.clone(), val });
        }
    }
}

/// Drop the values that share a byte with one of `stated`.
pub fn leave_out(values: &mut TrackedSet, stated: &[TrackedContext]) {
    values.retain(|value| !stated.iter().any(|own| overlaps(&own.loc, &value.loc)));
}

type Range = (int4, u64, int4);

fn range(loc: &VarnodeData) -> Option<Range> {
    let space = loc.space.as_ref().filter(|space| space.get_type() == spacetype::IPTR_PROCESSOR)?;
    Some((space.get_index(), loc.offset, loc.size as int4))
}

fn local_callee(call: &FuncCallSpecs) -> Option<&Address> {
    let entry = call.get_entry_address();
    (!entry.is_invalid() && call.plt_stub().is_none() && !call.proto().has_effect_override()).then_some(entry)
}

/// Read what the direct calls of `data` write of the registers whose entry
/// value is stated for it.
pub(crate) fn seed(arch: &mut Architecture, data: &mut Funcdata) {
    let stated: Vec<Range> = data.get_arch().entry_registers.iter().filter_map(|value| range(&value.loc)).collect();
    if stated.is_empty() {
        return;
    }
    let mut callees: Vec<Address> = (0..data.num_calls())
        .filter_map(|i| local_callee(data.get_call_specs(i)).cloned())
        .collect();
    callees.sort_unstable();
    callees.dedup();
    let userops = crate::kuna_rustabi::ProbeUserOps {
        inert: crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::stop_ids(arch),
        ..crate::kuna_rustabi::probe_user_ops(arch)
    };
    for callee in callees {
        let Some(space) = callee.get_space().map(|space| space.get_index()) else { continue };
        for &register in &stated {
            let tree = crate::p4_calls::kuna_callkeep::read_register_tree(arch, &callee, userops, register);
            data.kuna_set_argkeep_tree((space, callee.get_offset(), register), tree);
        }
    }
}

/// Is `[addr, addr + size)` in a register whose entry value is stated, which
/// nothing that `call` runs writes? The register a call returns its result in is
/// not asked about.
pub(crate) fn crosses(data: &Funcdata, call: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let loc = VarnodeData { space: addr.get_space().cloned(), offset: addr.get_offset(), size: size as u32 };
    let Some(register) = data.get_arch().entry_registers.iter()
        .find(|stated| contains(&stated.loc, &loc))
        .and_then(|stated| range(&stated.loc))
    else {
        return false;
    };
    let Some(callee) = local_callee(call) else { return false };
    let Some(space) = callee.get_space() else { return false };
    call.proto().characterize_as_output(addr, size) == Containment::NoContainment
        && data.kuna_argkeep_tree(&(space.get_index(), callee.get_offset(), register))
            .is_some_and(|tree| tree.proves_untouched_for(crate::kuna_rustabi::call_model(call.proto()), addr, size))
}

/// Give the readers of a stated register behind a call the constant that it had
/// before, if the call leaves it alone.
pub struct RuleEntryAcrossCall {
    group: &'static str,
}

impl RuleEntryAcrossCall {
    pub fn new(group: &'static str) -> Self {
        RuleEntryAcrossCall { group }
    }
}

/// Values followed back from one read.
const MAX_FOLLOWED: usize = 256;

/// The one constant that `vn` is on every path, where one of them crosses a call.
fn constant_across(data: &Funcdata, vn: VarnodeId) -> Option<uintb> {
    let (mut value, mut crossed) = (None, false);
    let mut seen = vec![vn];
    let mut next = 0;
    while let Some(&at) = seen.get(next) {
        next += 1;
        let node = data.vbank().get(at)?;
        if node.is_constant() {
            if value.is_some_and(|known| known != node.get_offset()) {
                return None;
            }
            value = Some(node.get_offset());
            continue;
        }
        let def = data.obank().get(node.get_def()?)?;
        let inputs = match def.code() {
            OpCode::CPUI_COPY => 1,
            OpCode::CPUI_MULTIEQUAL => def.num_input(),
            OpCode::CPUI_INDIRECT if !def.is_indirect_creation() => {
                let call = data.vbank().get(def.get_in(1)?).filter(|v| v.get_space().get_type() == spacetype::IPTR_IOP)?;
                let call = OpId::from(slotmap::KeyData::from_ffi(call.get_offset()));
                let spec = data.get_call_specs(data.get_call_specs_index(call)?);
                if !crosses(data, spec, node.get_addr(), node.get_size()) {
                    return None;
                }
                crossed = true;
                1
            }
            _ => return None,
        };
        for input in (0..inputs).filter_map(|slot| def.get_in(slot)) {
            if !seen.contains(&input) {
                if seen.len() >= MAX_FOLLOWED {
                    return None;
                }
                seen.push(input);
            }
        }
    }
    value.filter(|_| crossed)
}

impl Rule for RuleEntryAcrossCall {
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INDIRECT, OpCode::CPUI_MULTIEQUAL]
    }

    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        grouplist.contains(self.group).then(|| Box::new(RuleEntryAcrossCall { group: self.group }) as Box<dyn Rule>)
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if data.get_arch().entry_registers.is_empty() {
            return 0;
        }
        let Some(out) = data.obank().get(op).and_then(|op| op.get_out()) else { return 0 };
        let Some(node) = data.vbank().get(out) else { return 0 };
        let size = node.get_size();
        let storage = |node: &crate::varnode::Varnode| VarnodeData {
            space: node.get_addr().get_space().cloned(),
            offset: node.get_addr().get_offset(),
            size: node.get_size() as u32,
        };
        let stated = |loc: &VarnodeData| data.get_arch().entry_registers.iter().any(|value| overlaps(&value.loc, loc));
        if !stated(&storage(node)) {
            return 0;
        }
        // A copy into the register itself is what it holds at the return, not a read.
        let readers: Vec<OpId> = node.descend_iter()
            .filter(|&reader| data.obank().get(reader).is_some_and(|op| {
                !op.is_marker() && !op.is_return_copy()
                    && !(op.code() == OpCode::CPUI_COPY
                        && op.get_out().and_then(|vn| data.vbank().get(vn)).is_some_and(|vn| stated(&storage(vn))))
            }))
            .collect();
        if readers.is_empty() {
            return 0;
        }
        let Some(value) = constant_across(data, out) else { return 0 };
        for reader in readers {
            let slots = data.obank().get(reader).map_or(0, |op| op.num_input());
            for slot in 0..slots {
                if data.obank().get(reader).and_then(|op| op.get_in(slot)) == Some(out) {
                    let constant = data.new_constant(size, value);
                    data.op_set_input(reader, constant, slot).expect("a reader of the register");
                }
            }
        }
        1
    }
}

/// Is `loc` the register `data` returns through, its value stated, while `data`
/// is the copy that recovers where a jump goes? A jump through that register is
/// the function's return whatever address it holds, and is known by the incoming
/// register it reads, so that copy keeps it as an input.
pub(crate) fn returned_through(data: &Funcdata, loc: &VarnodeData) -> bool {
    let arch = data.get_arch();
    data.is_jumptable_recovery_on()
        && arch.indirect_return_addr.as_ref().is_some_and(|held| {
            overlaps(held, loc) && arch.entry_registers.iter().any(|stated| overlaps(held, &stated.loc))
        })
}

/// Mark `op`, the COPY `ActionConstbase` makes for `loc`, if its value was stated.
pub(crate) fn mark(data: &mut Funcdata, op: OpId, loc: &VarnodeData) {
    if data.get_arch().entry_registers.iter().any(|stated| stated.loc == *loc) {
        data.kuna_entry_values.push(op);
    }
}

/// Is `op` the COPY that stands for a stated entry value, into storage the
/// function shares with the rest of the program? The storage holds that value
/// already, so the C has no assignment to make. An instruction's own write of
/// the same value is not marked, and prints.
pub(crate) fn restates_shared_storage(data: &Funcdata, op: OpId) -> bool {
    let Some(operation) = data.obank().get(op) else { return false };
    if operation.code() != OpCode::CPUI_COPY || !data.kuna_entry_values.contains(&op) {
        return false;
    }
    let node = |vn: Option<_>| vn.and_then(|vn| data.vbank().get(vn));
    let (Some(value), Some(out)) = (node(operation.get_in(0)), node(operation.get_out())) else { return false };
    let loc = VarnodeData {
        space: out.get_addr().get_space().cloned(),
        offset: out.get_addr().get_offset(),
        size: out.get_size() as u32,
    };
    let stated = &data.get_arch().entry_registers;
    value.is_constant()
        && out.is_persist()
        && stated.iter().any(|entry| contains(&entry.loc, &loc))
        && tracked_value(stated, &loc) == value.get_offset()
}

/// Whether `value` fits in the bytes of `loc`.
pub fn fits(loc: &VarnodeData, value: uintb) -> bool {
    value & !calc_mask(loc.size as int4) == 0
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use kuna_base::space::{addrspace_flags, spacetype, AddrSpace};

    use super::*;

    fn space(big: bool) -> Rc<AddrSpace> {
        Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", big, 4, 1, 1, addrspace_flags::hasphysical, 0, 0))
    }

    fn at(space: &Rc<AddrSpace>, offset: u64, size: u32, val: u64) -> TrackedContext {
        TrackedContext { loc: VarnodeData { space: Some(Rc::clone(space)), offset, size }, val }
    }

    fn values(track: &TrackedSet) -> Vec<(u64, u32, u64)> {
        track.iter().map(|t| (t.loc.offset, t.loc.size, t.val)).collect()
    }

    #[test]
    fn a_stated_value_replaces_a_default_of_the_same_register() {
        let space = space(false);
        let mut track = vec![at(&space, 0x20, 1, 0), at(&space, 0x40, 8, 7)];
        merge(&mut track, &[at(&space, 0x20, 1, 1)]);
        assert_eq!(values(&track), [(0x20, 1, 1), (0x40, 8, 7)]);
    }

    #[test]
    fn a_stated_part_changes_only_its_bytes_of_a_wider_default() {
        for (big, whole) in [(false, 0x1122_3344_aabb_ccdd), (true, 0xaabb_ccdd_5566_7788)] {
            let space = space(big);
            let mut track = vec![at(&space, 0, 8, 0x1122_3344_5566_7788)];
            merge(&mut track, &[at(&space, 0, 4, 0xaabb_ccdd)]);
            assert_eq!(values(&track), [(0, 4, 0xaabb_ccdd), (0, 8, whole)]);
        }
    }

    /// Bytes 2 and 3 are in both; each keeps its other two. The bytes at 0 to 5
    /// are 11 22 cc dd ee ff once the value is stated.
    #[test]
    fn a_stated_value_changes_the_bytes_it_shares_with_a_default_on_either_side() {
        for (big, low, value, high) in [
            (false, 0xddcc_2211, 0xffee_ddcc, 0x8877_ffee),
            (true, 0x1122_ccdd, 0xccdd_eeff, 0xeeff_7788),
        ] {
            let space = space(big);
            let (before, after) = if big { (0x1122_3344, 0x5566_7788) } else { (0x4433_2211, 0x8877_6655) };
            let mut track = vec![at(&space, 0, 4, before), at(&space, 4, 4, after)];
            merge(&mut track, &[at(&space, 2, 4, value)]);
            assert_eq!(values(&track), [(2, 4, value), (0, 4, low), (4, 4, high)]);
        }
    }

    #[test]
    fn a_stated_register_replaces_the_defaults_of_its_parts() {
        let space = space(false);
        let mut track = vec![at(&space, 4, 4, 9), at(&space, 8, 4, 3)];
        merge(&mut track, &[at(&space, 0, 8, u64::MAX)]);
        assert_eq!(values(&track), [(0, 8, u64::MAX), (8, 4, 3)]);
    }
}
