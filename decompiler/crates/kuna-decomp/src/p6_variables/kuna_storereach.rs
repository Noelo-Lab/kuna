//! (kuna) `stackstoreguard` -- every stack byte a guarded indexed store may
//! reach is one local.
//!
//! The heritage guard of `p3_dataflow/kuna_stackstoreguard.rs` keeps an indexed
//! stack byte store's effect on the slots it may write. The store prints through
//! the local at its base address, `v1[i & 7] = j`, so every slot it may reach
//! must be part of that local: a slot mapped as its own local is a separate C
//! object the store never writes.
//!
//! When the store's pointer is the stack base plus constants plus indices whose
//! known-bits masks bound them, the reach is `[base, base + max + 1)`; a pointer
//! that chooses between stack addresses (`(j & 2) ? &u.b[0] : &u.b[4]`) reaches
//! from the lowest to the end of the highest, and a walk from such a choice has
//! one unbounded piece per address. A choice input that does not come from the
//! stack base (a global) is not a stack address, and copies and INDIRECTs pass
//! the pointer through. The hints inside a reach, widened over any hint that
//! crosses either edge (an open hint by its indexed elements), are replaced by
//! one open byte array hint whose index evidence runs to the end of the reach.
//! Its element is the most specific one-byte integer type a byte access inside
//! the reach carries (an unsigned one when a byte is read zero-extended), or the
//! unknown byte. A reach holding a type-locked hint keeps its hints.
//!
//! A reach holding a float hint keeps its hints too, and its stores' bases stop
//! absorbing: a float read of a byte array would print as an integer piece.
//!
//! A frame with a LOAD or STORE whose pointer comes from the stack base but
//! does not resolve (`(&v1 | 4) + i`, a walk with a variable step, a choice
//! between more than eight addresses) is not guarded at all: that access may
//! write or read any slot near a reach, so no layout of the frame is known to
//! be right (`p3_dataflow/kuna_stackstoreguard.rs (frame_unresolved)`). When a
//! layout pass finds one in a frame heritage already guarded, the analysis
//! stops and the drive analyzes a freshly built copy of the function without
//! the guard. The partial copy jump-table recovery analyzes is never analyzed
//! again, so there such a pass keeps the upstream layout unless an earlier pass
//! laid out a reach (`Funcdata::store_reach_committed`): a smaller local would
//! strand the pointers the earlier pass resolved against the larger one
//! (`&v19[0x20]` into a `char v19[32]`).
//!
//! Whether or not the indices are bounded, the open range at a guarded store's
//! base then absorbs every hint that starts inside a slot it absorbed
//! (`MapState::set_absorbing_bases`), so a word read inside a constant slot the
//! range swallowed stays a piece of the same local.
//!
//! The guard is worse than none when the final layout maps a slot it keeps
//! (the bytes of a guard INDIRECT whose value is read) as more than one local,
//! maps any slot a guard INDIRECT names inside a guarded store's reach (its
//! bounded reach, or everything at or above an unbounded piece's base),
//! whether read or not, outside the local holding the store's base, holds the
//! base in a local that is neither an array of bytes or of 2-, 4- or 8-byte
//! integers or unknowns nor a 1-, 2-, 4- or 8-byte integer or unknown scalar (a
//! bounded reach may also lie wholly in a float local), or splits or reads as
//! an integer a float local a guarded piece lies in: the drive then analyzes a
//! freshly built copy of the function (`withdraw_spoiled_guard`), first with the
//! array such a store may write recovered as one local (`recover_backing`). Where
//! that layout fails too and a float kept the hints of a reach, the next copy lays
//! every reach out as bytes; otherwise, and where that is spoiled as well, it runs
//! without the guard and prints the unguarded analysis (`next_guard`). Before each of
//! these steps the same one is tried with the guard on only the slots that the function
//! also writes by name (`Funcdata::guards_every_slot`), unless one of those is spoiled already.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::{calc_mask, sign_extend};
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, intb, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::varmap::{MapState, RangeHint, RangeType, COPY_CONSTANT};

/// Widest bounded reach, in bytes; a wider index is unbounded.
const MAX_REACH: intb = 0x100;

/// Most stack addresses one pointer may choose between.
const MAX_PIECES: usize = 8;

/// One walk back along a pointer's definitions: what each `(Varnode, depth)`
/// gave, so a pointer built through nested choices is walked once per value
/// rather than once per path. The answer at a Varnode depends only on it and
/// its depth, so the walk answers as an unremembered one would.
struct Walk<T> {
    seen: RefCell<BTreeMap<(VarnodeId, u32), T>>,
    steps: Cell<u32>,
    expired: Cell<bool>,
}

impl<T: Clone> Walk<T> {
    fn new() -> Self {
        Walk { seen: RefCell::new(BTreeMap::new()), steps: Cell::new(0), expired: Cell::new(false) }
    }

    /// The answer at `(vn, depth)`, from `step` the first time. Every 256th new
    /// value also checks the function's watchdog deadline; once it has passed,
    /// every answer is `gave_up`.
    fn at(&self, vn: VarnodeId, depth: u32, gave_up: T, step: impl FnOnce() -> T) -> T {
        if let Some(known) = self.seen.borrow().get(&(vn, depth)) {
            return known.clone();
        }
        let n = self.steps.get().wrapping_add(1);
        self.steps.set(n);
        if self.expired.get() || (n % 256 == 0 && crate::infra::decompile_drive::deadline_passed_in("store reachability")) {
            self.expired.set(true);
            return gave_up;
        }
        let answer = step();
        self.seen.borrow_mut().insert((vn, depth), answer.clone());
        answer
    }
}

/// How the drive guards the stores that write the frame through an index.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum StoreGuard {
    /// On. A reach that holds a float keeps its hints, so the float is a local.
    #[default]
    Floats,
    /// On, with every reach one array of bytes.
    Bytes,
    /// Off: a store may be missing from what later reads print.
    Off,
}

/// What the C of a function analyzed without the guard, or with a part of it, may have wrong.
pub(crate) const UNGUARDED: &str =
    "stackstoreguard: a read after a store through an index may print the value from before the store";

/// How to analyze a function again whose final layout spoiled `guard`: with the
/// reaches as bytes where a float kept its hints, else without the guard.
pub(crate) fn next_guard(fd: &Funcdata, guard: StoreGuard) -> StoreGuard {
    if guard == StoreGuard::Floats && !fd.store_reach_checks().floats.is_empty() {
        StoreGuard::Bytes
    } else {
        StoreGuard::Off
    }
}

/// What the latest layout pass asks of the final layout.
#[derive(Clone, Default)]
pub(crate) struct ReachChecks {
    /// `(base, end)`: the bytes a guarded store may write from `base`, to the
    /// end of its bounded reach or, for an unbounded piece, the top of the frame.
    reaches: Vec<(intb, intb)>,
    /// The guarded store pieces in a float reach.
    floats: Vec<(intb, intb)>,
}

/// Coalesce each guarded byte store's bounded reach into one open array hint,
/// and let the open range at every guarded store's base absorb what starts
/// inside a slot it absorbed. Returns what the final layout must satisfy for
/// the guard to stand (`withdraw_spoiled_guard`).
pub(crate) fn prepare_hints(
    fd: &Funcdata,
    state: &mut MapState,
    space: &Rc<AddrSpace>,
    types: &dyn TypeFactory,
) -> ReachChecks {
    let mut checks = ReachChecks::default();
    if !fd.stack_store_guard() {
        return checks;
    }
    let Some(sb) = fd.find_spacebase_input(space) else {
        return checks;
    };
    if fd.stack_store_walks() == StoreWalks::LaidOut {
        recover_backing(fd, state, space, sb);
    }
    let cut = widen_open_hints(fd, state, space, sb);
    drop_guard_only_hints(fd, state, space);
    if !fd.get_arch().strip_stack_guard {
        // After `drop_guard_only_hints`, which reads the constant hints this
        // drops as the end of the array below a slot.
        note_touched_slots(fd, space);
        extend_over_zeros(fd, state.hints_mut(), space, &cut);
    }
    let byte_store = has_byte_store(fd);
    if !byte_store && fd.indexed_guard_stores().is_empty() {
        return checks;
    }
    let effects = guard_effects(fd, space);
    checks.reaches = wide_reaches(fd, space, sb, &effects);
    if !byte_store {
        checks.reaches.sort_unstable();
        checks.reaches.dedup();
        return checks;
    }
    let mut locked = locked_byte_ranges(fd, space);
    locked.retain(|_, (lo, hi)| {
        !state.hints_mut().iter().any(|h| {
            h.range_type == RangeType::Open
                && h.highind >= 0
                && h.type_.get_metatype() != type_metatype::TYPE_UNKNOWN
                && h.type_.get_align_size() > 1
                && h.sstart <= *lo
                && *hi <= hint_end(h)
        })
    });
    let mut stores = effects.stores;
    stores.extend(locked.keys().copied());
    let guarded: Vec<OpId> = stores.into_iter().collect();
    if guarded.is_empty() {
        return checks;
    }
    if frame_unresolved(fd, space, &guarded) {
        if !fd.is_jumptable_recovery_on() {
            fd.spoil_stack_store_guard();
            return checks;
        }
        if !fd.store_reach_committed() {
            return checks;
        }
    }
    let resolved: Vec<Vec<(intb, Option<intb>)>> = guarded
        .iter()
        .filter_map(|&store| {
            locked
                .get(&store)
                .map(|&(lo, hi)| vec![(lo, Some(hi))])
                .or_else(|| store_pieces(fd, store, sb, space))
        })
        .collect();
    let reaches: Vec<(Vec<intb>, Option<(intb, intb)>)> = resolved
        .iter()
        .filter_map(|pieces| store_reach(pieces))
        .collect();
    if reaches.is_empty() {
        return checks;
    }
    fd.commit_store_reach();
    let mut bounded: Vec<(intb, intb)> = reaches.iter().filter_map(|&(_, span)| span).collect();
    bounded.sort_unstable();
    let mut merged: Vec<(intb, intb)> = Vec::new();
    for (lo, hi) in bounded {
        match merged.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => merged.push((lo, hi)),
        }
    }
    let mut bases: Vec<intb> = reaches
        .iter()
        .flat_map(|(b, _)| b.iter().copied())
        .collect();
    let mut floats: Vec<(intb, intb)> = Vec::new();
    for (lo, hi) in merged {
        match coalesce_range(state, space, types, lo, hi, fd.floats_in_reaches_are_bytes()) {
            Coalesce::Array(start) => bases.push(start),
            Coalesce::Float(flo, fhi) => {
                bases.retain(|&b| b < flo || b >= fhi);
                floats.push((flo, fhi));
            }
            Coalesce::Kept => {}
        }
    }
    bases.sort_unstable();
    bases.dedup();
    state.set_absorbing_bases(bases);
    for (bases, span) in &reaches {
        match span {
            Some(span) => checks.reaches.push(*span),
            None => checks.reaches.extend(bases.iter().map(|&b| (b, intb::MAX))),
        }
    }
    checks.reaches.sort_unstable();
    checks.reaches.dedup();
    checks.floats = resolved
        .iter()
        .filter(|pieces| store_reach(pieces).is_some())
        .flatten()
        .filter_map(|&(lo, hi)| Some((lo, hi?)))
        .filter(|&(lo, hi)| floats.iter().any(|&(flo, fhi)| lo < fhi && flo < hi))
        .collect();
    checks.floats.sort_unstable();
    checks.floats.dedup();
    checks
}

/// A fully bounded byte STORE needs one object even when later writes leave
/// none of its guard INDIRECTs alive. Its range also covers interior pointers.
fn locked_byte_ranges(fd: &Funcdata, space: &Rc<AddrSpace>) -> BTreeMap<OpId, (intb, intb)> {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    fd.get_store_guards()
        .iter()
        .filter(|g| {
            g.spc.get_index() == space.get_index()
                && !g.dynamic_stack
                && g.is_range_locked()
                && g.get_step() == 1
                && g.is_valid(fd, OpCode::CPUI_STORE)
        })
        .filter_map(|g| {
            let op = fd.obank().get(g.op)?;
            if fd.vbank().get(op.get_in(2)?)?.get_size() != 1 {
                return None;
            }
            let lo = sign_extend(g.get_minimum() as intb, bits);
            let hi = sign_extend(g.get_maximum() as intb, bits).checked_add(1)?;
            hi.checked_sub(lo)
                .filter(|len| (1..=MAX_REACH).contains(len))
                .map(|_| (g.op, (lo, hi)))
        })
        .collect()
}

/// An array at `lo` of `width`-byte elements that lost the hints of constant
/// stores, the last ending at `written`. Its guarded stores' index bounds end
/// at `reach`, `intb::MAX` when one has no bound.
struct Cut {
    lo: intb,
    width: int4,
    written: intb,
    reach: intb,
}

