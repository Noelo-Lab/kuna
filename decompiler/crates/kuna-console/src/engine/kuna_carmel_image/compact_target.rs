//! Invert verifier-compacted GOTO edges without changing CODE addresses or listing text.

use super::{Fetch, Framing, SLOT, paint};

const KIND: &str = "carmel_compact_relative_kind";
const TARGET: &str = "carmel_compact_relative_target";
const MAPPED: u32 = 1;
const UNRESOLVED: u32 = 2;
const WORD_MASK: u64 = 0xff_ffff;

pub(super) const TRAP: &str = "carmel_compact_trap";

fn low_increment(slot: &[u8]) -> bool {
    let word = u32::from_be_bytes([0, slot[0] & 0x7f, slot[1], slot[2]]);
    (0..6).any(|i| word == 0x21_ac20 + 0x42 * i)
}

pub(super) fn trap_prefix(fetch: &Fetch) -> bool {
    fetch[0] & 0x80 != 0 && fetch[3..] == [0x23, 0x44, 0x91] && low_increment(&fetch[..3])
}

/// A proved removed right slot shifts the stacked IP, but neither the
/// physical trap owner nor its odd successor may move.
pub(super) fn trap_link(fetch: &Fetch, next: &Fetch) -> bool {
    *fetch == [0x2b, 0xd0, 2, 0x2b, 0xec, 0]
        && next[0] & 0x80 != 0 && next[3] & 0x80 == 0
        && low_increment(&next[..3]) && low_increment(&next[3..])
}

pub(super) fn logical_target(source: u64, fetch: &Fetch) -> Option<u64> {
    const NOP: [u8; 3] = [0x2b, 0xec, 0];
    let word = if fetch[3..] == NOP {
        &fetch[..3]
    } else if fetch[..3] == NOP {
        &fetch[3..]
    } else {
        return None;
    };
    let word = u32::from_be_bytes([0, word[0], word[1], word[2]]);
    // Immediate compact GOTO, no predicates or delay; the peer is inert.
    if word & 0xff_e007 != 0x2b_0000 {
        return None;
    }
    let delta = i64::from((word as i32) << 19 >> 22);
    // Both lanes use the encoded fetch address as their displacement base.
    Some(((source / SLOT).wrapping_add_signed(delta) & WORD_MASK) * SLOT)
}

pub(super) fn paint_extent(
    result: &mut Framing,
    end: u64,
    logical_omissions: &[u64],
    relative_gotos: Vec<(u64, u64)>,
) {
    if logical_omissions.is_empty() {
        return;
    }
    for (source, logical) in relative_gotos {
        // Omission i at physical p has logical address p - i * SLOT.
        let removed = logical_omissions.partition_point(|&omitted| omitted <= logical);
        if removed == 0 {
            continue;
        }
        let canonical = logical + removed as u64 * SLOT;
        if canonical < end && result.issue_size_at(canonical).is_some() {
            paint(&mut result.specializations, KIND, source, MAPPED);
            paint(&mut result.specializations, TARGET, source, (canonical / SLOT) as u32);
        } else {
            paint(&mut result.specializations, KIND, source, UNRESOLVED);
        }
    }
}
