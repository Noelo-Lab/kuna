//! Keep indexed stack writes between a stack slot's write and its later reads:
//! every recorded indexed byte STORE guards a constant-initialized slot, and an
//! indexed STORE of any width guards a written slot inside the array it may write.

use kuna_base::address::Address;
use kuna_base::types::{int4, uintm};
use std::rc::Rc;

use crate::p6_variables::kuna_storereach::{has_one_window, store_walk, PointerWalk, StoreWalks};

pub(super) fn enabled(
    fd: &crate::funcdata::Funcdata,
    addr: &Address,
    writes: &[crate::context::VarnodeId],
) -> bool {
    fd.stack_store_guard()
        && addr
            .get_space()
            .zip(fd.get_arch().manage().get_stack_space())
            .is_some_and(|(space, stack)| Rc::ptr_eq(space, stack))
        && writes.iter().any(|&vn| constant_write(fd, vn))
}

/// Does a recorded byte store into `spc`, or another stack access, have a
/// pointer that does not resolve to stack offsets? The layout cannot keep such
/// a frame's guarded slots in one local, so the frame is not guarded.
pub(super) fn frame_unresolved(
    fd: &crate::funcdata::Funcdata,
    spc: &Rc<kuna_base::space::AddrSpace>,
    store_guard: &[super::heritage::LoadGuard],
) -> bool {
    use kuna_num::opcodes::OpCode;
    let stores: Vec<crate::context::OpId> = store_guard
        .iter()
        .filter(|guard| Rc::ptr_eq(&guard.spc, spc))
        .map(|guard| guard.op)
        .filter(|&op| {
            fd.obank().get(op).is_some_and(|o| {
                o.code() == OpCode::CPUI_STORE
                    && !o.is_dead()
                    && o.get_in(2).and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.get_size() == 1)
            })
        })
        .collect();
    !stores.is_empty() && crate::p6_variables::kuna_storereach::frame_unresolved(fd, spc, &stores)
}

/// Must a read of the stack range at `addr` see the indexed stack STOREs before it? Yes in
/// the function's own frame, also where only a callee or such a STORE writes the range. A
/// range above it (a stack parameter) must have a write that is not an INDIRECT or
/// MULTIEQUAL, and so must every range once no layout held the whole guard.
pub(super) fn indexed_enabled(
    fd: &crate::funcdata::Funcdata,
    addr: &Address,
    writes: &[crate::context::VarnodeId],
) -> bool {
    use kuna_num::opcodes::OpCode;
    let stack = fd.get_arch().manage().get_stack_space();
    if !stack.is_some_and(|stack| addr.get_space().is_some_and(|space| Rc::ptr_eq(space, stack))) {
        return false;
    }
    let every = fd.guards_every_slot() && in_own_frame(addr);
    let named = writes.iter().any(|&vn| {
        fd.vbank()
            .get(vn)
            .and_then(|v| v.get_def())
            .and_then(|d| fd.obank().get(d))
            .is_some_and(|d| !matches!(d.code(), OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL))
    });
    if named && every {
        fd.note_named_slot(addr.get_offset());
    }
    fd.stack_store_guard() && (every || named)
}

/// Does the stack address `addr` lie in the function's own frame, not above it where the
/// caller's arguments are?
fn in_own_frame(addr: &Address) -> bool {
    addr.get_space().is_some_and(|stack| {
        let from_entry = kuna_base::address::sign_extend(addr.get_offset() as i64, stack.get_addr_size() as i32 * 8 - 1);
        (from_entry < 0) == stack.stack_grows_negative()
    })
}

/// The element count an unbounded STORE window keeps when the whole window
/// spoiled the final layout (the drive's second try).
const NARROW_ELEMENTS: u128 = 4;

/// The element count an unbounded STORE window keeps at most: a slot further
/// from the index's base is left as the four-element window leaves it.
const WIDE_ELEMENTS: u128 = 16;

/// Per indexed STORE, computed once before a heritage pass renames and once after
/// (`y[k] = c;` with `k` in the frame, `-O0`, has its bound only then): the bytes
/// `[lo, last]` it may write by its pointer's own bound (`kuna_storereach.rs
/// (store_window)`), and the stack slots its pointer reads (`index_slots`).
pub(super) type StoreBounds = std::collections::HashMap<crate::context::OpId, StoreReach>;