/// Raise the open hint at a guarded wider-than-byte store's base to every
/// element its bounded window (`store_window`) reaches, when a guard INDIRECT
/// of the store keeps a slot past the elements the hint has: the layout gives
/// an array whose window value-set analysis did not lock four elements, and a
/// guarded slot past them would be a separate local the store never writes.
/// The unlocked integer hints of another width inside the widened array go,
/// so a narrower read of an element (`(int)b[6]`) is a piece of the array, not
/// a local of its own; hints of the element's width join the array. Returns
/// each array that lost a constant store's hint (`Cut`): upstream would have
/// joined the constant slots after it through them (`extend_over_zeros`).
fn widen_open_hints(
    fd: &Funcdata,
    state: &mut MapState,
    space: &Rc<AddrSpace>,
    sb: VarnodeId,
) -> Vec<Cut> {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let mut cut: Vec<Cut> = Vec::new();
    let mut reaches: BTreeMap<intb, intb> = BTreeMap::new();
    for store in fd.indexed_guard_stores() {
        let Some(op) = fd
            .obank()
            .get(store)
            .filter(|o| !o.is_dead() && o.code() == OpCode::CPUI_STORE)
        else {
            continue;
        };
        let width = op.get_in(2).and_then(|v| fd.vbank().get(v)).map_or(0, |v| v.get_size());
        let (Some(bl), Some(ptr), true) = (op.get_parent(), op.get_in(1), width > 1) else {
            continue;
        };
        let Some(kept_end) = kept_slots(fd, store, bl, space).into_iter().map(|(_, hi)| hi).max() else {
            continue;
        };
        let (lo, end, reach) = match store_window(fd, store, space) {
            Some((lo, last)) => {
                let last = sign_extend(last as intb, bits);
                let lo = open_start(state.hints_mut(), sign_extend(lo as intb, bits), last, width);
                let elems = ((last - lo + 1) / width as intb) as int4;
                for h in state.hints_mut().iter_mut() {
                    if h.range_type == RangeType::Open
                        && h.sstart == lo
                        && h.size == width
                        && h.highind >= 0
                        && h.highind < elems - 1
                        && hint_end(h) < kept_end
                    {
                        h.highind = elems - 1;
                    }
                }
                let end = lo + elems as intb * width as intb;
                (lo, end, end)
            }
            None => {
                let Some(lo) = plain_index_base(fd, ptr, sb, space) else {
                    continue;
                };
                let Some(h) = state
                    .hints_mut()
                    .iter()
                    .find(|h| h.range_type == RangeType::Open && h.sstart == lo && h.size == width && h.highind >= 0)
                else {
                    continue;
                };
                (lo, hint_end(h), intb::MAX)
            }
        };
        reaches.entry(lo).and_modify(|r| *r = reach.max(*r)).or_insert(reach);
        if kept_end <= lo {
            continue;
        }
        let keep = |h: &RangeHint| {
            h.range_type != RangeType::Fixed
                || h.size == width
                || h.sstart < lo
                || hint_end(h) > end
                || h.is_type_lock()
                || !matches!(
                    h.type_.get_metatype(),
                    type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
                )
        };
        let written = state
            .hints_mut()
            .iter()
            .filter(|h| !keep(h) && h.flags & COPY_CONSTANT != 0)
            .map(hint_end)
            .max();
        state.hints_mut().retain(keep);
        cut.extend(written.map(|written| Cut { lo, width, written, reach }));
    }
    for c in &mut cut {
        c.reach = reaches[&c.lo];
    }
    cut
}

/// Lay out as one array what each guarded wider-than-byte store may write and the code
/// then reads: from the lowest stack address its pointer starts from (`pointer_walk`)
/// to the end of the last slot a guard INDIRECT of the store keeps, or the highest start.
///
/// The layout otherwise ends an array at the next address the code takes, which may be
/// that of an element (`&t[3]`, from which a circular buffer's start is computed). The
/// slots after it would be other C objects, which the store's pointer cannot reach. Only
/// asked for where such a layout already spoiled the guard, only for a pointer
/// without one window (`has_one_window`), and only over plain integers
/// and bare addresses: a locked, float or other typed hint, or one that crosses either
/// edge, keeps the hints as they are.
fn recover_backing(fd: &Funcdata, state: &mut MapState, space: &Rc<AddrSpace>, sb: VarnodeId) {
    let mut arrays: BTreeMap<(intb, int4), (intb, intb)> = BTreeMap::new();
    for store in fd.indexed_guard_stores() {
        let Some(op) = fd.obank().get(store).filter(|o| !o.is_dead() && o.code() == OpCode::CPUI_STORE) else { continue };
        let width = op.get_in(2).and_then(|v| fd.vbank().get(v)).map_or(0, |v| v.get_size());
        let (Some(block), Some(ptr), true) = (op.get_parent(), op.get_in(1), width > 1) else { continue };
        let Some(walk) = store_walk(fd, store, sb, space) else { continue };
        if has_one_window(fd, ptr, sb) && !walk.leaves_window(width) {
            continue;
        }
        let PointerWalk { entries, extent, .. } = walk;
        let (Some(&lo), Some(&last)) = (entries.first(), entries.last()) else { continue };
        let kept = kept_slots(fd, store, block, space);
        let (Some(low), Some(high)) = (kept.iter().map(|k| k.0).min(), kept.iter().map(|k| k.1).max()) else { continue };
        let (first, past) = extent.map_or((low, high), |(first, last)| (first.min(low), high.max(last + width as intb)));
        let (first, past) = (first.min(lo), past.max(last));
        if past - first <= MAX_REACH {
            let known = arrays.entry((lo, width)).or_insert((first, past));
            *known = (known.0.min(first), known.1.max(past));
        }
    }
    for ((entry, width), (lo, end)) in arrays {
        let hints = state.hints_mut();
        // A slot the code reads in another size is another object, as the stack protector's
        // is above an array of words. Its guard then fails the layout check. A wider write
        // only fills several elements at once.
        let (mut lo, mut end) = (lo, end);
        for (from, to) in other_reads(fd, space, width) {
            if entry < from {
                end = end.min(from);
            } else if to <= entry {
                lo = lo.max(to);
            }
        }
        if end - lo <= width as intb || (end - lo) % width as intb != 0 {
            continue;
        }
        let inside = |h: &RangeHint| h.sstart < end && lo < hint_end(h);
        let plain = |h: &RangeHint| {
            !h.is_type_lock()
                && lo <= h.sstart
                && (hint_end(h) <= end || h.range_type == RangeType::Open)
                && matches!(
                    h.type_.get_metatype(),
                    type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
                )
        };
        if !hints.iter().filter(|h| inside(h)).all(plain) {
            continue;
        }
        let Some(first) = hints.iter().filter(|h| inside(h) && h.size == width).min_by_key(|h| {
            (h.type_.get_metatype() == type_metatype::TYPE_UNKNOWN, h.sstart)
        }) else {
            continue;
        };
        let (start, element) = (space.wrap_offset(lo as uintb), Rc::clone(&first.type_));
        hints.retain(|h| !inside(h));
        let last = ((end - lo) / width as intb) as int4 - 1;
        hints.push(RangeHint::new(start, width, lo, element, 0, RangeType::Open, last));
    }
}

/// The slots that some op reads whole in a size other than `width`.
fn other_reads<'a>(fd: &'a Funcdata, space: &'a Rc<AddrSpace>, width: int4) -> impl Iterator<Item = (intb, intb)> + 'a {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let part = |code: OpCode| matches!(code, OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_SUBPIECE);
    fd.vbank()
        .loc_space_ids(space)
        .into_iter()
        .filter_map(|vn| fd.vbank().get(vn))
        .filter(move |v| {
            v.get_size() != width && v.descend_iter().any(|u| fd.obank().get(u).is_some_and(|op| !part(op.code())))
        })
        .map(move |v| {
            let lo = sign_extend(v.get_addr().get_offset() as intb, bits);
            (lo, lo + v.get_size() as intb)
        })
}

/// Record the stack ranges the code uses by name (`Funcdata::note_touched`):
/// any Varnode there with a use other than an INDIRECT or MULTIEQUAL, and any
/// written by something other than those or a constant COPY. Constant
/// propagation removes the read of a scalar that is only ever zero, so every
/// layout pass adds what it still sees.
fn note_touched_slots(fd: &Funcdata, space: &Rc<AddrSpace>) {
    if fd.indexed_guard_stores().is_empty() {
        return;
    }
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let marker = |code: OpCode| matches!(code, OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL);
    let touched: Vec<(intb, intb)> = fd
        .vbank()
        .loc_space_ids(space)
        .into_iter()
        .filter_map(|vn| fd.vbank().get(vn))
        .filter(|v| {
            let written = v.get_def().and_then(|d| fd.obank().get(d)).is_some_and(|op| {
                let constant = op.code() == OpCode::CPUI_COPY
                    && op.get_in(0).and_then(|i| fd.vbank().get(i)).is_some_and(|i| i.is_constant());
                !marker(op.code()) && !constant
            });
            written || v.descend_iter().any(|u| fd.obank().get(u).is_some_and(|op| !marker(op.code())))
        })
        .map(|v| {
            let lo = sign_extend(v.get_addr().get_offset() as intb, bits);
            (lo, lo + v.get_size() as intb)
        })
        .collect();
    fd.note_touched(touched);
}

/// The frame slots a zero store fills right after the store that fills the slot
/// below, by offset, as `(size, tail)`: gcc zeroes an array with one run of wide
/// stores and at most one narrower `tail`. A slot written by a second constant
/// store is left out, as a flag set in a loop is.
fn zero_slots(fd: &Funcdata, space: &Rc<AddrSpace>) -> BTreeMap<intb, (intb, bool)> {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let mut writes: Vec<(BlockId, u32, intb, intb, Option<uintb>)> = fd
        .vbank()
        .loc_space_ids(space)
        .into_iter()
        .filter_map(|vn| {
            let v = fd.vbank().get(vn)?;
            let op = fd.obank().get(v.get_def()?)?;
            if matches!(op.code(), OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL) {
                return None;
            }
            let value = (op.code() == OpCode::CPUI_COPY)
                .then(|| fd.vbank().get(op.get_in(0)?).filter(|c| c.is_constant()).map(|c| c.get_offset()))
                .flatten();
            let lo = sign_extend(v.get_addr().get_offset() as intb, bits);
            Some((op.get_parent()?, op.get_seq_num().get_order(), lo, v.get_size() as intb, value))
        })
        .collect();
    writes.sort_unstable();
    writes
        .windows(2)
        .filter(|w| {
            let (below, slot) = (w[0], w[1]);
            below.0 == slot.0 && below.4.is_some() && slot.4 == Some(0) && slot.2 == below.2 + below.3
        })
        .filter(|w| {
            let (lo, hi) = (w[1].2, w[1].2 + w[1].3);
            writes.iter().filter(|o| o.2 < hi && lo < o.2 + o.3).count() == 1
        })
        .map(|w| (w[1].2, (w[1].3, w[1].3 < w[0].3)))
        .collect()
}

/// Run each array of `cut` (`widen_open_hints`) on over the zero stores
/// (`zero_slots`) that follow the constant stores dropped inside it, where the
/// layout would end it at one of them: an index with no bound reaches only the
/// first four elements of a zeroed array. Only with `stackguard off`, where the
/// canary slot a kept check reads is what ends the array early. A scalar, struct
/// or second array zeroed beside the array gives the same stores, so the array
/// takes all the touching constant stores or none, and only slots nothing but
/// their one zero store names (`Funcdata::note_touched`). An array whose index
/// bounds end before the run does, or with another address the code takes
/// between its base and the run, keeps the layout it has without this pass. A
/// run is a guess about the size, which must not weaken the guard: when the
/// layout of a function with one spoils it, the drive analyzes the function
/// again without runs at the same window first.
fn extend_over_zeros(fd: &Funcdata, hints: &mut Vec<RangeHint>, space: &Rc<AddrSpace>, cut: &[Cut]) {
    if cut.is_empty() || fd.zero_runs_off() || fd.is_jumptable_recovery_on() {
        return;
    }
    let zeros = zero_slots(fd, space);
    let touched = fd.note_touched(Vec::new());
    let constant = |h: &RangeHint| {
        h.range_type == RangeType::Fixed
            && h.flags & COPY_CONSTANT != 0
            && !h.is_type_lock()
            && matches!(
                h.type_.get_metatype(),
                type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
            )
    };
    for &Cut { lo, width, written, reach } in cut {
        if hints.iter().any(|h| h.range_type == RangeType::Open && lo < h.sstart && h.sstart < written) {
            continue;
        }
        let mut end = written;
        while let Some(&(size, tail)) = zeros.get(&end) {
            let next = end + size;
            let unnamed = !touched.iter().any(|&(a, b)| a < next && end < b)
                && hints
                    .iter()
                    .filter(|h| h.sstart < next && h.sstart + h.size.max(1) as intb > end)
                    .all(|h| h.sstart >= end && hint_end(h) <= next && constant(h));
            if size % width as intb != 0 || !unnamed {
                break;
            }
            end = next;
            if tail {
                break;
            }
        }
        // A constant store that touches the run but is not in it: the zeroed
        // memory may hold a second object, which may start anywhere in the run.
        if end > reach || constant_at(fd, space, end) || hints.iter().any(|h| h.sstart == end && h.flags & COPY_CONSTANT != 0) {
            continue;
        }
        let Some(open) = hints.iter().position(|h| {
            h.range_type == RangeType::Open && h.sstart == lo && h.size == width && h.highind >= 0 && hint_end(h) < end
        }) else {
            continue;
        };
        if joined_end(hints, open) >= end {
            continue;
        }
        fd.note_zero_run();
        hints[open].highind = ((end - lo) / width as intb - 1) as int4;
        // Absorbing a constant raises the index one past it, onto the next slot.
        hints.retain(|h| h.sstart < written || hint_end(h) > end || !constant(h));
    }
}

