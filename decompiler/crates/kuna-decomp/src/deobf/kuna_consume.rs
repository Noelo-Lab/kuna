use kuna_base::address::calc_mask;

use crate::context::{OpId, VarnodeId};
use crate::coreaction_render::dc_propagate_consumed;
use crate::funcdata::Funcdata;

pub(super) fn new_unread_out(data: &mut Funcdata, width: i32, op: OpId) -> VarnodeId {
    let out = data.new_unique_out(width, op).expect("residue rule output");
    let vn = data.vbank_mut().get_mut(out).expect("residue rule output");
    vn.set_consume(0);
    out
}

pub(super) fn widen_inputs(data: &mut Funcdata, op: OpId) {
    let Some(out) = data.obank().get(op).and_then(|o| o.get_out()) else {
        return;
    };
    let Some(relied_on_as_zero) = data.vbank().get(out).map(|v| !v.get_nz_mask()) else {
        return;
    };
    widen_consumed(data, out, relied_on_as_zero);
    data.widen_nz_masks_from(op);
}

pub(super) fn widen_consumed(data: &mut Funcdata, vn: VarnodeId, mask: u64) {
    let Some(v) = data.vbank_mut().get_mut(vn) else {
        return;
    };
    v.set_consume((v.get_consume() | mask) & calc_mask(v.get_size()));
    let mut grown = vec![vn];
    while let Some(vn) = grown.pop() {
        let Some(def) = data.vbank().get(vn).and_then(|v| v.get_def()) else {
            continue;
        };
        let before = input_consumes(data, def);
        dc_propagate_consumed(data, &mut vec![vn]);
        let widened = before
            .into_iter()
            .filter(|&(input, had)| consume(data, input) != Some(had));
        grown.extend(widened.map(|(input, _)| input));
    }
}

fn consume(data: &Funcdata, vn: VarnodeId) -> Option<u64> {
    data.vbank().get(vn).map(|v| v.get_consume())
}

fn input_consumes(data: &Funcdata, op: OpId) -> Vec<(VarnodeId, u64)> {
    let Some(o) = data.obank().get(op) else {
        return Vec::new();
    };
    (0..o.num_input())
        .filter_map(|slot| o.get_in(slot))
        .filter_map(|vn| Some((vn, consume(data, vn)?)))
        .collect()
}

#[cfg(test)]
mod tests;
