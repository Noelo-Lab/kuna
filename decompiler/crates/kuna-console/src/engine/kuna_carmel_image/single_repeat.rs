//! Planned wide REP resumes after three issues, but its end is a fetch address.

use kuna_base::error::KunaResult;

use super::{FETCH, Fetch};

pub(super) const DIRECT: &str = "carmel_direct_repeat";
pub(super) const SELECTOR_SAFE: &str = "carmel_repeat_selector_safe";
pub(super) const DATA_STOP: &str = "carmel_horizon_repeat_mapped";

pub(super) fn data_stop_pair(&[a, b, _, d, e, f]: &Fetch) -> bool {
    // Compact immediate REP and the sequential short EXTRACTZ destination
    // R2-- with A3H and the long R5++ descriptor.
    a == 0xab && b & 0xfc == 0xc0 && [d, e, f] == [0x36, 0xbd, 0x7a]
}

pub(super) fn data_stop_window(
    start: u64, mut fetch_at: impl FnMut(u64) -> KunaResult<Option<Fetch>>,
) -> KunaResult<bool> {
    const IDLE: Fetch = [0x2b, 0xec, 0, 0x2b, 0xec, 0];
    // Two post-REP fetches are prefetched before the stop. Do not infer
    // their harmlessness (or their presence) merely from the REP encoding.
    Ok(fetch_at(start)?.is_some_and(|fetch| data_stop_pair(&fetch))
        && fetch_at(start + FETCH)? == Some(IDLE)
        && fetch_at(start + 2 * FETCH)? == Some(IDLE))
}

pub(super) struct DirectRepeat {
    delay: u8,
    pub(super) selector_count: bool,
}

impl DirectRepeat {
    pub(super) fn parse(fetch: &Fetch) -> Option<Self> {
        if fetch[3] != 0xcf {
            return None;
        }
        let direct = fetch[0] == 0xb8 && fetch[4] & 0xc3 == 0 && fetch[5] == 0;
        let long_data = matches!(fetch[0], 0x44 | 0x54 | 0x74) && fetch[4] & 0xc7 == 2 && fetch[5] == 0x81;
        let r0_address = matches!((fetch[0], fetch[4] & !0x38, fetch[5]), (0x80, 4, 0) | (0x90, 4, 0 | 1));
        let selector_count = fetch[4] & 0xc4 == 4 && fetch[5] & 2 != 0
            && (fetch[0] & 0x80 != 0 || fetch[0] & 0x40 != 0);
        (direct || long_data || r0_address || selector_count)
            .then(|| Self { delay: (fetch[4] >> 3) & 7, selector_count })
    }

    /// Zero is reserved for an unresolved layout. Value one has no backedge;
    /// larger values are one plus the number of replayed issues.
    pub(super) fn plan(&self, start: u64, issue_size: impl Fn(u64) -> Option<u64>) -> Option<u32> {
        let mut first = start + FETCH;
        for _ in 0..3 {
            first += issue_size(first)?;
        }
        let end = start + (u64::from(self.delay) + 1) * FETCH;
        if self.delay < 2 || end < first {
            issue_size(first)?;
            return Some(1);
        }
        let mut pc = first;
        let mut body = 1;
        while pc <= end {
            pc += issue_size(pc)?;
            body += 1;
        }
        Some(body)
    }
}