/// Does a constant COPY write the frame slot that starts at `lo`?
fn constant_at(fd: &Funcdata, space: &Rc<AddrSpace>, lo: intb) -> bool {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    fd.vbank().loc_space_ids(space).into_iter().filter_map(|vn| fd.vbank().get(vn)).any(|v| {
        sign_extend(v.get_addr().get_offset() as intb, bits) == lo
            && v.get_def().and_then(|d| fd.obank().get(d)).is_some_and(|op| {
                op.code() == OpCode::CPUI_COPY
                    && op.get_in(0).and_then(|i| fd.vbank().get(i)).is_some_and(|i| i.is_constant())
            })
    })
}

/// Where the layout ends the open hint `hints[open]` as the hints stand: the
/// start of the first one above its base element that `ScopeLocal::restructure`
/// would not join to it.
fn joined_end(hints: &[RangeHint], open: usize) -> intb {
    let mut range = hints[open].clone();
    let mut above: Vec<&RangeHint> = Vec::new();
    for h in hints {
        if h.sstart >= range.sstart + range.size as intb {
            above.push(h);
        } else if h.sstart == range.sstart && h.size == range.size && range.type_.get_metatype() == type_metatype::TYPE_UNKNOWN {
            range.type_ = Rc::clone(&h.type_);
        }
    }
    above.sort_by(|a, b| RangeHint::compare_ranges(a, b));
    above.into_iter().find(|h| !range.attempt_join(h)).map_or(intb::MAX, |h| h.sstart)
}

/// Where the array of `width`-byte elements starts that a store in the window
/// `[lo, last]` writes: at its open hint. The window's own low end is lower for
/// `base + (i + 4)` than for `(base + 4) + i`, and the layout decides which of the
/// two the pointer becomes: a start taken from it could change the layout in every
/// pass, for ever.
fn open_start(hints: &[RangeHint], lo: intb, last: intb, width: int4) -> intb {
    let opens = |h: &&RangeHint| h.range_type == RangeType::Open && h.size == width && h.highind >= 0;
    let starts = hints.iter().filter(opens).map(|h| h.sstart);
    starts.filter(|at| (lo..=last).contains(at)).min().unwrap_or(lo)
}

/// The stack ranges `[lo, hi)` the written-slot guard alone keeps. A slot is
/// guard-only when its values are read only through the guard: no Varnode on
/// it is an input, none from outside the guard (not an output of its
/// INDIRECTs, nor built from one by a MULTIEQUAL, COPY, PIECE or SUBPIECE) has
/// a use other than those, and none at all feeds another INDIRECT (a call or
/// store that observes the slot, as for `&req` handed to a call). Without the
/// guard such a slot has no Varnode, since the read after the guarded store
/// takes the earlier write's value, so no local there. Callers take every
/// range found since the analysis began (`Funcdata::note_guard_only`): a later
/// pass may no longer see the guard's INDIRECTs, while the COPY and MULTIEQUAL
/// they left still keep the slot a local of its own.
fn guard_only_ranges(fd: &Funcdata, space: &Rc<AddrSpace>) -> Vec<(intb, intb)> {
    let indirects = fd.indexed_guard_indirects();
    if indirects.is_empty() {
        return Vec::new();
    }
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let range_of = |vn: VarnodeId| -> Option<(intb, intb)> {
        let v = fd.vbank().get(vn)?;
        let lo = sign_extend(v.get_addr().get_offset() as intb, bits);
        Some((lo, lo + v.get_size() as intb))
    };
    let mut downstream: BTreeSet<VarnodeId> = BTreeSet::new();
    let mut ranges: Vec<(intb, intb)> = Vec::new();
    for &ind in &indirects {
        let Some(out) = fd
            .obank()
            .get(ind)
            .filter(|o| !o.is_dead() && o.code() == OpCode::CPUI_INDIRECT)
            .and_then(|o| o.get_out())
        else {
            continue;
        };
        if fd.vbank().get(out).is_some_and(|v| v.get_space().get_index() == space.get_index()) {
            downstream.insert(out);
            ranges.extend(range_of(out));
        }
    }
    if ranges.is_empty() {
        return Vec::new();
    }
    ranges.sort_unstable();
    ranges.dedup();
    let on: Vec<(VarnodeId, intb, intb)> = fd
        .vbank()
        .loc_space_ids(space)
        .into_iter()
        .filter(|&vn| fd.vbank().get(vn).is_some_and(|v| !v.is_free()))
        .filter_map(|vn| range_of(vn).map(|(lo, hi)| (vn, lo, hi)))
        .filter(|&(_, lo, hi)| ranges.iter().any(|&(rlo, rhi)| lo < rhi && rlo < hi))
        .collect();
    let carries = |code: OpCode| {
        matches!(code, OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_COPY | OpCode::CPUI_PIECE | OpCode::CPUI_SUBPIECE)
    };
    loop {
        let before = downstream.len();
        for &(vn, _, _) in &on {
            if downstream.contains(&vn) {
                continue;
            }
            let Some(def) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
                continue;
            };
            if carries(def.code()) && (0..def.num_input()).any(|k| def.get_in(k).is_some_and(|i| downstream.contains(&i))) {
                downstream.insert(vn);
            }
        }
        if downstream.len() == before {
            break;
        }
    }
    let observed = |vn: VarnodeId| {
        let carried = downstream.contains(&vn);
        fd.vbank().get(vn).is_some_and(|v| {
            v.is_input()
                || v.descend_iter().any(|u| {
                    fd.obank().get(u).is_some_and(|op| {
                        if indirects.contains(&u) {
                            return false;
                        }
                        if op.code() == OpCode::CPUI_INDIRECT {
                            return true;
                        }
                        !carried && !op.get_out().is_some_and(|o| downstream.contains(&o))
                    })
                })
        })
    };
    let survives: Vec<(intb, intb)> = on
        .iter()
        .filter(|&&(vn, _, _)| observed(vn))
        .map(|&(_, lo, hi)| (lo, hi))
        .collect();
    ranges
        .into_iter()
        .filter(|&(rlo, rhi)| !survives.iter().any(|&(lo, hi)| lo < rhi && rlo < hi))
        .collect()
}

/// Drop the guard-only hints (`guard_only_ranges`) that fall in the extent of
/// the open range below them (no other hint in between) when they are integers
/// at an element boundary no wider than an element wider than a byte: the read
/// becomes an element or a cast of one instead of a local that ends the array
/// early. An element-wide one lends the range its type when the range has
/// none. Byte ranges keep theirs, since the byte checks take the element type
/// from them. Any other guard-only hint stays, and the final layout check
/// (`guard_shortens`) withdraws the guard if it ends an array early.
fn drop_guard_only_hints(fd: &Funcdata, state: &mut MapState, space: &Rc<AddrSpace>) {
    let guard_only = fd.note_guard_only(guard_only_ranges(fd, space));
    if guard_only.is_empty() {
        return;
    }
    let is_guard_only = |h: &RangeHint| {
        h.range_type == RangeType::Fixed && guard_only.iter().any(|&(lo, hi)| lo <= h.sstart && hint_end(h) <= hi)
    };
    let hints: &[RangeHint] = state.hints_mut();
    let mut order: Vec<usize> = (0..hints.len()).collect();
    order.sort_by_key(|&k| (hints[k].sstart, k));
    let mut drop: BTreeSet<usize> = BTreeSet::new();
    let mut retype: Vec<(usize, Rc<Datatype>)> = Vec::new();
    for (pos, &k) in order.iter().enumerate() {
        let h = &hints[k];
        if !is_guard_only(h) {
            continue;
        }
        let Some(&below) = order[..pos].iter().rev().find(|&&j| !is_guard_only(&hints[j])) else {
            continue;
        };
        let start = hints[below].sstart;
        let Some(o) = order[..pos]
            .iter()
            .copied()
            .filter(|&j| hints[j].sstart == start && hints[j].range_type == RangeType::Open && hints[j].size > 0)
            .max_by_key(|&j| (hints[j].size, j))
        else {
            continue;
        };
        let open = &hints[o];
        let elem = open.size as intb;
        let fits = elem > 1
            && (h.sstart - open.sstart) % elem == 0
            && h.size as intb <= elem
            && !h.is_type_lock()
            && matches!(
                h.type_.get_metatype(),
                type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
            );
        if !fits {
            continue;
        }
        if h.size as intb == elem && open.type_.get_metatype() == type_metatype::TYPE_UNKNOWN {
            retype.push((o, Rc::clone(&h.type_)));
        }
        drop.insert(k);
    }
    for (o, ct) in retype {
        let open = &mut state.hints_mut()[o];
        if open.type_.get_metatype() == type_metatype::TYPE_UNKNOWN {
            open.type_ = ct;
        }
    }
    let mut k = 0;
    state.hints_mut().retain(|_| {
        k += 1;
        !drop.contains(&(k - 1))
    });
}

/// Does the final layout let the written-slot guard end early a local that an
/// indexed access or a walk goes through? For every LOAD or STORE whose
/// pointer is the stack base plus an index or a walk (`pointer_pieces`), the
/// local holding its lowest base must neither consist only of guard-only
/// storage while not being an array, nor be followed by guard-only storage up
/// to and including the start of the next local (a register's spill the merge
/// put elsewhere, or a local that starts guard-only): without the guard those
/// slots have no Varnode, and the range at the base runs on over them.
fn guard_shortens(
    fd: &Funcdata,
    space: &Rc<AddrSpace>,
    sb: VarnodeId,
    symbols: &[(intb, intb, Rc<Datatype>)],
    guard_only: &[(intb, intb)],
) -> bool {
    if guard_only.is_empty() {
        return false;
    }
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let only_guard = |lo: intb, hi: intb| {
        let mut covered = lo;
        let mut ranges: Vec<&(intb, intb)> = guard_only.iter().filter(|&&(a, b)| a < hi && lo < b).collect();
        ranges.sort_unstable();
        for &&(a, b) in &ranges {
            if a > covered {
                return false;
            }
            covered = covered.max(b);
        }
        covered >= hi
    };
    [OpCode::CPUI_LOAD, OpCode::CPUI_STORE].into_iter().any(|code| {
        fd.obank().iter_code(code).any(|id| {
            let Some(op) = fd.obank().get(id).filter(|o| !o.is_dead()) else {
                return false;
            };
            let Some(pieces) = op
                .get_in(1)
                .and_then(|p| pointer_pieces(fd, p, sb, 0).or_else(|| variable_walk(fd, p, sb, 0).map(|b| vec![(b, None)])))
            else {
                return false;
            };
            pieces.iter().filter(|&&(_, extra)| extra != Some(0)).any(|&(off, _)| {
                let base = sign_extend(space.wrap_offset(off) as intb, bits);
                let Some(&(s, e, ref ct)) = symbols.iter().find(|&&(s, e, _)| s <= base && base < e) else {
                    return false;
                };
                let next = symbols.iter().map(|&(s2, _, _)| s2).filter(|&s2| s2 >= e).min().unwrap_or(intb::MAX);
                (ct.get_array_base().is_none() && only_guard(s, e))
                    || guard_only.iter().any(|&(lo, hi)| lo <= next && e < hi)
            })
        })
    })
}

/// The signed stack ranges of the guard INDIRECTs `store` keeps in block `bl`.
fn kept_slots(fd: &Funcdata, store: OpId, bl: crate::context::BlockId, space: &Rc<AddrSpace>) -> Vec<(intb, intb)> {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    fd.bb_ops(bl)
        .into_iter()
        .filter_map(|id| {
            let ind = fd.obank().get(id).filter(|o| o.code() == OpCode::CPUI_INDIRECT)?;
            let iop = fd
                .vbank()
                .get(ind.get_in(1)?)
                .filter(|v| v.get_space().get_type() == spacetype::IPTR_IOP)?;
            if crate::funcdata_varnode::op_iop_decode(iop.get_addr().get_offset()) != store {
                return None;
            }
            let out = fd
                .vbank()
                .get(ind.get_out()?)
                .filter(|o| o.get_space().get_index() == space.get_index())?;
            let lo = sign_extend(out.get_addr().get_offset() as intb, bits);
            Some((lo, lo + out.get_size() as intb))
        })
        .collect()
}

/// The signed stack address an indexed store's pointer names when it is one
/// stack address plus indices, not a walk: no MULTIEQUAL on the way back to
/// the stack base, so the C prints the store through the local there
/// (`v1[i] = x`), not through a pointer variable (`*p = x`).
fn plain_index_base(fd: &Funcdata, ptr: VarnodeId, sb: VarnodeId, space: &Rc<AddrSpace>) -> Option<intb> {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    if through_walk(fd, ptr, 0) {
        return None;
    }
    match pointer_pieces(fd, ptr, sb, 0)?.as_slice() {
        [(off, _)] => Some(sign_extend(space.wrap_offset(*off) as intb, bits)),
        _ => None,
    }
}

/// Does `vn`'s pointer chain pass a MULTIEQUAL? Undecided past twelve steps
/// or the watchdog deadline, which counts as yes.
fn through_walk(fd: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    through_walk_within(fd, vn, depth, &Walk::new())
}

fn through_walk_within(fd: &Funcdata, vn: VarnodeId, depth: u32, walk: &Walk<bool>) -> bool {
    walk.at(vn, depth, true, || through_walk_step(fd, vn, depth, walk))
}

fn through_walk_step(fd: &Funcdata, vn: VarnodeId, depth: u32, walk: &Walk<bool>) -> bool {
    if depth > 12 {
        return true;
    }
    let Some(op) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
        return false;
    };
    match op.code() {
        OpCode::CPUI_MULTIEQUAL => true,
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT | OpCode::CPUI_PTRSUB => {
            op.get_in(0).is_some_and(|i| through_walk_within(fd, i, depth + 1, walk))
        }
        OpCode::CPUI_PTRADD | OpCode::CPUI_INT_ADD => (0..2).any(|k| {
            op.get_in(k).is_some_and(|i| {
                fd.vbank().get(i).is_some_and(|v| v.get_type().get_metatype() == type_metatype::TYPE_PTR || k == 0)
                    && through_walk_within(fd, i, depth + 1, walk)
            })
        }),
        _ => false,
    }
}

