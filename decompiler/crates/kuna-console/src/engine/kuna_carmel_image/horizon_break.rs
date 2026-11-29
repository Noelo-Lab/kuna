//! A delayed BREAK may skip CODE only after its predicted fetch is known safe.

use kuna_base::error::KunaResult;

use super::{CODE_END, FETCH, Fetch, SLOT};

pub(super) const CONTEXT: &str = "carmel_horizon_break_mapped";
const IDLE: Fetch = [0x2b, 0xec, 0, 0x2b, 0xec, 0];

pub(super) struct Break(i64);

impl Break {
    pub(super) fn parse(&[a, b, c, d, e, f]: &Fetch) -> Option<Self> {
        let alu = u32::from_be_bytes([0, a, b, c]);
        let flow = u32::from_be_bytes([0, d, e, f]);
        if alu >> 11 != 0xd21 || ((alu >> 6) & 31) != 30 || alu & 63 != 16
            || flow >> 9 != 0x1483 || flow & 3 != 3
        {
            return None;
        }
        let displacement = i64::from((flow >> 2) & 0x7f);
        Some(Self((displacement ^ 0x40) - 0x40))
    }

    pub(super) fn admissible(
        self, start: u64, mut fetch_at: impl FnMut(u64) -> KunaResult<Option<Fetch>>,
    ) -> KunaResult<bool> {
        let Some(target) = start.checked_add_signed(self.0 * SLOT as i64) else { return Ok(false); };
        // Guard the two delayed issues and the sequential fetches discarded
        // when the prediction resolves. Never assume a writable or absent target.
        if !target.is_multiple_of(FETCH) || target + FETCH > CODE_END
            || target <= start + 4 * FETCH || fetch_at(target)? != Some(IDLE)
        {
            return Ok(false);
        }
        for i in 1..=4 {
            if fetch_at(start + i * FETCH)? != Some(IDLE) { return Ok(false); }
        }
        Ok(true)
    }
}