#[derive(Clone, Debug, Default)]
pub(super) struct StoreReach {
    bound: Option<(u64, u64)>,
    /// Where the pointer starts and by what it moves, where every start is known. Only
    /// asked for once the analysis without it has given a guard up.
    walk: Option<PointerWalk>,
    /// Every address of a pointer that is a choice of fixed ones, with no index or step.
    fixed: Option<PointerWalk>,
    slots: Vec<u64>,
}

fn store_bound<'a>(
    fd: &crate::funcdata::Funcdata,
    guard: &super::heritage::LoadGuard,
    bounds: &'a mut StoreBounds,
) -> &'a StoreReach {
    bounds.entry(guard.op).or_insert_with(|| {
        let walked = fd.find_spacebase_input(&guard.spc).and_then(|base| store_walk(fd, guard.op, base, &guard.spc));
        let follow = fd.stack_store_walks() != StoreWalks::Off;
        StoreReach {
            fixed: walked.clone().filter(|walk| walk.stride == 0),
            bound: crate::p6_variables::kuna_storereach::store_window(fd, guard.op, &guard.spc)
                .or_else(|| crate::kuna_repstring::rep_store_window(fd, guard.op)),
            walk: walked.filter(|_| follow),
            slots: index_slots(fd, guard.op, &guard.spc),
        }
    })
}