/// If the final layout spoils what the guard needs, mark the function to be
/// analyzed again from scratch without the guard. The guard stands
/// only when every stack access in the frame resolved, every slot a guard
/// INDIRECT still keeps (and whose value is read) is one local, every slot a
/// guard INDIRECT names inside a guarded store's reach, read or not, lies in
/// the local holding the store's base (the C writes through that local and no
/// other), that local can hold the reach (`holds_reach`), no slot that is read
/// after a store that may write it lies below the local the C names for it
/// (`v1[i - 8] = c` for the word below the array `v1`), and every guarded store piece in a float
/// reach is one local that is read only as a float: an integer read of a float
/// local prints as a cast, which converts its value.
pub(crate) fn withdraw_spoiled_guard(fd: &Funcdata) -> bool {
    if !fd.stack_store_guard() {
        return false;
    }
    if !has_byte_store(fd) && fd.indexed_guard_stores().is_empty() {
        return false;
    }
    let Some(sl) = fd.get_scope_local() else {
        return false;
    };
    let space = Rc::clone(sl.get_space_id());
    let checks = fd.store_reach_checks();
    let effects = guard_effects(fd, &space);
    let indexed = fd.indexed_guard_stores();
    if checks.floats.is_empty() && checks.reaches.is_empty() && effects.read.is_empty() && indexed.is_empty() {
        return false;
    }
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let symbols: Vec<(intb, intb, Rc<Datatype>)> = sl
        .database()
        .scope_space_local_var_specs(sl.scope_id(), space.get_index() as usize)
        .into_iter()
        .map(|(_, ct, addr, _)| {
            let off = sign_extend(addr.get_offset() as intb, bits);
            (off, off + ct.get_size() as intb, ct)
        })
        .collect();
    let locals = |lo: intb, hi: intb| -> Vec<(intb, intb)> {
        symbols
            .iter()
            .filter(|&&(s, e, _)| s < hi && lo < e)
            .map(|&(s, e, _)| (s, e))
            .collect()
    };
    let spoiled = effects
        .read
        .iter()
        .any(|&(_, (lo, hi))| locals(lo, hi).len() > 1)
        || checks.reaches.iter().any(|&(base, end)| {
            let local = symbols.iter().find(|&&(s, e, _)| s <= base && base < e);
            local.is_some_and(|(s, e, ct)| !holds_reach(ct, *s, *e, base, end))
                || effects.all.iter().any(|&(lo, hi)| {
                    lo < end && base < hi && !local.is_some_and(|&(s, e, _)| s <= lo && hi <= e)
                })
        })
        || checks
            .floats
            .iter()
            .any(|&(lo, hi)| match locals(lo, hi).as_slice() {
                [(s, e)] => !read_only_as_float(fd, &space, *s, *e),
                _ => true,
            })
        || fd.find_spacebase_input(&space).is_some_and(|sb| {
            let signed = |off| sign_extend(space.wrap_offset(off) as intb, bits);
            let misses = |store, lo, hi| {
                store_window(fd, store, &space).is_some_and(|(first, last)| hi <= signed(first) || signed(last) < lo)
            };
            let lies_below = |&(store, (lo, hi)): &(OpId, (intb, intb))| {
                named_address(fd, store, sb)
                    .filter(|&(_, least)| least.is_none_or(|least| least < 0))
                    .map(|(at, _)| signed(at))
                    .is_some_and(|at| hi <= at && !locals(at, at + 1).iter().any(|&(s, _)| s <= lo))
                    && !misses(store, lo, hi)
            };
            // Where a slot written by name is spoiled, the guard on those slots alone is as well.
            let named = |lo: intb| fd.is_named_slot(space.wrap_offset(lo as uintb));
            if fd.guards_every_slot()
                && (effects.read.iter().any(|read| {
                    let (lo, hi) = read.1;
                    named(lo) && (locals(lo, hi).len() > 1 || lies_below(read))
                }) || effects.wide.iter().any(|(&store, slots)| {
                    let slots: Vec<(intb, intb)> = slots.iter().copied().filter(|slot| named(slot.0)).collect();
                    !slots.is_empty() && !indexes_own_array(fd, store, sb, &space, &symbols, Some(&slots))
                }))
            {
                fd.spoil_named_slots();
            }
            effects.read.iter().any(lies_below)
                || indexed
                    .iter()
                    .any(|&store| !indexes_own_array(fd, store, sb, &space, &symbols, effects.wide.get(&store)))
                || guard_shortens(fd, &space, sb, &symbols, &fd.note_guard_only(guard_only_ranges(fd, &space)))
        });
    if spoiled {
        fd.spoil_stack_store_guard();
        let unfollowed = |store: &OpId| {
            let pointer = fd.obank().get(*store).filter(|op| !op.is_dead()).and_then(|op| op.get_in(1));
            pointer
                .zip(fd.find_spacebase_input(&space))
                .is_some_and(|(pointer, sb)| unfollowed_walk(fd, pointer, sb, &space).is_some())
        };
        if indexed.iter().any(unfollowed) {
            fd.note_unfollowed_store();
        }
    }
    spoiled
}

/// The stack address of the local that the C writes `store` through: the one its
/// pointer's sums start from. A join of pointers names no single local. With it the least
/// that the sums add to the address, where that is known (`least`).
fn named_address(fd: &Funcdata, store: OpId, sb: VarnodeId) -> Option<(uintb, Option<intb>)> {
    let mut cur = fd.obank().get(store)?.get_in(1)?;
    let mut sum = Some(0);
    for _ in 0..12 {
        let op = fd.obank().get(fd.vbank().get(cur)?.get_def()?)?;
        let first = op.get_in(0)?;
        cur = match op.code() {
            OpCode::CPUI_PTRSUB if first == sb => return Some((fd.vbank().get(op.get_in(1)?)?.get_offset(), sum)),
            OpCode::CPUI_INT_ADD if !comes_from(fd, first, sb) => {
                sum = add(sum, least(fd, first, 0));
                op.get_in(1)?
            }
            OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD | OpCode::CPUI_INT_ADD => {
                let scale = op.get_in(2).map_or(Some(1), |scale| least(fd, scale, 0).filter(|&scale| scale > 0));
                let term = least(fd, op.get_in(1)?, 0).zip(scale).and_then(|(term, scale)| term.checked_mul(scale));
                sum = add(sum, term);
                first
            }
            OpCode::CPUI_COPY
            | OpCode::CPUI_CAST
            | OpCode::CPUI_INDIRECT => first,
            _ => return None,
        };
    }
    None
}

fn add(a: Option<intb>, b: Option<intb>) -> Option<intb> {
    a.zip(b).and_then(|(a, b)| a.checked_add(b))
}

/// The least value of the index `vn`, as a signed number: `((a & 1) + 1) - 1` is not below 0,
/// though the constant that it ends in is. `None` where a sum may wrap.
fn least(fd: &Funcdata, vn: VarnodeId, depth: u32) -> Option<intb> {
    let value = fd.vbank().get(vn)?;
    let half = calc_mask(value.get_size()) >> 1;
    let signed = |v: &crate::varnode::Varnode| sign_extend(v.get_offset() as intb, v.get_size() * 8 - 1);
    if value.is_constant() {
        return Some(signed(value));
    }
    let bound = |vn| index_bound(fd, vn, None).filter(|&bound| bound <= half);
    let plain = || bound(vn).map(|_| 0);
    let Some(op) = value.get_def().and_then(|op| fd.obank().get(op)).filter(|_| depth < 8) else { return plain() };
    let input = op.get_in(0)?;
    let constant = || op.get_in(1).and_then(|c| fd.vbank().get(c)).filter(|c| c.is_constant());
    match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_SEXT => least(fd, input, depth + 1),
        OpCode::CPUI_INT_ZEXT => least(fd, input, depth + 1).filter(|&least| least >= 0).or_else(plain),
        code @ (OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB) => constant()
            .map(signed)
            .and_then(|c| if code == OpCode::CPUI_INT_SUB { c.checked_neg() } else { Some(c) })
            .filter(|&c| bound(input).is_some_and(|most| most.checked_add(c.max(0) as uintb).is_some_and(|sum| sum <= half)))
            .and_then(|c| add(least(fd, input, depth + 1), Some(c)))
            .or_else(plain),
        OpCode::CPUI_INT_MULT => constant()
            .map(signed)
            .filter(|&c| c > 0 && bound(input).is_some_and(|most| most.checked_mul(c as uintb).is_some_and(|v| v <= half)))
            .and_then(|c| least(fd, input, depth + 1)?.checked_mul(c))
            .or_else(plain),
        _ => plain(),
    }
}

/// Does a wider written-slot STORE write, at each stack address its pointer
/// may index from (`pointer_pieces`: one, or a choice such as `p = c ? a : b;
/// p[i] = x`), an array whose element is its own width or a part of it
/// (`*(long *)&v1[i * 8]` into a byte array), which holds every slot its guard
/// INDIRECTs keep from there to its reach? A scalar, or an array of wider
/// elements, makes the C index past the local (`(&v1)[a1] = 3`) or with the
/// wrong stride. A pointer the checks cannot follow from the stack base (a
/// choice between the frame and `alloca`'d stack) fails; a walk of variable
/// step (`variable_walk`) is followed by `guard_shortens`, and one that enters at several
/// addresses must enter arrays (`walks_arrays`). At an address of a
/// choice with no index of its own, stored through as it is (`*p = x` for `p =
/// c ? &a : &b`), one local must hold the store's bytes. A loop's pointer walk
/// (whose arrays `guard_shortens` checks), a byte store (written through a byte
/// pointer, `((char *)v1)[i]`, and checked by the byte reaches), or one no
/// longer live, passes.
fn indexes_own_array(
    fd: &Funcdata,
    store: OpId,
    sb: VarnodeId,
    space: &Rc<AddrSpace>,
    symbols: &[(intb, intb, Rc<Datatype>)],
    slots: Option<&Vec<(intb, intb)>>,
) -> bool {
    let Some(op) = fd.obank().get(store).filter(|o| !o.is_dead() && o.code() == OpCode::CPUI_STORE) else {
        return true;
    };
    let (Some(ptr), Some(width)) = (op.get_in(1), op.get_in(2).and_then(|v| fd.vbank().get(v)).map(|v| v.get_size()))
    else {
        return true;
    };
    if width <= 1 {
        return true;
    }
    let Some(pieces) = pointer_pieces(fd, ptr, sb, 0) else {
        return !comes_from(fd, ptr, sb)
            || variable_walk(fd, ptr, sb, 0).is_some()
            || (fd.stack_store_walks() != StoreWalks::Off && walks_arrays(fd, store, width, sb, space, symbols, slots));
    };
    if loop_walk(fd, ptr, 0) {
        return fd.stack_store_walks() == StoreWalks::Off
            || !pointer_walk(fd, ptr, sb, space).is_some_and(|walk| walk.leaves_window(width))
            || walks_arrays(fd, store, width, sb, space, symbols, slots);
    }
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let mut bases: Vec<(intb, Option<intb>)> = pieces
        .iter()
        .map(|&(off, extra)| (sign_extend(space.wrap_offset(off) as intb, bits), extra))
        .collect();
    bases.sort_unstable();
    let choice = through_walk(fd, ptr, 0);
    let direct = choice && is_choice(fd, ptr);
    bases.iter().enumerate().all(|(k, &(base, extra))| {
        if choice && (extra == Some(0) || (direct && extra.is_none())) {
            return symbols.iter().any(|&(s, e, _)| s <= base && base + width as intb <= e);
        }
        let end = match extra {
            Some(x) if choice => base + x + width as intb,
            _ if choice => bases.get(k + 1).map_or(intb::MAX, |&(b, _)| b),
            _ => intb::MAX,
        };
        let reached = |&&(lo, _): &&(intb, intb)| base <= lo && lo < end;
        let Some((_, e, ct)) = symbols.iter().find(|&&(s, e, _)| s <= base && base < e) else {
            return slots.is_none_or(|slots| !slots.iter().any(|slot| reached(&slot)));
        };
        ct.get_array_base()
            .is_some_and(|el| el.get_size() > 0 && el.get_size() <= width && width % el.get_size() == 0)
            && slots.is_none_or(|slots| slots.iter().filter(reached).all(|&(_, hi)| hi <= *e))
    })
}

/// Does a pointer enter its walk only at addresses of arrays, or one past the end of an
/// array it also enters inside, of elements the store's `width` is made of, which between
/// them hold every slot in `slots`? The compiler writes a wrapped pointer (`q -= n + 1` at
/// the end of `t`) as `&t[3] - n`, so a walk may start from several addresses of one
/// object; `p = c ? t : u` starts in one of two, and stays in the one it started in.
fn walks_arrays(
    fd: &Funcdata,
    store: OpId,
    width: int4,
    sb: VarnodeId,
    space: &Rc<AddrSpace>,
    symbols: &[(intb, intb, Rc<Datatype>)],
    slots: Option<&Vec<(intb, intb)>>,
) -> bool {
    let Some(PointerWalk { entries, extent, .. }) = store_walk(fd, store, sb, space) else { return false };
    let arrays: Vec<(intb, intb)> = symbols
        .iter()
        .filter(|(s, e, ct)| {
            entries.iter().any(|at| s <= at && at < e)
                && ct.get_array_base().is_some_and(|el| el.get_size() > 0 && width % el.get_size() == 0)
        })
        .map(|&(s, e, _)| (s, e))
        .collect();
    entries.iter().all(|at| arrays.iter().any(|(s, e)| s <= at && at <= e))
        && extent.is_none_or(|(lo, hi)| arrays.iter().any(|&(s, e)| s <= lo && hi + width as intb <= e))
        && slots.is_none_or(|slots| slots.iter().all(|(lo, hi)| arrays.iter().any(|(s, e)| s <= lo && hi <= e)))
}

