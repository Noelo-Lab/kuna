//! Register values a caller states for the entry of one function, or with `*`
//! of every function (`--assert 'entry-register <func> <register> <value>'`).
//!
//! They join the tracked values of that entry in the handle its own decompile
//! reads, and nowhere else: the context database, which the analyses of other
//! functions read too, never holds them. A nested drive that recovers a callee's
//! contract for its caller is built with those stated for every function, which
//! hold for the caller's calls as well, and without those stated for the callee
//! alone.

use kuna_base::address::{calc_mask, Address};
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::globalcontext::{tracked_value, TrackedContext, TrackedSet};

use crate::architecture::Architecture;
use crate::context::OpId;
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
    match arch.stated_entry_registers.get(entry) {
        Some(stated) if own => merge(&mut values, stated),
        Some(stated) => leave_out(&mut values, stated),
        None => {}
    }
    values
}

/// Drop the values that share a byte with one of `stated`.
pub fn leave_out(values: &mut TrackedSet, stated: &[TrackedContext]) {
    values.retain(|value| !stated.iter().any(|own| overlaps(&own.loc, &value.loc)));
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
