//! Bind isolated program-bus transfers to actual immutable image bytes, not DATA loads.

use std::rc::Rc;

use kuna_base::{address::Address, error::KunaResult};

use crate::{context::OpId, funcdata::Funcdata};

use super::{PhaseDecode, address_of, issue_edges, lower_copy, sample_error};

pub(super) fn lower(
    phase: &PhaseDecode<'_>, fd: &mut Funcdata, transfers: &[OpId], empty_entry: bool,
) -> KunaResult<()> {
    let [first, second] = *transfers else {
        return Err(sample_error(fd, transfers[0], "program-bus pair markers"));
    };
    let entry = fd.get_address().clone();
    if !empty_entry || transfers.iter().any(|&id| address_of(fd, id) != &entry)
        || issue_edges(fd).0.contains_key(&entry.get_offset())
    {
        return Err(sample_error(fd, first, "program-bus entry window"));
    }
    let tracked = |name: &[u8]| {
        let reg = phase.translate.get_register_varnode(name).ok()?;
        let space = reg.space?;
        phase.arch.with_context_db(|db| db.get_tracked_set(&entry).iter().find(|t| {
            t.loc.offset == reg.offset && t.loc.size == reg.size
                && t.loc.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())
        }).map(|t| t.val))
    };
    if tracked(b"PACFG").is_none_or(|v| v & 3 != 0) || tracked(b"ECFG") != Some(0)
        || tracked(b"EST") != Some(0)
        || tracked(b"R0").is_none_or(|v| !v.is_multiple_of(2) || v > 0xfff9)
    {
        return Err(sample_error(fd, first, "program-bus DATA mode or alignment"));
    }
    let Some(source) = tracked(b"A0").filter(|&v| v.is_multiple_of(2) && v <= 0xfffffc) else {
        return Err(sample_error(fd, first, "program-bus CODE address"));
    };
    let code = entry.get_space().unwrap();
    let addr = |byte| Address::new(Rc::clone(code), 3 * source + byte);
    let mut bytes = [0; 12];
    if !phase.arch.with_context_db(|db| (0..bytes.len() as u64).all(|i| {
        matches!(db.get_variable_value(b"carmel_immutable_code", &addr(i)), Ok(1))
    })) {
        return Err(sample_error(fd, first, "program-bus immutable CODE extent"));
    }
    let loader = phase.arch.translate().loader_rc();
    let mut loader = loader.borrow_mut();
    let window = loader.read_window();
    let loaded = loader.load_fill(&mut bytes, &addr(0));
    if let Some(offset) = window {
        loader.restore_read_window(offset);
    }
    loaded?;
    // Each 48-bit bus pair publishes three DATA words. Bit order within a
    // pair is first[15:0], {second[7:0],first[23:16]}, second[23:8].
    let mut pairs = [None; 2];
    for marker in [first, second] {
        let op = fd.obank().get(marker).unwrap();
        let pair = fd.vbank().get(op.get_in(1).unwrap()).unwrap();
        let index = pair.get_offset();
        if !pair.is_constant() || index > 1 || pairs[index as usize].replace(marker).is_some() {
            return Err(sample_error(fd, marker, "program-bus pair selector"));
        }
    }
    for (marker, pair) in pairs.into_iter().flatten().zip(bytes.chunks_exact(6)) {
        let [a, b, c, d, e, f]: [u8; 6] = pair.try_into().unwrap();
        let input = fd.new_constant(8, u64::from_le_bytes([c, b, a, f, e, d, 0, 0]));
        fd.op_set_input(marker, input, 1)?;
        lower_copy(fd, marker, 1);
    }
    Ok(())
}