/// What an analysis takes from the walks of its guarded stores ([`pointer_walk`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StoreWalks {
    /// Nothing: a pointer `pointer_pieces` cannot follow has no window of its own.
    #[default]
    Off,
    /// Which slots the stores may write.
    Followed,
    /// The array they may write as well ([`recover_backing`]), where the layout the code
    /// itself suggests did not hold it.
    LaidOut,
}

/// The addresses a pointer may hold: one of `entries` moved by any multiple of `stride`,
/// in bytes. A `stride` of 0 leaves it at an entry.
#[derive(Clone, Debug)]
pub(crate) struct PointerWalk {
    pub entries: Vec<intb>,
    pub stride: uintb,
    /// Of its constant steps, the longest one back is no longer than one forward, or there
    /// is none forward: slots below an entry are as near as those above. A longer step
    /// back, or one by a run-time amount, returns the pointer of a circular buffer.
    pub down: bool,
    /// The lowest and highest address it is stored through, where the loop's end tells.
    pub extent: Option<(intb, intb)>,
}

impl PointerWalk {
    /// May `width` bytes stored through the pointer touch `[lo, lo + size)`?
    pub fn touches(&self, width: int4, lo: intb, size: int4) -> bool {
        let (width, size) = (width.max(1) as intb, size.max(1) as intb);
        self.entries.iter().any(|&entry| match self.stride as intb {
            0 => entry < lo + size && lo < entry + width,
            stride => {
                let past = (lo - entry).rem_euclid(stride);
                past < width || past + size > stride
            }
        })
    }

    /// May the store write `[lo, lo + size)`? Without an extent it is taken to make
    /// `elements` steps from an entry, each no shorter than the store.
    pub fn may_write(&self, width: int4, lo: intb, size: int4, elements: intb) -> bool {
        let (bytes, bytes_read) = (width.max(1) as intb, size.max(1) as intb);
        let reach = elements * bytes.max(self.stride as intb);
        self.touches(width, lo, size)
            && match self.extent {
                Some((first, last)) => first < lo + bytes_read && lo < last + bytes,
                None => self.entries.iter().any(|&entry| {
                    let below = if self.down { reach - bytes } else { 0 };
                    lo < entry + reach && entry - below < lo + bytes_read
                }),
            }
    }

    /// Does the walk need more than the window above its pointer's one base?
    pub fn leaves_window(&self, width: int4) -> bool {
        self.down || self.stride > width.max(1) as uintb
    }
}

/// Does one window cover what is stored through `ptr`? [`pointer_pieces`] follows it, and it
/// does not move on from several addresses in a loop (`q = &t[3]; ... q = p++`): there the
/// layout may take an address inside the array for the start of another object.
pub(crate) fn has_one_window(fd: &Funcdata, ptr: VarnodeId, sb: VarnodeId) -> bool {
    pointer_pieces(fd, ptr, sb, 0).is_some_and(|pieces| pieces.len() == 1 || !loop_walk(fd, ptr, 0))
}

/// The walk of a pointer without one window ([`has_one_window`]): its step in a loop
/// depends on a condition or is not a constant, as in a circular buffer, or it starts from
/// several addresses. A plain index and a walk by one constant keep their window.
fn unfollowed_walk(fd: &Funcdata, ptr: VarnodeId, sb: VarnodeId, space: &Rc<AddrSpace>) -> Option<PointerWalk> {
    if has_one_window(fd, ptr, sb) {
        return None;
    }
    pointer_walk(fd, ptr, sb, space)
}

/// Every stack address from which `ptr` is computed by copies, merges and additions, in
/// order, and by what it moves from there. `None` when some way to it starts anywhere
/// else, or when both sides of an addition come from the stack.
///
/// A constant added on the way belongs to the address: `(c ? &a : &b) - 1` starts one
/// below each. Only where two ways to one value add different constants, as around a loop,
/// is their difference a step. Such a pointer may come back to where it started, so
/// those addresses are entries as well.
fn pointer_walk(fd: &Funcdata, ptr: VarnodeId, sb: VarnodeId, space: &Rc<AddrSpace>) -> Option<PointerWalk> {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    // Pointer arithmetic counts the space's words, a stack offset bytes.
    let word = space.get_word_size();
    let at = |off: uintb| sign_extend(space.wrap_offset(AddrSpace::address_to_byte(off, word)) as intb, bits);
    let (mut entries, mut starts) = (BTreeSet::new(), BTreeSet::new());
    let mut stride: uintb = 0;
    let (mut back, mut forward): (intb, Option<intb>) = (0, None);
    // Each value with what the way from it to `ptr` adds, and whether that is all of it.
    let mut seen: Vec<(VarnodeId, intb, bool)> = Vec::new();
    let mut work: Vec<(VarnodeId, intb, bool)> = vec![(ptr, 0, true)];
    while let Some((vn, added, all)) = work.pop() {
        if let Some((_, before, all_before)) = seen.iter_mut().find(|known| known.0 == vn) {
            let step = added.wrapping_sub(*before);
            stride = gcd(stride, step.unsigned_abs());
            // A step by a run-time amount tells no direction. The first way with
            // constants alone is followed again, as its own steps do.
            if !all {
                continue;
            }
            if *all_before {
                if step > 0 {
                    forward = Some(forward.map_or(step, |known| known.min(step)));
                } else {
                    back = back.max(-step);
                }
                continue;
            }
            (*before, *all_before) = (added, true);
        } else if seen.len() >= MAX_WALK {
            return None;
        } else {
            seen.push((vn, added, all));
        }
        if let Some(off) = frame_constant(fd, vn, sb) {
            starts.insert(at(off));
            entries.insert(at(off.wrapping_add(added as uintb)));
            continue;
        }
        let op = fd.obank().get(fd.vbank().get(vn)?.get_def()?)?;
        let (from, moved) = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => {
                work.push((op.get_in(0)?, added, all));
                continue;
            }
            // The stack pointer itself, moved by pushes: it walks no array.
            OpCode::CPUI_MULTIEQUAL if fd.vbank().get(vn)?.get_addr() == fd.vbank().get(sb)?.get_addr() => return None,
            OpCode::CPUI_MULTIEQUAL => {
                for k in 0..op.num_input() {
                    work.push((op.get_in(k)?, added, all));
                }
                continue;
            }
            OpCode::CPUI_PTRADD => {
                let scale = fd.vbank().get(op.get_in(2)?)?.get_offset();
                (op.get_in(0)?, index_term(fd, op.get_in(1)?, 0).times(scale as intb))
            }
            OpCode::CPUI_PTRSUB => (op.get_in(0)?, index_term(fd, op.get_in(1)?, 0)),
            OpCode::CPUI_INT_ADD => {
                let (a, b) = (op.get_in(0)?, op.get_in(1)?);
                match (comes_from(fd, a, sb), comes_from(fd, b, sb)) {
                    (true, false) => (a, index_term(fd, b, 0)),
                    (false, true) => (b, index_term(fd, a, 0)),
                    _ => return None,
                }
            }
            _ => return None,
        };
        stride = gcd(stride, moved.multiple);
        match frame_constant(fd, from, sb) {
            // `sp + (c - n)`: the constant names the address.
            Some(off) => {
                let start = off.wrapping_add(moved.constant as uintb);
                starts.insert(at(start));
                entries.insert(at(start.wrapping_add(added as uintb)));
            }
            None => work.push((from, added.wrapping_add(moved.constant), all && moved.multiple == 0)),
        }
    }
    if stride != 0 {
        entries.append(&mut starts);
    }
    let stride = AddrSpace::address_to_byte(stride, word);
    let down = back > 0 && forward.is_none_or(|step| back <= step);
    (!entries.is_empty()).then(|| PointerWalk { entries: entries.into_iter().collect(), stride, down, extent: None })
}

/// [`pointer_walk`] of the pointer `store` writes through, with its extent.
pub(crate) fn store_walk(fd: &Funcdata, store: OpId, sb: VarnodeId, space: &Rc<AddrSpace>) -> Option<PointerWalk> {
    let op = fd.obank().get(store)?;
    let mut walk = pointer_walk(fd, op.get_in(1)?, sb, space)?;
    walk.extent = walk_extent(fd, op.get_in(1)?, op.get_parent()?, sb);
    Some(walk)
}

/// The lowest and highest stack address a loop's pointer of constant step holds in block
/// `at`: by the address the loop ends at (`endptrbound`), or by how often it goes round.
fn walk_extent(fd: &Funcdata, ptr: VarnodeId, at: BlockId, sb: VarnodeId) -> Option<(intb, intb)> {
    use super::kuna_endptrbound::{phi_offset, walk_loop, walked_range};
    let (head, off) = phi_offset(fd, ptr)?;
    let phi = fd.vbank().get(head)?.get_def()?;
    let lp = walk_loop(fd, phi, sb)?;
    if let Some((lo, hi)) = walked_range(fd, sb, phi) {
        let field = off.rem_euclid(lp.step.abs());
        return Some((lo + field, hi - lp.step.abs() + field));
    }
    let rounds = super::kuna_counterbound::loop_visits(fd, fd.obank().get(phi)?.get_parent()?, at)?;
    let first = lp.start.checked_add(off)?;
    let last = first.checked_add(lp.step.checked_mul(intb::try_from(rounds).ok()?)?)?;
    Some((first.min(last), first.max(last)))
}

/// An index as `constant` plus some multiple of `multiple`.
#[derive(Clone, Copy)]
struct IndexTerm {
    constant: intb,
    multiple: uintb,
}

impl IndexTerm {
    fn times(self, by: intb) -> Self {
        IndexTerm { constant: self.constant.wrapping_mul(by), multiple: self.multiple.wrapping_mul(by.unsigned_abs()) }
    }
}

fn index_term(fd: &Funcdata, vn: VarnodeId, depth: u32) -> IndexTerm {
    let unknown = IndexTerm { constant: 0, multiple: 1 };
    let Some(v) = fd.vbank().get(vn) else { return unknown };
    let signed = |v: &crate::varnode::Varnode| sign_extend(v.get_offset() as intb, v.get_size() * 8 - 1);
    if v.is_constant() {
        return IndexTerm { constant: signed(v), multiple: 0 };
    }
    let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)).filter(|_| depth < 12) else { return unknown };
    let input = |k: int4| op.get_in(k).map_or(unknown, |i| index_term(fd, i, depth + 1));
    let constant = op.get_in(1).and_then(|c| fd.vbank().get(c)).filter(|c| c.is_constant());
    match (op.code(), constant) {
        (OpCode::CPUI_COPY | OpCode::CPUI_CAST, _) => input(0),
        (OpCode::CPUI_INT_ADD, _) => {
            let (a, b) = (input(0), input(1));
            IndexTerm { constant: a.constant.wrapping_add(b.constant), multiple: gcd(a.multiple, b.multiple) }
        }
        (OpCode::CPUI_INT_MULT, Some(c)) => input(0).times(signed(c)),
        (OpCode::CPUI_INT_LEFT, Some(c)) if c.get_offset() < 32 => input(0).times(1 << c.get_offset()),
        _ => unknown,
    }
}

fn gcd(a: uintb, b: uintb) -> uintb {
    let (mut a, mut b) = (a, b);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The values followed for one pointer by [`pointer_walk`].
const MAX_WALK: usize = 64;

/// The offset of `vn` from the stack base, in words, when it is one constant address.
fn frame_constant(fd: &Funcdata, vn: VarnodeId, sb: VarnodeId) -> Option<uintb> {
    let (mut cur, mut off) = (vn, 0u64);
    for _ in 0..12 {
        if cur == sb {
            return Some(off);
        }
        let op = fd.obank().get(fd.vbank().get(cur)?.get_def()?)?;
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => {}
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => {
                off = off.wrapping_add(fd.vbank().get(op.get_in(1)?).filter(|c| c.is_constant())?.get_offset());
            }
            _ => return None,
        }
        cur = op.get_in(0)?;
    }
    None
}

/// The one stack address a pointer walk of variable step starts from (`p =
/// buf; ... p += len;`), which `pointer_pieces` does not follow: a MULTIEQUAL
/// whose inputs are that address or the MULTIEQUAL itself moved by any amount,
/// plus constants added after it.
fn variable_walk(fd: &Funcdata, vn: VarnodeId, sb: VarnodeId, depth: u32) -> Option<uintb> {
    if depth > 12 {
        return None;
    }
    let op = fd.obank().get(fd.vbank().get(vn)?.get_def()?)?;
    match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => variable_walk(fd, op.get_in(0)?, sb, depth + 1),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => {
            let c = fd.vbank().get(op.get_in(1)?).filter(|c| c.is_constant())?.get_offset();
            let word = fd.get_arch().manage().get_stack_space()?.get_word_size();
            Some(variable_walk(fd, op.get_in(0)?, sb, depth + 1)?.wrapping_add(AddrSpace::address_to_byte(c, word)))
        }
        OpCode::CPUI_MULTIEQUAL => {
            let mut base: Option<uintb> = None;
            let mut stepped = false;
            for k in 0..op.num_input() {
                let input = op.get_in(k)?;
                if moves_from(fd, input, vn) {
                    stepped = true;
                    continue;
                }
                let pieces = pointer_pieces(fd, input, sb, 0)?;
                let &(off, _) = pieces.first()?;
                if pieces.iter().any(|&(o, _)| o != off) || base.is_some_and(|b| b != off) {
                    return None;
                }
                base = Some(off);
            }
            base.filter(|_| stepped)
        }
        _ => None,
    }
}