/// The offsets of the `spc` slots whose values the STORE's pointer is computed
/// from (an unoptimized loop counter `a[i]`). The array the pointer indexes
/// does not hold them, so an unbounded window ends below the first one above
/// its start.
fn index_slots(
    fd: &crate::funcdata::Funcdata,
    store: crate::context::OpId,
    spc: &Rc<kuna_base::space::AddrSpace>,
) -> Vec<u64> {
    use kuna_num::opcodes::OpCode;
    let Some(ptr) = fd.obank().get(store).and_then(|op| op.get_in(1)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![(ptr, 0u32)];
    while let Some((vn, depth)) = work.pop() {
        if depth > 8 || !seen.insert(vn) {
            continue;
        }
        let Some(v) = fd.vbank().get(vn) else { continue };
        if Rc::ptr_eq(v.get_space(), spc) {
            out.push(v.get_offset());
            continue;
        }
        let Some(def) = v.get_def().and_then(|d| fd.obank().get(d)) else { continue };
        if !matches!(
            def.code(),
            OpCode::CPUI_COPY
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_INT_MULT
                | OpCode::CPUI_INT_LEFT
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_SUBPIECE
                | OpCode::CPUI_PTRADD
                | OpCode::CPUI_PTRSUB
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_LOAD
        ) {
            continue;
        }
        if def.code() == OpCode::CPUI_LOAD {
            // A load through a stack pointer reads the slot it resolves to.
            if let Some(slot) = def.get_in(1).and_then(|p| stack_constant(fd, p, spc)) {
                out.push(slot);
            }
            continue;
        }
        for i in 0..def.num_input() {
            if let Some(input) = def.get_in(i) {
                work.push((input, depth + 1));
            }
        }
    }
    out
}

/// A pointer that is one constant stack address (`PTRSUB(sp, c)` or `sp + c`
/// on the stack base), as a `spc` offset.
fn stack_constant(
    fd: &crate::funcdata::Funcdata,
    ptr: crate::context::VarnodeId,
    spc: &Rc<kuna_base::space::AddrSpace>,
) -> Option<u64> {
    use kuna_num::opcodes::OpCode;
    let def = fd.vbank().get(ptr)?.get_def().and_then(|d| fd.obank().get(d))?;
    if !matches!(def.code(), OpCode::CPUI_PTRSUB | OpCode::CPUI_INT_ADD) {
        return None;
    }
    let off = fd.vbank().get(def.get_in(1)?)?;
    (off.is_constant() && fd.find_spacebase_input(spc) == def.get_in(0)).then(|| off.get_offset())
}

/// Can this STORE overlap `[lo, lo + size)`? Unanalyzed guards may write
/// anywhere; locked ranges and independently bounded pointers retain their
/// inferred window. Otherwise the index is unbounded: cover the inferred window
/// from the greater of the pointer base and inferred minimum (a range entirely
/// before the base keeps its own start), up to sixteen elements: a slot past
/// four elements may be the same array's element, so cutting the window there
/// would let a later read see the value stored before the indexed store.
/// `narrow` keeps four elements of it, for a function whose layout the whole
/// window spoiled. The whole window ends below the first of `slots`, the stack
/// slots the pointer's index is read from, above its start, but keeps at least
/// the four elements.
/// A bound that passes the entry stack pointer goes on at offset 0 of the space.
pub(super) fn window_overlaps(
    guard: &super::heritage::LoadGuard,
    store_size: int4,
    bound: Option<(u64, u64)>,
    lo: u64,
    size: int4,
    narrow: bool,
    slots: &[u64],
) -> bool {
    if let Some((b_lo, b_last)) = bound.filter(|(b_lo, b_last)| b_last < b_lo) {
        return [(b_lo, u64::MAX), (0, b_last)]
            .into_iter()
            .any(|part| window_overlaps(guard, store_size, Some(part), lo, size, narrow, slots));
    }
    let width = store_size.max(1) as u128;
    let min = guard.minimum_offset as u128;
    let window_last = last_pointer(guard) as u128 + width - 1;
    let (first, last) = match (guard.analysis_state, bound) {
        (0, _) => (0, u128::MAX),
        (2, _) | (_, Some(_)) => (min, window_last),
        _ => {
            let base = guard.pointer_base as u128;
            let start = if base <= window_last {
                min.max(base)
            } else {
                min
            };
            let narrow_last = window_last.min(start + NARROW_ELEMENTS * width - 1);
            if narrow {
                (start, narrow_last)
            } else {
                // An index read from an element (`a[a[2]]`) is no bound, so
                // the cut never keeps less than the four-element window.
                let wide_last = window_last.min(start + WIDE_ELEMENTS * width - 1);
                let last = slots
                    .iter()
                    .map(|&s| s as u128)
                    .filter(|&s| s > start)
                    .min()
                    .map_or(wide_last, |s| wide_last.min(s - 1))
                    .max(narrow_last);
                (start, last)
            }
        }
    };
    let (first, last) = match bound {
        Some((b_lo, b_last)) => (first.max(b_lo as u128), last.min(b_last as u128)),
        None => (first, last),
    };
    (lo as u128) <= last && first < lo as u128 + size.max(1) as u128
}

/// The highest pointer in the range of `guard`. A range of more than two pointers ends a whole
/// step after its last one (`LoadGuard::finalize_range`), and the store's width counts from
/// that one: `int v[15]` from its first to its last element is 60 bytes, not 63.
fn last_pointer(guard: &super::heritage::LoadGuard) -> u64 {
    let length = guard.maximum_offset.wrapping_sub(guard.minimum_offset).wrapping_add(1);
    match u64::from(guard.step.unsigned_abs()) {
        step @ 2.. if guard.analysis_state == 2 && length % step == 0 && length / step > 2 => {
            guard.maximum_offset - (step - 1)
        }
        _ => guard.maximum_offset,
    }
}

/// [`window_overlaps`] for each address the guarded STORE's pointer may start at.
fn reaches(
    guard: &super::heritage::LoadGuard,
    store_size: int4,
    reach: &StoreReach,
    lo: u64,
    size: int4,
    narrow: bool,
) -> bool {
    let (bound, slots) = (reach.bound, reach.slots.as_slice());
    // A range over a choice of addresses holds the slots between them, or starts above one.
    if let Some(fixed) = reach.fixed.as_ref().filter(|_| guard.analysis_state != 0) {
        return fixed.touches(store_size, signed_offset(&guard.spc, lo), size);
    }
    // The guard's own base is the address on the one path discovery took. For a pointer
    // that moves by a choice of steps that may be `start + 1`, or 0 where it came through
    // `sp + i`. And the value sets may call a range final that ends after two steps of a
    // loop. The walk knows every start, and the stride: each start opens a window.
    let at = signed_offset(&guard.spc, lo);
    let walk = reach.walk.as_ref().filter(|_| guard.analysis_state != 0);
    match walk {
        Some(walk) => {
            let elements = if narrow { NARROW_ELEMENTS } else { WIDE_ELEMENTS };
            walk.may_write(store_size, at, size, elements as i64)
                && bound.is_none_or(|(first, last)| {
                    signed_offset(&guard.spc, first) < at + size.max(1) as i64 && at <= signed_offset(&guard.spc, last)
                })
        }
        None => window_overlaps(guard, store_size, bound, lo, size, narrow, slots),
    }
}

/// [`reaches`] under this function's window, noting on the function a slot only the whole
/// window reaches.
fn overlaps(
    fd: &crate::funcdata::Funcdata,
    guard: &super::heritage::LoadGuard,
    store_size: int4,
    reach: &StoreReach,
    lo: u64,
    size: int4,
) -> bool {
    let within = |narrow: bool| reaches(guard, store_size, reach, lo, size, narrow);
    let narrow = fd.stack_store_guard_narrow();
    if !within(narrow) {
        return false;
    }
    if !narrow && !within(true) {
        fd.note_stack_store_guard_widened();
    }
    true
}

/// The bytes the guarded STORE writes, while it is still live.
fn store_size(fd: &crate::funcdata::Funcdata, guard: &super::heritage::LoadGuard) -> Option<int4> {
    use kuna_num::opcodes::OpCode;
    let store = fd.obank().get(guard.op).filter(|op| !op.is_dead() && op.code() == OpCode::CPUI_STORE)?;
    Some(fd.vbank().get(store.get_in(2)?)?.get_size())
}

/// The live indexed stack STOREs into `spc` (any width) that may write
/// `[addr, addr + size)`, other than those in `skip` and those through
/// dynamically allocated stack.
pub(super) fn indexed_stores(
    fd: &crate::funcdata::Funcdata,
    store_guard: &[super::heritage::LoadGuard],
    bounds: &mut StoreBounds,
    addr: &Address,
    size: int4,
    skip: &[crate::context::OpId],
) -> Vec<crate::context::OpId> {
    let Some(spc) = addr.get_space() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for guard in store_guard {
        if !Rc::ptr_eq(&guard.spc, spc) || guard.dynamic_stack || skip.contains(&guard.op) {
            continue;
        }
        let Some(store_size) = store_size(fd, guard) else {
            continue;
        };
        if overlaps(fd, guard, store_size, store_bound(fd, guard, bounds), addr.get_offset(), size) {
            out.push(guard.op);
        }
    }
    out
}

/// Does an indexed stack STORE that may write the frame slot `slot` lie inside `cover`?
/// What `cover` keeps from the slot is then the value from before the STORE. No Varnode shows
/// that once nothing reads the slot after the STORE: its INDIRECT is gone by then. A slot that
/// heritage gave none there (`LoadGuard::slots`; `*p++ = c;` with `p` in the frame, `-O0`) may as
/// well hold the value from after the STORE, and the answer is no.
pub(crate) fn store_inside(
    fd: &crate::funcdata::Funcdata,
    slot: crate::context::VarnodeId,
    cover: &crate::cover::Cover,
) -> bool {
    fd.stack_store_guard() && any_store_inside(fd, slot, cover, true)
}

/// May a store that no INDIRECT shows have written the frame slot `slot` inside `cover`? A
/// COPY at the start of `cover` would then miss that store. A slot that is read and that
/// nothing at all is known to write has such a store too: `*p++ = c;` with `p` in the frame.
pub(crate) fn unseen_store_inside(
    fd: &crate::funcdata::Funcdata,
    slot: crate::context::VarnodeId,
    cover: &crate::cover::Cover,
) -> bool {
    fd.vbank().get(slot).is_some_and(|v| v.is_input() && in_own_frame(v.get_addr()))
        || any_store_inside(fd, slot, cover, false)
}

/// May a read in the finished function print the value from before a store through an index?
/// Without the guard it may. Where the guard holds the slots written by name alone, some other
/// slot has to be read behind such a store.
pub(crate) fn may_print_stale(fd: &crate::funcdata::Funcdata) -> bool {
    let behind_store = |vn: crate::context::VarnodeId| {
        let slot = fd.vbank().get(vn).filter(|v| v.is_addr_tied() && !v.has_no_descend());
        slot.and_then(|v| v.cover()).is_some_and(|cover| any_store_inside(fd, vn, cover, false))
    };
    !fd.stack_store_guard()
        || (!fd.guards_every_slot() && !fd.get_store_guards().is_empty() && fd.vbank().iter_loc().any(behind_store))
}

/// Does an indexed stack STORE that may write `slot` lie inside `cover`, one at which the slot
/// has an INDIRECT (`seen`) or one at which it has none?
fn any_store_inside(
    fd: &crate::funcdata::Funcdata,
    slot: crate::context::VarnodeId,
    cover: &crate::cover::Cover,
    seen: bool,
) -> bool {
    let guards = fd.get_store_guards();
    let Some(slot) = fd.vbank().get(slot).filter(|v| !guards.is_empty() && v.is_addr_tied() && !v.is_persist()) else {
        return false;
    };
    let (lo, size) = (slot.get_offset(), slot.get_size());
    let meets = |&(at, len): &(u64, int4)| lo.wrapping_sub(at) < len as u64 || at.wrapping_sub(lo) < size as u64;
    let may_write = |guard: &super::heritage::LoadGuard| {
        let mut bounds = StoreBounds::new();
        let reach = store_bound(fd, guard, &mut bounds);
        store_size(fd, guard)
            .is_some_and(|written| reaches(guard, written, reach, lo, size, fd.stack_store_guard_narrow()))
    };
    guards.iter().any(|guard| {
        let block = fd.obank().get(guard.op).filter(|op| !op.is_dead()).and_then(|op| op.get_parent());
        Rc::ptr_eq(&guard.spc, slot.get_space())
            && !guard.dynamic_stack
            && guard.slots.iter().any(meets) == seen
            && block.is_some_and(|b| cover.contain(fd.block_index_pub(b), fd.op_cover_point_pub(guard.op), 2))
            && may_write(guard)
    })
}

/// May a STORE whose window leaves `[lo, lo + size)` out still write there, because the
/// window starts at the wrong address or ends too soon? Its pointer has no one window
/// (`has_one_window`), or it steps down or over structures. A byte store of
/// that kind is left to the byte layout (`prepare_hints`), which does not know its end.
fn walk_reaches(
    fd: &crate::funcdata::Funcdata,
    guard: &super::heritage::LoadGuard,
    store_size: int4,
    lo: u64,
    size: int4,
) -> bool {
    guard.analysis_state != 0
        && !guard.dynamic_stack
        && fd
            .obank()
            .get(guard.op)
            .and_then(|op| op.get_in(1))
            .zip(fd.find_spacebase_input(&guard.spc))
            .and_then(|(pointer, base)| {
                let walk = store_walk(fd, guard.op, base, &guard.spc)?;
                let followed = has_one_window(fd, pointer, base);
                (!followed || (store_size > 1 && walk.leaves_window(store_size))).then_some(walk)
            })
            .is_some_and(|walk| {
                walk.may_write(store_size, signed_offset(&guard.spc, lo), size, WIDE_ELEMENTS as i64)
            })
}

/// Must the guard INDIRECT of `store` on a slot no address handed out reaches stay? An
/// address reaches the bytes above it. A walk down reaches those below.
pub(super) fn keeps_walk_guard(
    fd: &crate::funcdata::Funcdata,
    store: crate::context::OpId,
    addr: &Address,
    size: int4,
) -> bool {
    use kuna_num::opcodes::OpCode;
    let Some(op) = fd.obank().get(store).filter(|op| op.code() == OpCode::CPUI_STORE) else { return false };
    let Some(spc) = addr.get_space().filter(|_| fd.stack_store_walks() != StoreWalks::Off) else { return false };
    let width = op.get_in(2).and_then(|v| fd.vbank().get(v)).map_or(0, |v| v.get_size());
    fd.get_arch().manage().get_stack_space().is_some_and(|stack| Rc::ptr_eq(stack, spc))
        && fd
            .find_spacebase_input(spc)
            .and_then(|base| store_walk(fd, store, base, spc))
            .is_some_and(|walk| {
                walk.down && walk.may_write(width, signed_offset(spc, addr.get_offset()), size, NARROW_ELEMENTS as i64)
            })
}

/// An offset into `spc` as the signed distance it is from the frame's base.
fn signed_offset(spc: &kuna_base::space::AddrSpace, offset: u64) -> i64 {
    kuna_base::address::sign_extend(offset as i64, 63 - spc.get_highest().leading_zeros() as int4)
}

/// Remove each `(INDIRECT, STORE)` guard whose STORE's analyzed window turned
/// out not to reach the INDIRECT's range.
pub(super) fn prune_indexed(
    fd: &mut crate::funcdata::Funcdata,
    store_guard: &mut [super::heritage::LoadGuard],
    bounds: &mut StoreBounds,
    guards: &[(crate::context::OpId, crate::context::OpId)],
) {
    use kuna_num::opcodes::OpCode;
    for &(indirect, store) in guards {
        let Some(guard) = store_guard.iter_mut().find(|g| g.op == store) else {
            continue;
        };
        let Some(store_size) = store_size(fd, guard) else {
            continue;
        };
        let Some(op) = fd
            .obank()
            .get(indirect)
            .filter(|op| !op.is_dead() && op.code() == OpCode::CPUI_INDIRECT)
        else {
            continue;
        };
        let (Some(input), Some(output)) = (op.get_in(0), op.get_out()) else {
            continue;
        };
        let Some((lo, size)) = fd.vbank().get(output).map(|v| (v.get_offset(), v.get_size())) else {
            continue;
        };
        let reach = store_bound(fd, guard, bounds);
        if overlaps(fd, guard, store_size, reach, lo, size) {
            continue;
        }
        if fd.stack_store_walks() == StoreWalks::Off
            && crate::p6_variables::kuna_storereach::is_read(fd, output)
            && walk_reaches(fd, guard, store_size, lo, size)
        {
            fd.note_unfollowed_store();
        }
        fd.total_replace(output, input).expect("remove indexed store guard");
        fd.op_destroy(indirect);
        guard.slots.retain(|&slot| slot != (lo, size));
    }
}

fn constant_write(fd: &crate::funcdata::Funcdata, mut vn: crate::context::VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode;
    for _ in 0..16 {
        let Some(value) = fd.vbank().get(vn) else {
            return false;
        };
        if value.is_constant() {
            return true;
        }
        let Some(op) = value.get_def().and_then(|id| fd.obank().get(id)) else {
            return false;
        };
        if !matches!(
            op.code(),
            OpCode::CPUI_COPY
                | OpCode::CPUI_SUBPIECE
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
        ) {
            return false;
        }
        let Some(input) = op.get_in(0) else {
            return false;
        };
        vn = input;
    }
    false
}

/// Keep a stack slot's STORE INDIRECT whole instead of narrowing it to a
/// piece that some read uses as one multi-byte value: that piece would print
/// as a separate local the store never reaches. Byte reads may still narrow,
/// since a byte piece prints as an element of the array the store indexes.
pub(super) fn keeps_store_indirect_whole(
    fd: &crate::funcdata::Funcdata,
    vn: crate::context::VarnodeId,
    store: crate::context::OpId,
) -> bool {
    use kuna_num::opcodes::OpCode;
    if !fd.stack_store_guard()
        || fd.obank().get(store).is_none_or(|op| op.code() != OpCode::CPUI_STORE)
    {
        return false;
    }
    let Some(slot) = fd.vbank().get(vn) else {
        return false;
    };
    fd.get_arch().manage().get_stack_space().is_some_and(|s| Rc::ptr_eq(s, slot.get_space()))
        && slot.descend_iter().any(|op| {
            let Some(out) = fd.obank().get(op).and_then(|o| o.get_out()).and_then(|o| fd.vbank().get(o)) else {
                return false;
            };
            out.get_size() > 1
                && out.descend_iter().any(|use_op| {
                    fd.obank().get(use_op).is_some_and(|u| u.code() != OpCode::CPUI_INDIRECT)
                })
        })
}

/// Must `RulePropagateCopy` leave `vn`, a frame slot's stored value, as the
/// input of marker `op` in a function heritage left unguarded? Only when a
/// store-guard STORE that may write the slot lies between the store and the
/// marker: heritage put no INDIRECT for the slot at that STORE, so the marker
/// reads the stored value across a loop that may overwrite it. Taking `invn`
/// would kill the store's COPY, and the merge would then print the store at
/// `invn`'s definition or, when it keeps `invn` apart from the slot, at the
/// marker, past that loop.
pub(super) fn keeps_unguarded_store(
    fd: &crate::funcdata::Funcdata,
    op: crate::context::OpId,
    vn: crate::context::VarnodeId,
    invn: crate::context::VarnodeId,
) -> bool {
    use kuna_num::opcodes::OpCode;
    if fd.stack_store_guard() {
        return false;
    }
    let (Some(slot), Some(value)) = (fd.vbank().get(vn), fd.vbank().get(invn)) else {
        return false;
    };
    let spc = slot.get_space();
    if !slot.is_addr_tied()
        || slot.is_persist()
        || value.is_addr_tied()
        || !fd.get_arch().manage().get_stack_space().is_some_and(|s| Rc::ptr_eq(s, spc))
    {
        return false;
    }
    let lo = slot.get_offset() as u128;
    let last = lo + slot.get_size().max(1) as u128 - 1;
    let stores: Vec<_> = fd
        .get_store_guards()
        .iter()
        .filter(|guard| {
            Rc::ptr_eq(&guard.spc, spc)
                && guard.is_valid(fd, OpCode::CPUI_STORE)
                && guard.get_minimum() as u128 <= last
                && lo <= guard.get_maximum() as u128
        })
        .filter_map(|guard| op_point(fd, guard.op))
        .collect();
    if stores.is_empty() {
        return false;
    }
    let (Some((copy_bl, copy_at)), Some((mark_bl, mark_at))) =
        (slot.get_def().and_then(|copy| op_point(fd, copy)), op_point(fd, op))
    else {
        return false;
    };
    // Only a path from the store to the marker that passes neither of them
    // again carries the stored value to the marker; a STORE reached around a
    // loop through the marker or the store does not.
    if copy_bl == mark_bl && copy_at < mark_at {
        return stores.iter().any(|&(bl, at)| bl == copy_bl && copy_at < at && at < mark_at);
    }
    let after_copy = reachable(fd, copy_bl, true, mark_bl);
    let before_mark = reachable(fd, mark_bl, false, copy_bl);
    stores.iter().any(|&(bl, at)| {
        let from_copy = if bl == copy_bl {
            at > copy_at
        } else {
            after_copy.contains(&bl) && (bl != mark_bl || at < mark_at)
        };
        let to_mark = if bl == mark_bl {
            at < mark_at
        } else {
            before_mark.contains(&bl) && (bl != copy_bl || at > copy_at)
        };
        from_copy && to_mark
    })
}

/// The block and in-block order of `op`.
fn op_point(fd: &crate::funcdata::Funcdata, op: crate::context::OpId) -> Option<(crate::context::BlockId, uintm)> {
    let o = fd.obank().get(op)?;
    Some((o.get_parent()?, o.get_seq_num().get_order()))
}

/// The blocks reachable from `start` along at least one edge, following
/// out-edges if `forward` and in-edges otherwise. `stop`, and `start` when
/// reached again, are included but not walked through.
fn reachable(
    fd: &crate::funcdata::Funcdata,
    start: crate::context::BlockId,
    forward: bool,
    stop: crate::context::BlockId,
) -> std::collections::HashSet<crate::context::BlockId> {
    let graph = fd.bblocks_ref();
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![start];
    let mut first = true;
    while let Some(bl) = work.pop() {
        if !first && (bl == stop || bl == start) {
            continue;
        }
        first = false;
        let block = graph.block(bl);
        let count = if forward { block.size_out() } else { block.size_in() };
        for i in 0..count {
            let next = if forward { block.get_out(i) } else { block.get_in(i) };
            if seen.insert(next) {
                work.push(next);
            }
        }
    }
    seen
}

#[cfg(test)]
#[path = "kuna_stackstoreguard/tests.rs"]
mod tests;
