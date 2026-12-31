use std::collections::BTreeMap;

use kuna_base::address::calc_mask;
use kuna_base::types::{uint4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

pub(crate) struct NewMasks {
    first_new_varnode: uint4,
    masks: BTreeMap<VarnodeId, uintb>,
}

impl NewMasks {
    fn since(first_new_varnode: uint4) -> Self {
        Self {
            first_new_varnode,
            masks: BTreeMap::new(),
        }
    }
}

impl Default for NewMasks {
    fn default() -> Self {
        Self::since(uint4::MAX)
    }
}

impl Funcdata {
    pub(crate) fn forget_new_nz_masks(&mut self) {
        self.kuna_new_masks = NewMasks::since(self.vbank().get_create_index());
    }

    pub(crate) fn widen_nz_masks_from(&mut self, op: OpId) {
        let mut new_masks = std::mem::take(&mut self.kuna_new_masks);
        let mut ops = vec![op];
        while let Some(op) = ops.pop() {
            self.widen_nz_mask_of(op, &mut new_masks, &mut ops);
        }
        self.kuna_new_masks = new_masks;
    }

    fn widen_nz_mask_of(&mut self, op: OpId, new_masks: &mut NewMasks, readers: &mut Vec<OpId>) {
        let Some((out, can_set)) = self.nz_mask_now(op, new_masks) else {
            return;
        };
        let is_new = self.has_no_nz_mask_yet(out, new_masks);
        let Some(vn) = self.vbank_mut().get_mut(out) else {
            return;
        };
        let claimed = if is_new {
            new_masks.masks.get(&out).copied().unwrap_or(0)
        } else {
            vn.get_nz_mask()
        };
        if can_set & !claimed == 0 {
            return;
        }
        if is_new {
            new_masks.masks.insert(out, claimed | can_set);
        } else {
            vn.set_nz_mask(claimed | can_set);
        }
        readers.extend(vn.descend_iter());
    }

    fn nz_mask_now(&self, op: OpId, new_masks: &mut NewMasks) -> Option<(VarnodeId, uintb)> {
        let o = self.obank().get(op).filter(|o| !o.is_dead())?;
        for slot in 0..o.num_input() {
            self.learn_new_nz_mask(o.get_in(slot)?, new_masks);
        }
        let out = o.get_out()?;
        let size = self.vbank().get(out)?.get_size();
        let mask = self.pulled_field_mask(op).unwrap_or_else(|| {
            crate::op::get_nz_mask_local_from(
                o,
                self.vbank(),
                |id, vn| {
                    new_masks
                        .masks
                        .get(&id)
                        .copied()
                        .unwrap_or(vn.get_nz_mask())
                },
                false,
                &|_| false,
            )
        });
        Some((out, mask & calc_mask(size)))
    }

    fn pulled_field_mask(&self, op: OpId) -> Option<uintb> {
        let pull = self
            .obank()
            .get(op)
            .filter(|o| o.code() == OpCode::CPUI_ZPULL)?;
        let width = self
            .vbank()
            .get(pull.get_in(2)?)
            .filter(|vn| vn.is_constant())?
            .get_offset();
        let past_field = uint4::try_from(width)
            .ok()
            .and_then(|width| 1u64.checked_shl(width));
        Some(past_field.map_or(uintb::MAX, |bit| bit - 1))
    }

    fn learn_new_nz_mask(&self, vn: VarnodeId, new_masks: &mut NewMasks) {
        if new_masks.masks.contains_key(&vn) || !self.has_no_nz_mask_yet(vn, new_masks) {
            return;
        }
        let Some(def) = self.vbank().get(vn).and_then(|vn| vn.get_def()) else {
            return;
        };
        new_masks.masks.insert(vn, uintb::MAX);
        if let Some((_, mask)) = self.nz_mask_now(def, new_masks) {
            new_masks.masks.insert(vn, mask);
        }
    }

    fn has_no_nz_mask_yet(&self, vn: VarnodeId, new_masks: &NewMasks) -> bool {
        self.vbank().get(vn).is_some_and(|vn| {
            vn.get_create_index() >= new_masks.first_new_varnode && vn.get_nz_mask() == uintb::MAX
        })
    }
}