/// Is `vn`, through copies, casts and INDIRECTs, `phi` moved by any amount? With the
/// pointer walks asked for (`Funcdata::stack_store_walks`), `phi` may also be moved on
/// every path to `vn` ([`moves_on_every_path`]).
fn moves_from(fd: &Funcdata, vn: VarnodeId, phi: VarnodeId) -> bool {
    if fd.stack_store_walks() != StoreWalks::Off {
        return moves_on_every_path(fd, vn, phi);
    }
    let strip = |mut cur: VarnodeId| {
        for _ in 0..12 {
            let Some(op) = fd
                .vbank()
                .get(cur)
                .and_then(|v| v.get_def())
                .and_then(|d| fd.obank().get(d))
                .filter(|op| matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT))
            else {
                break;
            };
            match op.get_in(0) {
                Some(n) => cur = n,
                None => break,
            }
        }
        cur
    };
    let Some(op) = fd.vbank().get(strip(vn)).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
        return false;
    };
    match op.code() {
        OpCode::CPUI_PTRADD => op.get_in(0).is_some_and(|b| strip(b) == phi),
        OpCode::CPUI_INT_ADD => (0..2).any(|k| op.get_in(k).is_some_and(|b| strip(b) == phi)),
        _ => false,
    }
}

/// Is `vn` the MULTIEQUAL output `phi` moved by any amount, on every path to it? A
/// step may take several additions, and may depend on a condition (`q = p + 1; if
/// (wraps) q -= n;`), as long as each way leads back to `phi` and at least one moves it.
fn moves_on_every_path(fd: &Funcdata, vn: VarnodeId, phi: VarnodeId) -> bool {
    let mut seen = Vec::new();
    let (mut moved, mut reached) = (false, false);
    let mut work = vec![vn];
    while let Some(cur) = work.pop() {
        if cur == phi {
            reached = true;
            continue;
        }
        // An inner loop leads back to what enters it, which is followed too.
        if seen.contains(&cur) {
            continue;
        }
        if seen.len() >= MAX_MOVES {
            return false;
        }
        seen.push(cur);
        let Some(op) = fd.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
            return false;
        };
        let (Some(first), second) = (op.get_in(0), op.get_in(1)) else { return false };
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => work.push(first),
            OpCode::CPUI_MULTIEQUAL => work.extend((0..op.num_input()).filter_map(|k| op.get_in(k))),
            OpCode::CPUI_PTRADD => {
                moved = true;
                work.push(first);
            }
            OpCode::CPUI_INT_ADD => {
                // The pointer is the side that leads to `phi`; the other is the amount.
                let Some(second) = second else { return false };
                let (a, b) = (leads_to(fd, first, phi), leads_to(fd, second, phi));
                if a == b {
                    return false;
                }
                moved = true;
                work.push(if a { first } else { second });
            }
            _ => return false,
        }
    }
    moved && reached
}

/// The values one step of a pointer walk may pass.
const MAX_MOVES: usize = 24;

/// Does `vn` come from `phi` through copies, merges and additions? Undecided past
/// [`MAX_MOVES`] values, which counts as yes.
fn leads_to(fd: &Funcdata, vn: VarnodeId, phi: VarnodeId) -> bool {
    let mut seen = Vec::new();
    let mut work = vec![vn];
    while let Some(cur) = work.pop() {
        if cur == phi || seen.len() >= MAX_MOVES {
            return true;
        }
        if seen.contains(&cur) {
            continue;
        }
        seen.push(cur);
        let Some(op) = fd.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else { continue };
        let inputs = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT | OpCode::CPUI_PTRADD => 1,
            OpCode::CPUI_INT_ADD | OpCode::CPUI_MULTIEQUAL => op.num_input(),
            _ => 0,
        };
        work.extend((0..inputs).filter_map(|k| op.get_in(k)));
    }
    false
}

/// Is `vn`, through copies, casts and INDIRECTs, the output of a MULTIEQUAL:
/// a choice of addresses with no index applied after it?
fn is_choice(fd: &Funcdata, vn: VarnodeId) -> bool {
    let mut cur = vn;
    for _ in 0..12 {
        let Some(op) = fd.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
            return false;
        };
        match op.code() {
            OpCode::CPUI_MULTIEQUAL => return true,
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => match op.get_in(0) {
                Some(i) => cur = i,
                None => return false,
            },
            _ => return false,
        }
    }
    false
}

/// Does `vn`'s pointer chain pass a MULTIEQUAL one of whose inputs steps from
/// it by a constant (a loop's pointer walk)? Undecided past twelve steps or
/// the watchdog deadline, which counts as yes.
fn loop_walk(fd: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    loop_walk_within(fd, vn, depth, &Walk::new())
}

fn loop_walk_within(fd: &Funcdata, vn: VarnodeId, depth: u32, walk: &Walk<bool>) -> bool {
    walk.at(vn, depth, true, || loop_walk_step(fd, vn, depth, walk))
}

fn loop_walk_step(fd: &Funcdata, vn: VarnodeId, depth: u32, walk: &Walk<bool>) -> bool {
    if depth > 12 {
        return true;
    }
    let Some(op) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
        return false;
    };
    match op.code() {
        OpCode::CPUI_MULTIEQUAL => (0..op.num_input()).any(|k| {
            op.get_in(k).is_some_and(|i| steps_from(fd, i, vn) || loop_walk_within(fd, i, depth + 1, walk))
        }),
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT | OpCode::CPUI_PTRSUB => {
            op.get_in(0).is_some_and(|i| loop_walk_within(fd, i, depth + 1, walk))
        }
        OpCode::CPUI_PTRADD | OpCode::CPUI_INT_ADD => (0..2).any(|k| {
            op.get_in(k).is_some_and(|i| {
                fd.vbank().get(i).is_some_and(|v| v.get_type().get_metatype() == type_metatype::TYPE_PTR || k == 0)
                    && loop_walk_within(fd, i, depth + 1, walk)
            })
        }),
        _ => false,
    }
}

/// Can the local of type `ct` at `[s, e)` print the writes of a store reaching
/// `[base, end)` (`end` the top of the frame for an unbounded one)? An array of
/// bytes or of 2-, 4- or 8-byte integers or unknowns is laid out to the next
/// local and written through a byte pointer (`v1[i]`, `((char *)v1)[i]`); a
/// float local holding all of a bounded reach is written the same way and read
/// by the float checks. A 1-, 2-, 4- or 8-byte integer or unknown scalar is the
/// one-element array an open range becomes when the next local starts one
/// element above the base (`uint4 v5` below the argument an ARM `push {r0,
/// r1}` saves), and the store writes it the same way (`*(uint1 *)v2 = x` for
/// `v2 = &v5`). Any other local (a pointer, an `undefined16` array) is left to
/// the unguarded analysis: an array of wider elements prints an index the C
/// cannot express (`v1[0][i]`).
fn holds_reach(ct: &Datatype, s: intb, e: intb, base: intb, end: intb) -> bool {
    let bounded = end != intb::MAX;
    if bounded && !(s <= base && end <= e) {
        return false;
    }
    let integer = |t: &Datatype| {
        matches!(t.get_size(), 1 | 2 | 4 | 8)
            && matches!(
                t.get_metatype(),
                type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN
            )
    };
    let elem = ct.get_array_base();
    match elem.as_deref() {
        Some(el) if el.get_size() == 1 || integer(el) => true,
        None if integer(ct) => true,
        el => bounded && el.unwrap_or(ct).get_metatype() == type_metatype::TYPE_FLOAT,
    }
}

/// Does every op that reads stack bytes in `[lo, hi)` print them as their
/// bits? A float op reads a float; a COPY, INDIRECT, MULTIEQUAL or PIECE into
/// `[lo, hi)` moves or assembles them; a SUBPIECE above the low end prints as a
/// piece (`v1._6_2_`). Any other read of a variable declared float prints as a
/// cast, which converts its value (`(unsigned short)v1` of a `double v1`).
fn read_only_as_float(fd: &Funcdata, space: &Rc<AddrSpace>, lo: intb, hi: intb) -> bool {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let inside = |vn: VarnodeId| {
        fd.vbank().get(vn).is_some_and(|v| {
            if v.get_space().get_index() != space.get_index() {
                return false;
            }
            let off = sign_extend(v.get_addr().get_offset() as intb, bits);
            off < hi && lo < off + v.get_size() as intb
        })
    };
    fd.obank().iter_alive().all(|id| {
        let Some(op) = fd.obank().get(id) else {
            return true;
        };
        let read: Vec<VarnodeId> = (0..op.num_input())
            .filter_map(|k| op.get_in(k))
            .filter(|&v| inside(v))
            .collect();
        if read.is_empty() {
            return true;
        }
        match op.code() {
            OpCode::CPUI_INDIRECT
            | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_COPY
            | OpCode::CPUI_PIECE
                if op.get_out().is_some_and(inside) =>
            {
                true
            }
            OpCode::CPUI_SUBPIECE
                if op
                    .get_in(1)
                    .and_then(|c| fd.vbank().get(c))
                    .is_some_and(|c| c.get_offset() != 0) =>
            {
                true
            }
            code if code != OpCode::CPUI_FLOAT_INT2FLOAT
                && (OpCode::CPUI_FLOAT_EQUAL as u32..=OpCode::CPUI_FLOAT_ROUND as u32)
                    .contains(&(code as u32)) =>
            {
                true
            }
            _ => !read.iter().any(|&v| declared_float(fd, v)),
        }
    })
}

/// Is `vn`, or another member of its variable, typed as a float?
fn declared_float(fd: &Funcdata, vn: VarnodeId) -> bool {
    let float = |v: VarnodeId| {
        fd.vbank()
            .get(v)
            .is_some_and(|v| v.get_type().get_metatype() == type_metatype::TYPE_FLOAT)
    };
    if float(vn) {
        return true;
    }
    let Some(high) = fd
        .vbank()
        .get(vn)
        .and_then(|v| v.get_high())
        .and_then(|h| fd.high_bank().get(h))
    else {
        return false;
    };
    (0..high.num_instances()).any(|i| float(high.get_instance(i)))
}

/// What `coalesce_range` did with one reach.
enum Coalesce {
    /// The hints became one open byte array starting here.
    Array(intb),
    /// A float hint lies in this widened reach, so its hints were kept.
    Float(intb, intb),
    /// The hints were kept for another reason.
    Kept,
}

/// Replace the hints overlapping `[lo, hi)`, widened over crossing hints, with one
/// open byte array. Unless `floats_too`, a float hint keeps them.
fn coalesce_range(
    state: &mut MapState,
    space: &Rc<AddrSpace>,
    types: &dyn TypeFactory,
    lo: intb,
    hi: intb,
    floats_too: bool,
) -> Coalesce {
    let overlaps = |h: &RangeHint, lo: intb, hi: intb| {
        h.range_type != RangeType::Endpoint && h.sstart < hi && lo < hint_end(h)
    };
    let (mut lo, mut hi) = (lo, hi);
    // The length of an open hint is a guess, and no local runs past the top of the frame.
    let top = if lo < 0 { 0 } else { intb::MAX };
    loop {
        let (nlo, nhi) = state
            .hints_mut()
            .iter()
            .filter(|h| overlaps(h, lo, hi))
            .fold((lo, hi), |(l, r), h| (l.min(h.sstart), r.max(hint_end(h).min(top))));
        if (nlo, nhi) == (lo, hi) {
            break;
        }
        (lo, hi) = (nlo, nhi);
    }
    let hints = state.hints_mut();
    if !floats_too
        && hints
            .iter()
            .any(|h| overlaps(h, lo, hi) && h.type_.get_metatype() == type_metatype::TYPE_FLOAT)
    {
        return Coalesce::Float(lo, hi);
    }
    let start = space.wrap_offset(lo as uintb);
    if hi - lo > MAX_REACH || !state.covers(start, (hi - lo) as int4) {
        return Coalesce::Kept;
    }
    let hints = state.hints_mut();
    if hints
        .iter()
        .any(|h| overlaps(h, lo, hi) && h.is_type_lock())
    {
        return Coalesce::Kept;
    }
    let Some(elem) =
        byte_type(hints, lo, hi).or_else(|| types.get_base(1, type_metatype::TYPE_UNKNOWN).ok())
    else {
        return Coalesce::Kept;
    };
    hints.retain(|h| !overlaps(h, lo, hi));
    hints.push(RangeHint::new(
        start,
        1,
        lo,
        elem,
        0,
        RangeType::Open,
        (hi - lo - 1) as int4,
    ));
    Coalesce::Array(lo)
}

/// The end of a hint, counting an open hint's indexed elements.
fn hint_end(h: &RangeHint) -> intb {
    let end = h.sstart.wrapping_add(h.size as intb);
    if h.range_type != RangeType::Open || h.highind < 0 {
        return end;
    }
    let elems = (h.highind as intb + 1).saturating_mul(h.type_.get_align_size().max(1) as intb);
    end.max(h.sstart.saturating_add(elems))
}

