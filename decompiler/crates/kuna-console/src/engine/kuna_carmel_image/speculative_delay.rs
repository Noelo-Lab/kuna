//! The predicted target is read before the real branch condition is known.

use kuna_base::error::KunaResult;

use super::{CODE_END, FETCH, Fetch, SLOT};

pub(super) const CONTEXT: &str = "carmel_speculative_delay_mapped";
const NOP: Fetch = [0x2b, 0xec, 0, 0x2b, 0xec, 0];
const WINDOW: u64 = 5 * FETCH;

pub(super) struct Delay(i64);

impl Delay {
    pub(super) fn parse(&[a, b, c, d, e, f]: &Fetch) -> Option<Self> {
        let left = u32::from_be_bytes([0, a, b, c]);
        let right = u32::from_be_bytes([0, d, e, f]);
        // LE1 / delay one; the odd RMW reserves old R2 and is qualified by CE1.
        if left >> 9 != 0x5410 || left & 3 != 1 || right >> 15 != 0x21
            || (right >> 11) & 0xf != 7 || (right >> 6) & 0x1f != 2 || right & 0x3f != 0x15
        {
            return None;
        }
        let displacement = i64::from((left >> 2) & 0x7f);
        Some(Self((displacement ^ 0x40) - 0x40))
    }

    pub(super) fn admissible(
        self, start: u64, mut fetch_at: impl FnMut(u64) -> KunaResult<Option<Fetch>>,
    ) -> KunaResult<bool> {
        let Some(target) = start.checked_add_signed(self.0 * SLOT as i64) else { return Ok(false); };
        let next = start + FETCH;
        if !target.is_multiple_of(FETCH) || target + WINDOW > CODE_END || next + WINDOW > CODE_END
            || (target < next + WINDOW && start < target + WINDOW)
        {
            return Ok(false);
        }
        for begin in [target, next] {
            for at in (begin..begin + WINDOW).step_by(FETCH as usize) {
                if fetch_at(at)? != Some(NOP) { return Ok(false); }
            }
        }
        Ok(true)
    }
}
