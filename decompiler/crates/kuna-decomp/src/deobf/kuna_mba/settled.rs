use std::collections::BTreeMap;

use crate::context::OpId;
use crate::funcdata::Funcdata;

pub(super) const MAX_REWRITES_AT_ONE_ADDRESS: u32 = 32;

#[derive(Default)]
pub(super) struct Settled {
    left: BTreeMap<OpId, usize>,
    rewrites_at: BTreeMap<u64, u32>,
}

impl Settled {
    pub(super) fn admits(&self, data: &Funcdata, op: OpId, left: usize) -> bool {
        let shrinks = self.left.get(&op).is_none_or(|&before| left < before);
        let rewrites = address(data, op).and_then(|at| self.rewrites_at.get(&at));
        shrinks && rewrites.is_none_or(|&count| count < MAX_REWRITES_AT_ONE_ADDRESS)
    }

    pub(super) fn note(&mut self, data: &Funcdata, op: OpId, left: usize) {
        self.left.insert(op, left);
        if let Some(at) = address(data, op) {
            *self.rewrites_at.entry(at).or_default() += 1;
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

fn address(data: &Funcdata, op: OpId) -> Option<u64> {
    data.obank().get(op).map(|o| o.get_addr().get_offset())
}