/// The most specific one-byte integer type a fixed hint in `[lo, hi)` carries.
fn byte_type(hints: &[RangeHint], lo: intb, hi: intb) -> Option<Rc<Datatype>> {
    let mut elem: Option<Rc<Datatype>> = None;
    for h in hints {
        if h.sstart < lo
            || h.sstart >= hi
            || h.type_.get_size() != 1
            || h.range_type != RangeType::Fixed
        {
            continue;
        }
        if !matches!(
            h.type_.get_metatype(),
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT
        ) {
            continue;
        }
        if elem
            .as_ref()
            .is_none_or(|e| h.type_.type_order(e).is_ok_and(|o| o < 0))
        {
            elem = Some(Rc::clone(&h.type_));
        }
    }
    elem
}

/// Does the function store a single byte anywhere?
fn has_byte_store(fd: &Funcdata) -> bool {
    fd.obank().iter_code(OpCode::CPUI_STORE).any(|id| {
        fd.obank()
            .get(id)
            .and_then(|op| op.get_in(2))
            .and_then(|v| fd.vbank().get(v))
            .is_some_and(|v| v.get_size() == 1)
    })
}

/// Does the pointer of one of the byte `stores`, or of another LOAD or STORE
/// in the frame, come from the stack base along a path `pointer_pieces` cannot
/// resolve, or choose between stack addresses too far apart to fold?
pub(crate) fn frame_unresolved(fd: &Funcdata, space: &Rc<AddrSpace>, stores: &[OpId]) -> bool {
    let Some(sb) = fd.find_spacebase_input(space) else {
        return false;
    };
    stores.iter().any(|&store| {
        store_pieces(fd, store, sb, space)
            .is_none_or(|pieces| pieces.len() > 1 && store_reach(&pieces).is_none())
    }) || has_unresolved_frame_access(fd, sb)
}

/// The slots a guard keeps byte stores' effects on.
#[derive(Default)]
struct GuardEffects {
    /// The byte STOREs a guard INDIRECT names as its effect.
    stores: BTreeSet<OpId>,
    /// The signed stack ranges `[lo, hi)` of those INDIRECTs, and of the
    /// INDIRECTs of the wider written-slot STOREs, whose value is read, each
    /// with its STORE.
    read: Vec<(OpId, (intb, intb))>,
    /// The signed stack ranges of all of them.
    all: Vec<(intb, intb)>,
    /// The ranges each wider written-slot STORE's INDIRECTs name.
    wide: std::collections::BTreeMap<OpId, Vec<(intb, intb)>>,
}

/// The guard INDIRECTs on `space` whose effect is a byte STORE or a wider
/// STORE heritage guarded a written stack range against
/// (`Funcdata::indexed_guard_stores`).
fn guard_effects(fd: &Funcdata, space: &Rc<AddrSpace>) -> GuardEffects {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let mut effects = GuardEffects::default();
    let indexed = fd.indexed_guard_stores();
    for id in fd.obank().iter_alive() {
        let Some(op) = fd
            .obank()
            .get(id)
            .filter(|o| o.code() == OpCode::CPUI_INDIRECT)
        else {
            continue;
        };
        let Some(out_id) = op.get_out() else {
            continue;
        };
        let Some(out) = fd
            .vbank()
            .get(out_id)
            .filter(|o| o.get_space().get_index() == space.get_index())
        else {
            continue;
        };
        let Some(iop) = op
            .get_in(1)
            .and_then(|v| fd.vbank().get(v))
            .filter(|v| v.get_space().get_type() == spacetype::IPTR_IOP)
        else {
            continue;
        };
        let store = crate::funcdata_varnode::op_iop_decode(iop.get_addr().get_offset());
        let Some(width) = fd
            .obank()
            .get(store)
            .filter(|s| s.code() == OpCode::CPUI_STORE && !s.is_dead())
            .and_then(|s| s.get_in(2))
            .and_then(|v| fd.vbank().get(v))
            .map(|v| v.get_size())
        else {
            continue;
        };
        if width != 1 && !indexed.contains(&store) {
            continue;
        }
        let lo = sign_extend(out.get_addr().get_offset() as intb, bits);
        let range = (lo, lo + out.get_size() as intb);
        if width == 1 {
            effects.stores.insert(store);
        } else {
            effects.wide.entry(store).or_default().push(range);
        }
        if is_read(fd, out_id) {
            effects.read.push((store, range));
        }
        effects.all.push(range);
    }
    effects
}

/// Does an op other than an INDIRECT or MULTIEQUAL read `vn`, or the value of
/// one that carries it on? Undecided past 256 values, which counts as yes.
pub(crate) fn is_read(fd: &Funcdata, vn: VarnodeId) -> bool {
    let mut seen = BTreeSet::new();
    let mut work = vec![vn];
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > 256 {
            return true;
        }
        let Some(value) = fd.vbank().get(v) else {
            continue;
        };
        for use_op in value.descend_iter() {
            let Some(op) = fd.obank().get(use_op) else {
                continue;
            };
            if !matches!(op.code(), OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL) {
                return true;
            }
            work.extend(op.get_out());
        }
    }
    false
}

/// The bytes `[base, end)` each wider written-slot STORE with a bounded index
/// (`store_window`) may write, which the layout must keep in the local at its
/// base: from its pointer's lowest base (its lowest guarded slot when the
/// pointer does not resolve) to the end of its bound or of its furthest
/// guarded slot. A store whose index has no bound, such as a zeroing loop's
/// pointer walk, writes through a pointer the C prints as one, not through
/// the local, and its guarded slots are checked only for being whole locals.
fn wide_reaches(fd: &Funcdata, space: &Rc<AddrSpace>, sb: VarnodeId, effects: &GuardEffects) -> Vec<(intb, intb)> {
    let bits = space.get_addr_size() as int4 * 8 - 1;
    effects
        .wide
        .iter()
        .filter_map(|(&store, slots)| {
            let slot_lo = slots.iter().map(|&(lo, _)| lo).min()?;
            let slot_hi = slots.iter().map(|&(_, hi)| hi).max()?;
            let op = fd.obank().get(store)?;
            let base = pointer_pieces(fd, op.get_in(1)?, sb, 0)
                .and_then(|pieces| pieces.iter().map(|&(off, _)| sign_extend(space.wrap_offset(off) as intb, bits)).min())
                .unwrap_or(slot_lo);
            let bound = sign_extend(store_window(fd, store, space)?.1 as intb, bits) + 1;
            Some((base.min(slot_lo), bound.max(slot_hi)))
        })
        .collect()
}

/// The signed stack bytes `[lo, hi)` a byte store may write, `hi` unknown when
/// an index is not bounded, one piece per stack address its pointer chooses
/// between.
fn store_pieces(
    fd: &Funcdata,
    store: OpId,
    sb: VarnodeId,
    space: &Rc<AddrSpace>,
) -> Option<Vec<(intb, Option<intb>)>> {
    let op = fd.obank().get(store).filter(|o| !o.is_dead())?;
    if fd.vbank().get(op.get_in(2)?)?.get_size() != 1 {
        return None;
    }
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let pieces = pointer_pieces(fd, op.get_in(1)?, sb, 0)?;
    Some(
        pieces
            .into_iter()
            .map(|(off, extra)| {
                let lo = sign_extend(space.wrap_offset(off) as intb, bits);
                (lo, extra.map(|e| lo + e + 1))
            })
            .collect(),
    )
}

/// The bases of an indexed store's open ranges and, when its indices are
/// bounded, the span of the bytes it may write. A store to one fixed byte has
/// none.
fn store_reach(pieces: &[(intb, Option<intb>)]) -> Option<(Vec<intb>, Option<(intb, intb)>)> {
    if let [(lo, hi)] = pieces {
        return (*hi != Some(lo + 1)).then(|| (vec![*lo], hi.map(|hi| (*lo, hi))));
    }
    let lo = pieces.iter().map(|&(lo, _)| lo).min()?;
    match pieces.iter().map(|&(_, hi)| hi).collect::<Option<Vec<_>>>() {
        Some(his) => {
            let hi = his.into_iter().max()?;
            (hi - lo <= MAX_REACH).then(|| (vec![lo], Some((lo, hi))))
        }
        None => Some((pieces.iter().map(|&(lo, _)| lo).collect(), None)),
    }
}

/// `vn` as the stack base plus a constant plus a non-negative extra, which is
/// `None` when an index's bound (`index_bound` under `stackstoreguard`, its
/// known-bits mask otherwise) does not bound it. The extra starts
/// at the address the pointer names, since the C prints the access from there.
/// A phi of different stack addresses gives one such piece per address.
/// Each value is walked once (`Walk`); past the watchdog deadline the walk
/// gives `None`.
pub(crate) fn pointer_pieces(
    fd: &Funcdata,
    vn: VarnodeId,
    sb: VarnodeId,
    depth: u32,
) -> Option<Vec<(uintb, Option<intb>)>> {
    let mut pieces = pieces_within(fd, vn, sb, depth, &Walk::new())?;
    // The pointer expression counts words. All consumers compare with byte
    // offsets of stack symbols and add access widths measured in bytes.
    let word = fd.get_arch().manage().get_stack_space()?.get_word_size();
    if word != 1 {
        for (base, span) in &mut pieces {
            *base = AddrSpace::address_to_byte(*base, word);
            *span = span.map(|n| AddrSpace::address_to_byte_int(n, word));
        }
    }
    Some(pieces)
}

type Pieces = Option<Vec<(uintb, Option<intb>)>>;

fn pieces_within(fd: &Funcdata, vn: VarnodeId, sb: VarnodeId, depth: u32, memo: &Walk<Pieces>) -> Pieces {
    memo.at(vn, depth, None, || pieces_step(fd, vn, sb, depth, memo))
}

fn pieces_step(fd: &Funcdata, vn: VarnodeId, sb: VarnodeId, depth: u32, memo: &Walk<Pieces>) -> Pieces {
    if vn == sb {
        return Some(vec![(0, Some(0))]);
    }
    if depth > 12 {
        return None;
    }
    let op = fd.obank().get(fd.vbank().get(vn)?.get_def()?)?;
    match op.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => {
            pieces_within(fd, op.get_in(0)?, sb, depth + 1, memo)
        }
        OpCode::CPUI_MULTIEQUAL => {
            let mut walk = false;
            let mut pieces: Vec<(uintb, Option<intb>)> = Vec::new();
            for k in 0..op.num_input() {
                let input = op.get_in(k)?;
                if steps_from(fd, input, vn) {
                    walk = true;
                    continue;
                }
                let Some(found) = pieces_within(fd, input, sb, depth + 1, memo) else {
                    if comes_from(fd, input, sb) {
                        return None;
                    }
                    continue;
                };
                for piece in found {
                    if !pieces.contains(&piece) {
                        pieces.push(piece);
                    }
                }
            }
            let &(first, _) = pieces.first()?;
            if pieces.iter().all(|&(off, _)| off == first) {
                return Some(vec![(first, None)]);
            }
            if pieces.len() > MAX_PIECES {
                return None;
            }
            if walk {
                for piece in &mut pieces {
                    piece.1 = None;
                }
                pieces.sort_unstable();
                pieces.dedup();
            }
            Some(pieces)
        }
        OpCode::CPUI_PTRSUB => {
            let c = fd
                .vbank()
                .get(op.get_in(1)?)
                .filter(|c| c.is_constant())?
                .get_offset();
            let pieces = pieces_within(fd, op.get_in(0)?, sb, depth + 1, memo)?;
            Some(
                pieces
                    .into_iter()
                    .map(|(off, extra)| (off.wrapping_add(c), extra))
                    .collect(),
            )
        }
        OpCode::CPUI_PTRADD | OpCode::CPUI_INT_ADD => {
            let scale = match op.code() {
                OpCode::CPUI_PTRADD => fd.vbank().get(op.get_in(2)?)?.get_offset(),
                _ => 1,
            };
            let (pieces, term) = match pieces_within(fd, op.get_in(0)?, sb, depth + 1, memo) {
                Some(base) => (base, op.get_in(1)?),
                None if op.code() == OpCode::CPUI_INT_ADD => (
                    pieces_within(fd, op.get_in(1)?, sb, depth + 1, memo)?,
                    op.get_in(0)?,
                ),
                None => return None,
            };
            let t = fd.vbank().get(term)?;
            if t.is_constant() {
                let c = t.get_offset().wrapping_mul(scale);
                return Some(
                    pieces
                        .into_iter()
                        .map(|(off, extra)| (off.wrapping_add(c), extra))
                        .collect(),
                );
            }
            // A sum with the stack base itself has the frame address in its index: `sb + (i - 12)`.
            let folded = (pieces == [(0, Some(0))]).then(|| constant_term(fd, term)).flatten();
            let (index, moved, bias) = match folded {
                Some((index, c)) => (index, (c as uintb).wrapping_mul(scale), 0),
                None => offset_index(fd, term).map_or((term, 0, 0), |(index, bias)| (index, 0, bias)),
            };
            let bound = if fd.stack_store_guard() {
                index_bound(fd, index, op.get_parent())?
            } else {
                fd.vbank().get(index)?.get_nz_mask()
            };
            let span = bound
                .checked_add(bias)
                .and_then(|m| m.checked_mul(scale))
                .filter(|&s| s < MAX_REACH as uintb)
                .map(|s| s as intb);
            Some(
                pieces
                    .into_iter()
                    .map(|(off, extra)| (off.wrapping_add(moved), extra.zip(span).map(|(e, s)| e + s)))
                    .collect(),
            )
        }
        _ => None,
    }
}

/// The largest value `vn` may hold: its known-bits mask, or less than the
/// divisor of an unsigned remainder it copies or extends (sign-extends only
/// while the remainder stays below the sign bit), times any constant it is
/// multiplied or shifted by. A right shift, mask, non-wrapping constant
/// addition or low piece of a bounded value, and a counted loop's counter
/// (`kuna_counterbound.rs`), bound it too, as block `at` sees it.
fn index_bound(fd: &Funcdata, vn: VarnodeId, at: Option<BlockId>) -> Option<uintb> {
    index_bound_at(fd, vn, at, 0)
}

fn index_bound_at(fd: &Funcdata, vn: VarnodeId, at: Option<BlockId>, depth: u32) -> Option<uintb> {
    let value = fd.vbank().get(vn)?;
    let mask = value.get_nz_mask();
    let full = calc_mask(value.get_size());
    let mut cur = vn;
    let mut sign_bit = uintb::MAX;
    for _ in 0..4 {
        let Some(op) = fd.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
            break;
        };
        match (op.code(), op.get_in(0)) {
            (OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT, Some(input)) => cur = input,
            (OpCode::CPUI_INT_SEXT, Some(input)) => {
                let bits = fd.vbank().get(input).map_or(0, |v| v.get_size() as u32 * 8);
                sign_bit = sign_bit.min(1u64.checked_shl(bits.saturating_sub(1)).unwrap_or(uintb::MAX));
                cur = input;
            }
            (OpCode::CPUI_INT_REM, _) => {
                let divisor = op
                    .get_in(1)
                    .and_then(|c| fd.vbank().get(c))
                    .filter(|c| c.is_constant())
                    .map_or(0, |c| c.get_offset());
                return Some(if divisor == 0 || divisor - 1 >= sign_bit { mask } else { mask.min(divisor - 1) });
            }
            (OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_LEFT, Some(input)) if depth < 4 && sign_bit == uintb::MAX => {
                let Some(c) = op.get_in(1).and_then(|c| fd.vbank().get(c)).filter(|c| c.is_constant()) else {
                    break;
                };
                let scaled = index_bound_at(fd, input, at, depth + 1).and_then(|b| match op.code() {
                    OpCode::CPUI_INT_MULT => b.checked_mul(c.get_offset()),
                    _ => u32::try_from(c.get_offset())
                        .ok()
                        .filter(|&s| s < 64 && b.leading_zeros() > s)
                        .map(|s| b << s),
                });
                return Some(scaled.filter(|&b| b <= full).map_or(mask, |b| b.min(mask)));
            }
            (
                OpCode::CPUI_INT_RIGHT
                | OpCode::CPUI_INT_SRIGHT
                | OpCode::CPUI_INT_AND
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_SUBPIECE,
                Some(input),
            ) if depth < 4 => {
                let Some(b) = op_bound(fd, op, input, at, depth) else {
                    break;
                };
                return Some(if b >= sign_bit { mask } else { b.min(mask) });
            }
            (OpCode::CPUI_LZCOUNT, Some(input)) => {
                let bits = fd.vbank().get(input).map_or(mask, |v| v.get_size() as uintb * 8);
                return Some(if bits >= sign_bit { mask } else { mask.min(bits) });
            }
            (OpCode::CPUI_MULTIEQUAL, _) => {
                let Some(b) = super::kuna_counterbound::counter_bound(fd, cur, at) else {
                    break;
                };
                return Some(if b >= sign_bit { mask } else { b.min(mask) });
            }
            _ => break,
        }
    }
    Some(mask)
}

/// The largest value `op` makes of `input`, which `index_bound` bounds: a
/// right shift by a constant (an arithmetic one of a value below its sign
/// bit), a mask by a constant, the addition of a constant that cannot wrap,
/// or the low piece of a value that fits the piece.
fn op_bound(
    fd: &Funcdata,
    op: &crate::op::PcodeOp,
    input: VarnodeId,
    at: Option<BlockId>,
    depth: u32,
) -> Option<uintb> {
    let out_full = calc_mask(fd.vbank().get(op.get_out()?)?.get_size());
    let c = fd.vbank().get(op.get_in(1)?).filter(|c| c.is_constant())?.get_offset();
    let b = index_bound_at(fd, input, at, depth + 1)?;
    let shifted = || u32::try_from(c).ok().and_then(|s| b.checked_shr(s)).unwrap_or(0);
    match op.code() {
        OpCode::CPUI_INT_RIGHT => Some(shifted()),
        OpCode::CPUI_INT_SRIGHT => (b <= out_full >> 1).then(shifted),
        OpCode::CPUI_INT_AND => Some(max_and(b, c)),
        OpCode::CPUI_INT_ADD => b.checked_add(c).filter(|&v| v <= out_full),
        OpCode::CPUI_SUBPIECE => (c == 0 && b <= out_full).then_some(b),
        _ => None,
    }
}

/// The largest `x & mask` for any `x <= bound`: `bound` itself, or `bound`
/// with one of its set bits cleared and every lower bit free.
fn max_and(bound: uintb, mask: uintb) -> uintb {
    let mut best = bound & mask;
    for k in 0..uintb::BITS {
        let bit = 1 << k;
        if bound & bit != 0 {
            best = best.max((bound & mask & !(bit | (bit - 1))) | (mask & (bit - 1)));
        }
    }
    best
}

/// The stack bytes `[lo, last]`, as offsets in `space`, an indexed STORE of
/// any width may write: its pointer is the stack base plus constants plus
/// indices that `index_bound` bounds, at one address or a choice of close ones.
pub(crate) fn store_window(fd: &Funcdata, store: OpId, space: &Rc<AddrSpace>) -> Option<(uintb, uintb)> {
    let sb = fd.find_spacebase_input(space)?;
    let op = fd.obank().get(store).filter(|o| !o.is_dead() && o.code() == OpCode::CPUI_STORE)?;
    let width = fd.vbank().get(op.get_in(2)?)?.get_size().max(1) as intb;
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let pieces = pointer_pieces(fd, op.get_in(1)?, sb, 0)?;
    let mut span: Option<(intb, intb)> = None;
    for (off, extra) in pieces {
        let lo = sign_extend(space.wrap_offset(off) as intb, bits);
        let last = lo + extra? + width - 1;
        span = Some(span.map_or((lo, last), |(l, h)| (l.min(lo), h.max(last))));
    }
    let (lo, last) = span.filter(|&(lo, last)| last - lo < MAX_REACH)?;
    Some((space.wrap_offset(lo as uintb), space.wrap_offset(last as uintb)))
}

/// `vn` as `index + c` for a small non-negative constant `c`, which is at most
/// `c` plus the index's known-bits mask.
fn offset_index(fd: &Funcdata, vn: VarnodeId) -> Option<(VarnodeId, uintb)> {
    let (index, c) = constant_term(fd, vn)?;
    (0..MAX_REACH).contains(&c).then_some((index, c as uintb))
}

/// `vn` as `index + c` for a constant `c`.
fn constant_term(fd: &Funcdata, vn: VarnodeId) -> Option<(VarnodeId, intb)> {
    let op = fd.obank().get(fd.vbank().get(vn)?.get_def()?)?;
    let c = fd.vbank().get(op.get_in(1)?).filter(|c| c.is_constant() && op.code() == OpCode::CPUI_INT_ADD)?;
    Some((op.get_in(0)?, sign_extend(c.get_offset() as intb, c.get_size() * 8 - 1)))
}

/// The one stack address that the pointer of `store` adds its indices to, as an offset in `space`.
pub(crate) fn store_base(fd: &Funcdata, store: OpId, space: &Rc<AddrSpace>) -> Option<uintb> {
    let ptr = fd.obank().get(store)?.get_in(1)?;
    match pointer_pieces(fd, ptr, fd.find_spacebase_input(space)?, 0)?.as_slice() {
        [(off, _)] => Some(space.wrap_offset(*off)),
        _ => None,
    }
}

/// Does some LOAD or STORE address come from the stack base `sb` along a path
/// `pointer_pieces` cannot resolve?
fn has_unresolved_frame_access(fd: &Funcdata, sb: VarnodeId) -> bool {
    [OpCode::CPUI_LOAD, OpCode::CPUI_STORE]
        .into_iter()
        .any(|code| {
            fd.obank().iter_code(code).any(|id| {
                fd.obank()
                    .get(id)
                    .filter(|op| !op.is_dead())
                    .and_then(|op| op.get_in(1))
                    .is_some_and(|ptr| {
                        comes_from(fd, ptr, sb) && pointer_pieces(fd, ptr, sb, 0).is_none()
                    })
            })
        })
}

/// Does `vn` reach `sb` through address arithmetic? Undecided past 64 values,
/// which counts as yes.
fn comes_from(fd: &Funcdata, vn: VarnodeId, sb: VarnodeId) -> bool {
    let mut seen = BTreeSet::new();
    let mut work = vec![vn];
    while let Some(v) = work.pop() {
        if v == sb {
            return true;
        }
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > 64 {
            return true;
        }
        let Some(op) = fd
            .vbank()
            .get(v)
            .and_then(|v| v.get_def())
            .and_then(|d| fd.obank().get(d))
        else {
            continue;
        };
        if matches!(
            op.code(),
            OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_INDIRECT
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_PTRSUB
                | OpCode::CPUI_PTRADD
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_INT_OR
                | OpCode::CPUI_INT_XOR
                | OpCode::CPUI_INT_AND
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_SUBPIECE
                | OpCode::CPUI_PIECE
                | OpCode::CPUI_SEGMENTOP
        ) {
            let inputs = if op.code() == OpCode::CPUI_INDIRECT {
                1
            } else {
                op.num_input()
            };
            work.extend((0..inputs).filter_map(|k| op.get_in(k)));
        }
    }
    false
}

/// Is `vn` the phi output `phi` plus a constant (a pointer walk's back edge)?
fn steps_from(fd: &Funcdata, vn: VarnodeId, phi: VarnodeId) -> bool {
    let Some(op) = fd
        .vbank()
        .get(moved_from(fd, vn))
        .and_then(|v| v.get_def())
        .and_then(|d| fd.obank().get(d))
    else {
        return false;
    };
    let constant = |k: int4| {
        op.get_in(k)
            .and_then(|v| fd.vbank().get(v))
            .is_some_and(|v| v.is_constant())
    };
    matches!(op.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD)
        && op.get_in(0).is_some_and(|base| moved_from(fd, base) == phi)
        && constant(1)
}

/// The value `vn` copies, through COPYs and the INDIRECTs a guard or a call
/// puts on a pointer kept in memory.
fn moved_from(fd: &Funcdata, vn: VarnodeId) -> VarnodeId {
    let mut cur = vn;
    for _ in 0..12 {
        let next = fd
            .vbank()
            .get(cur)
            .and_then(|v| v.get_def())
            .and_then(|d| fd.obank().get(d))
            .filter(|op| matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT))
            .and_then(|op| op.get_in(0));
        match next {
            Some(n) => cur = n,
            None => break,
        }
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::{max_and, PointerWalk};

    #[test]
    fn a_stride_leaves_the_bytes_between_its_steps_alone() {
        // 8 bytes at -0x80 and every 16 after it.
        let walk = PointerWalk { entries: vec![-0x80], stride: 16, down: false, extent: None };
        assert!(walk.touches(8, -0x80, 8) && walk.touches(8, -0x20, 1));
        assert!(!walk.touches(8, -0x52, 2) && !walk.touches(8, -0x78, 8));
        assert!(walk.touches(8, -0x74, 8), "runs into the next step");
        assert!(walk.touches(8, -0x90, 4), "the pointer may also move down");
        let still = PointerWalk { entries: vec![-0x80, -0x60], stride: 0, down: false, extent: None };
        assert!(still.touches(4, -0x5e, 2) && !still.touches(4, -0x70, 4));
        assert!(PointerWalk { entries: vec![-7], stride: 1, down: false, extent: None }.touches(1, 40, 1));
    }

    #[test]
    fn max_and_is_the_largest_masked_value() {
        for bound in 0..64u64 {
            for mask in 0..64u64 {
                let want = (0..=bound).map(|x| x & mask).max().unwrap();
                assert_eq!(max_and(bound, mask), want, "bound {bound} mask {mask}");
            }
        }
        // ((i + 1) >> 1) & ~3 for i <= 62: an int element index times four.
        assert_eq!(max_and(31, 0x7fff_fffc), 28);
    }

    #[test]
    fn a_window_holds_four_steps_however_long_they_are() {
        // The int at offset 4 of each 16 bytes.
        let up = PointerWalk { entries: vec![-0x44], stride: 16, down: false, extent: None };
        for step in 0..4 {
            assert!(up.may_write(4, -0x44 + 16 * step, 4, 4), "step {step}");
        }
        assert!(!up.may_write(4, -0x04, 4, 4) && !up.may_write(4, -0x54, 4, 4) && !up.may_write(4, -0x40, 4, 4));
        let down = PointerWalk { entries: vec![-0xc], stride: 4, down: true, extent: None };
        assert!(down.may_write(4, -0x18, 4, 4) && !down.may_write(4, -0x1c, 4, 4));
        assert!(!PointerWalk { down: false, ..down }.may_write(4, -0x10, 4, 4));
        // A known end leaves out what lies behind it.
        let known = PointerWalk { extent: Some((-0x44, -0x24)), ..up };
        assert!(known.may_write(4, -0x24, 4, 4) && !known.may_write(4, -0x14, 4, 4));
    }
}
