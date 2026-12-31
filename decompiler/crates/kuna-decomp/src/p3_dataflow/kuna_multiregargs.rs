//! Keep overwritten argument components live in an unambiguous ABI register partition.

use crate::dtype::type_class;
use crate::fspec::{FuncProto, ParamEntry};
use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpaceManager};
use kuna_base::types::int4;
use kuna_num::pcoderaw::VarnodeData;

pub(super) fn input_partition(
    proto: &FuncProto,
    manager: &AddrSpaceManager,
    addr: &Address,
    size: int4,
) -> Option<Vec<VarnodeData>> {
    let space = addr.get_space()?;
    let register = manager.get_space_by_name("register")?;
    if space.get_type() != spacetype::IPTR_PROCESSOR
        || space.get_index() != register.get_index()
        || size <= 0
        || size > 64
    {
        return None;
    }
    let start = addr.get_offset();
    let end = start.checked_add(size as u64)?;
    let mut entries: [Option<&ParamEntry>; 8] = [None; 8];
    let mut count = 0;
    for entry in proto.model().input().get_entry() {
        if let Some(join) = entry.get_join_record() {
            for i in 0..join.num_pieces() {
                let piece = join.get_piece(i);
                if piece
                    .space
                    .as_ref()
                    .is_some_and(|s| s.get_index() == space.get_index())
                    && piece.offset < end
                    && start < piece.offset.checked_add(piece.size as u64)?
                {
                    return None;
                }
            }
        }
        if entry.get_space().get_index() != space.get_index() {
            continue;
        }
        let low = entry.get_base();
        let width = entry.get_size();
        if width <= 0 {
            return None;
        }
        let high = low.checked_add(width as u64)?;
        if low >= end || high <= start {
            continue;
        }
        if low < start
            || high > end
            || entry.get_type() != type_class::TYPECLASS_GENERAL
            || !entry.is_exclusion()
            || count == entries.len()
        {
            return None;
        }
        entries[count] = Some(entry);
        count += 1;
    }
    if count < 2 {
        return None;
    }
    entries[..count].sort_unstable_by_key(|e| e.unwrap().get_base());
    let mut cursor = start;
    for entry in entries[..count].iter().flatten() {
        if entry.get_base() != cursor {
            return None;
        }
        cursor += entry.get_size() as u64;
    }
    if cursor != end {
        return None;
    }
    Some(
        entries[..count]
            .iter()
            .flatten()
            .map(|entry| VarnodeData {
                space: Some(space.clone()),
                offset: entry.get_base(),
                size: entry.get_size() as u32,
            })
            .collect(),
    )
}

/// Where the compiler specification splits the register pair `addr` (`<prefersplit>`),
/// when `model` can pass an argument in each half: TriCore E4 is D4 and D5.
fn pair_cut(
    arch: &crate::context::ArchContext,
    model: &crate::fspec::ProtoModel,
    addr: &Address,
    size: int4,
) -> Option<int4> {
    let space = addr.get_space()?;
    let start = addr.get_offset();
    let cut = arch
        .split_records
        .iter()
        .find(|r| {
            r.storage.size as int4 == size
                && r.storage.offset == start
                && r.storage.space.as_ref().is_some_and(|s| s.get_index() == space.get_index())
        })?
        .splitoffset;
    if cut <= 0 || cut >= size {
        return None;
    }
    let entries = model.input().get_entry();
    [(start, cut), (start + cut as u64, size - cut)]
        .iter()
        .all(|&(base, width)| {
            entries.iter().any(|e| {
                e.get_type() == type_class::TYPECLASS_GENERAL
                    && e.is_exclusion()
                    && e.get_join_record().is_none()
                    && e.get_space().get_index() == space.get_index()
                    && e.get_base() == base
                    && e.get_size() == width
            })
        })
        .then_some(cut)
}

/// The two registers of a pair the function reads at entry, when each is a
/// parameter by itself ([`pair_cut`]).
///
/// One wide write to the pair anywhere in the function makes heritage treat it as
/// one value, so two 4-byte arguments would arrive as one of 8 bytes. A pair that
/// is an argument by itself is put together again where an operation reads it whole
/// ([`RuleDoubleOut`](crate::double::RuleDoubleOut)). An input that already is whole
/// stays so.
pub(super) fn split_pair(fd: &crate::funcdata::Funcdata, addr: &Address, size: int4) -> Option<Vec<VarnodeData>> {
    let cut = pair_cut(fd.get_arch(), fd.get_func_proto().model(), addr, size)?;
    let whole = fd.vbank().iter_def_flag(crate::varnode::varnode_flags::input).any(|id| {
        fd.vbank().get(id).is_some_and(|v| v.get_addr() == addr && v.get_size() == size)
    });
    (!whole).then(|| {
        [(addr.get_offset(), cut), (addr.get_offset() + cut as u64, size - cut)]
            .into_iter()
            .map(|(offset, width)| VarnodeData { space: addr.get_space().cloned(), offset, size: width as u32 })
            .collect()
    })
}

/// `width` bytes of `vn` from `offset` on, read before `op`.
fn truncate_before(
    data: &mut crate::funcdata::Funcdata,
    op: crate::context::OpId,
    vn: crate::context::VarnodeId,
    offset: int4,
    width: int4,
) -> Option<crate::context::VarnodeId> {
    let at = data.obank().get(op)?.get_addr().clone();
    let sub = data.new_op(2, at);
    data.op_set_opcode_code(sub, kuna_num::opcodes::OpCode::CPUI_SUBPIECE);
    let out = data.new_unique_out(width, sub).ok()?;
    data.op_set_input(sub, vn, 0).ok()?;
    let offset = data.new_constant(4, offset as u64);
    data.op_set_input(sub, offset, 1).ok()?;
    data.op_insert_before(sub, op);
    Some(out)
}

/// Make the register pairs of `call`, or of every call, the arguments they are
/// ([`split_pair_trials`], [`join_pair_trials`]). The callee may state its
/// parameters only while the call's trials are being scored, so the statement is
/// asked for again once they are (`scored`).
pub(crate) fn pair_arguments(data: &mut crate::funcdata::Funcdata, call: Option<int4>) -> int4 {
    if data.get_arch().split_records.is_empty() {
        return 0;
    }
    let calls = call.map_or(0..data.num_calls(), |i| i..i + 1);
    calls
        .map(|i| {
            let fc = data.get_call_specs(i);
            if !fc.is_input_active() || fc.proto().is_input_locked() || !fc.proto().has_model() {
                return 0;
            }
            split_pair_trials(data, i, call.is_some()) + join_pair_trials(data, i, call.is_some())
        })
        .sum()
}

/// Can `trial` still change its width: it is not scored yet, or the scoring took
/// it for an argument?
fn trial_is_open(trial: &crate::fspec::ParamTrial, scored: bool) -> bool {
    if scored { trial.is_active() } else { !trial.is_checked() }
}

/// Give a call two arguments where the registers of a pair ([`pair_cut`]) were
/// written one by one. The wide write that makes heritage treat the pair as one
/// value also makes it one argument of the calls, and a register the caller never
/// set would be passed with the one it did set.
///
/// Two halves of one value stay one argument. A callee recovered first decides
/// instead where it states the pair or a half of it.
fn split_pair_trials(data: &mut crate::funcdata::Funcdata, i: int4, scored: bool) -> int4 {
    use kuna_num::opcodes::OpCode;
    let half_of = |data: &crate::funcdata::Funcdata, vn: crate::context::VarnodeId| {
        let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
        (op.code() == OpCode::CPUI_SUBPIECE).then(|| op.get_in(0)).flatten()
    };
    let mut count = 0;
    let op = data.get_call_specs(i).get_op();
    let mut j = 0;
    while j < data.get_call_specs(i).active_input().get_num_trials() {
        let fc = data.get_call_specs(i);
        let trial = fc.active_input().get_trial(j);
        let slot = trial.get_slot();
        let cut = (trial_is_open(trial, scored) && !trial.is_unref())
            .then(|| pair_cut(data.get_arch(), fc.proto().model(), trial.get_address(), trial.get_size()))
            .flatten();
        let big = trial.get_address().is_big_endian();
        let whole_size = trial.get_size();
        j += 1;
        let Some(cut) = cut else { continue };
        let addr = trial.get_address().clone();
        let Some(vn) = data.obank().get(op).and_then(|o| o.get_in(slot)) else { continue };
        let least_size = if big { whole_size - cut } else { cut };
        let apart = data
            .vbank()
            .get(vn)
            .and_then(|v| v.get_def())
            .and_then(|def| data.obank().get(def))
            .filter(|o| o.code() == OpCode::CPUI_PIECE)
            .and_then(|o| Some((o.get_in(0)?, o.get_in(1)?)))
            .filter(|&(_, least)| data.vbank().get(least).is_some_and(|v| v.get_size() == least_size));
        let stated = data.kuna_protoorder_types(fc.get_entry_address()).map(|s| {
            let covers = |base: u64, width: int4| {
                s.inputs.iter().any(|(a, w, _)| {
                    a.get_space().map(|x| x.get_index()) == addr.get_space().map(|x| x.get_index())
                        && a.get_offset() >= base
                        && a.get_offset() + *w as u64 <= base + width as u64
                })
            };
            let base = addr.get_offset();
            let half = covers(base, cut) || covers(base + cut as u64, whole_size - cut);
            (covers(base, whole_size) && !half, half)
        });
        let split = match stated {
            Some((true, _)) => false,
            Some((_, true)) => true,
            _ => !scored
                && apart.is_some_and(|(most, least)| {
                    half_of(data, most).is_none_or(|w| half_of(data, least) != Some(w))
                }),
        };
        if !split {
            continue;
        }
        let halves = match apart {
            Some(halves) => Some(halves),
            None => {
                let mut half = |offset, width| truncate_before(data, op, vn, offset, width);
                half(least_size, whole_size - least_size).and_then(|most| Some((most, half(0, least_size)?)))
            }
        };
        let Some((most, least)) = halves else { continue };
        if data.get_call_specs_mut(i).split_register_trial(j - 1, cut).is_err() {
            continue;
        }
        if apart.is_none() {
            let active = data.get_call_specs_mut(i).get_active_input();
            active.get_trial_mut(j - 1).set_value_half();
            active.get_trial_mut(j).set_value_half();
        }
        let (first, second) = if big { (most, least) } else { (least, most) };
        let _ = data.op_insert_input(op, first, slot);
        let _ = data.op_set_input(op, second, slot + 1);
        count += 1;
    }
    count
}

/// Give a call one argument where its callee states a register pair ([`pair_cut`])
/// and the caller's two registers were scored apart. The halves would otherwise
/// take the places of two parameters.
fn join_pair_trials(data: &mut crate::funcdata::Funcdata, i: int4, scored: bool) -> int4 {
    let mut count = 0;
    let fc = data.get_call_specs(i);
    let op = fc.get_op();
    let Some(stated) = data.kuna_protoorder_types(fc.get_entry_address()) else { return 0 };
    let pairs: Vec<(Address, int4, int4)> = stated
        .inputs
        .iter()
        .filter_map(|(a, w, _)| Some((a.clone(), *w, pair_cut(data.get_arch(), fc.proto().model(), a, *w)?)))
        .collect();
    for (addr, size, cut) in pairs {
        let active = data.get_call_specs(i).active_input();
        let half = |at: &Address, width: int4| {
            (0..active.get_num_trials()).find(|&j| {
                let t = active.get_trial(j);
                t.get_address() == at && t.get_size() == width && trial_is_open(t, scored) && !t.is_unref()
            })
        };
        let (Some(first), Some(second)) = (half(&addr, cut), half(&(&addr + cut as i64), size - cut)) else {
            continue;
        };
        let slots = (active.get_trial(first).get_slot(), active.get_trial(second).get_slot());
        let input = |slot| data.obank().get(op).and_then(|o| o.get_in(slot));
        let (Some(low), Some(high)) = (input(slots.0), input(slots.1)) else { continue };
        let (most, least) = if addr.is_big_endian() { (low, high) } else { (high, low) };
        let Some(whole) = concatenate_before(data, op, most, least, size) else { continue };
        let _ = data.op_set_input(op, whole, slots.0);
        let gone = data.get_call_specs_mut(i).join_register_trials(first, second, size);
        data.op_remove_input(op, gone);
        count += 1;
    }
    count
}

/// `most` and `least` as one value of `size` bytes, written before `op`.
fn concatenate_before(
    data: &mut crate::funcdata::Funcdata,
    op: crate::context::OpId,
    most: crate::context::VarnodeId,
    least: crate::context::VarnodeId,
    size: int4,
) -> Option<crate::context::VarnodeId> {
    let at = data.obank().get(op)?.get_addr().clone();
    let piece = data.new_op(2, at);
    data.op_set_opcode_code(piece, kuna_num::opcodes::OpCode::CPUI_PIECE);
    let out = data.new_unique_out(size, piece).ok()?;
    data.op_set_input(piece, most, 0).ok()?;
    data.op_set_input(piece, least, 1).ok()?;
    data.op_insert_before(piece, op);
    Some(out)
}

/// Whether `op` truncates `vn`, a PIECE output that an `onlyOpUse` walk
/// reached through exactly one input, to bytes outside that input.
pub(crate) fn subpiece_drops_reached_piece(
    fd: &crate::funcdata::Funcdata,
    op: crate::context::OpId,
    vn: crate::context::VarnodeId,
) -> bool {
    let Some(sub) = fd.obank().get(op) else { return false };
    let Some(def) = fd.vbank().get(vn).and_then(|v| v.get_def()) else { return false };
    let Some(piece) = fd.obank().get(def) else { return false };
    if piece.code() != kuna_num::opcodes::OpCode::CPUI_PIECE {
        return false;
    }
    let (Some(high), Some(low)) = (piece.get_in(0), piece.get_in(1)) else { return false };
    let (Some(high), Some(low)) = (fd.vbank().get(high), fd.vbank().get(low)) else { return false };
    let Some(offset) = sub.get_in(1).and_then(|c| fd.vbank().get(c)).map(|c| c.get_offset()) else {
        return false;
    };
    let Some(size) = sub.get_out().and_then(|o| fd.vbank().get(o)).map(|o| o.get_size()) else {
        return false;
    };
    let low_end = low.get_size() as u64;
    let end = offset.saturating_add(size as u64);
    match (high.is_mark(), low.is_mark()) {
        (true, false) => end <= low_end,
        (false, true) => offset >= low_end,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dtype::{type_class, type_metatype, Datatype};
    use crate::fspec::{ParamEntry, ProtoModel};
    use kuna_base::space::{AddrSpace, AddrSpaceManager, ConstantSpace};
    use std::rc::Rc;

    fn prototype(
        big: bool,
        offsets: &[u64],
        width: int4,
    ) -> (FuncProto, AddrSpaceManager, Rc<AddrSpace>) {
        let ranges: Vec<_> = offsets.iter().map(|&off| (off, width)).collect();
        prototype_ranges(big, "register", &ranges)
    }

    pub(super) fn prototype_ranges(
        big: bool,
        name: &str,
        ranges: &[(u64, int4)],
    ) -> (FuncProto, AddrSpaceManager, Rc<AddrSpace>) {
        prototype_ranges_class(big, name, ranges, type_class::TYPECLASS_GENERAL)
    }

    #[test]
    fn a_pair_over_two_listed_registers_is_no_further_register() {
        let (proto, _manager, _space) =
            prototype_ranges(false, "register", &[(0x10, 4), (0x14, 4), (0x10, 8), (0x18, 4), (0x20, 8)]);
        let listed: Vec<_> = crate::p4_calls::kuna_passthrough::general_arg_entries(proto.model())
            .iter()
            .map(|e| (e.get_base(), e.get_size()))
            .collect();
        assert_eq!(listed, [(0x10, 4), (0x14, 4), (0x18, 4), (0x20, 8)]);
    }

    fn prototype_ranges_class(
        big: bool,
        name: &str,
        ranges: &[(u64, int4)],
        class: type_class,
    ) -> (FuncProto, AddrSpaceManager, Rc<AddrSpace>) {
        let mut manager = AddrSpaceManager::new();
        manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manager
            .insert_space(Rc::new(AddrSpace::new(
                spacetype::IPTR_PROCESSOR,
                "register",
                big,
                8,
                1,
                1,
                0,
                0,
                0,
            )))
            .unwrap();
        let space = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            name,
            big,
            8,
            1,
            2,
            0,
            0,
            0,
        ));
        let space = if name == "register" {
            manager.get_space_by_name("register").unwrap().clone()
        } else {
            manager.insert_space(space.clone()).unwrap();
            space
        };
        let mut model = ProtoModel::new(&manager);
        model.build_param_list("standard").unwrap();
        for (i, &(offset, width)) in ranges.iter().enumerate() {
            let input = model.input_mut();
            let entry = ParamEntry::seed(
                i as int4,
                class,
                space.clone(),
                offset,
                width,
                1,
                0,
                0,
                true,
                false,
                input.get_entry(),
                &manager,
            )
            .unwrap();
            input.push_entry(entry);
        }
        model.input_mut().finish_decode();
        let mut proto = FuncProto::new();
        proto.set_internal(
            Rc::new(model),
            Rc::new(Datatype::new(0, type_metatype::TYPE_VOID)),
        );
        (proto, manager, space)
    }

    #[test]
    fn complete_two_and_four_slot_partitions_in_both_byte_orders() {
        for big in [false, true] {
            for width in [4, 8] {
                for count in [2, 4] {
                    let offsets: Vec<_> = (0..count).map(|i| 0x20 + (i * width) as u64).collect();
                    let (proto, manager, space) = prototype(big, &offsets, width);
                    let pieces = input_partition(
                        &proto,
                        &manager,
                        &Address::new(space, 0x20),
                        count * width,
                    )
                    .unwrap();
                    assert_eq!(pieces.iter().map(|p| p.offset).collect::<Vec<_>>(), offsets);
                    assert!(pieces.iter().all(|p| p.size == width as u32));
                }
            }
        }
    }

    #[test]
    fn one_entry_padding_gaps_and_partial_entries_are_not_complete_partitions() {
        for big in [false, true] {
            let (proto, manager, space) = prototype(big, &[0x20], 8);
            assert!(
                input_partition(&proto, &manager, &Address::new(space.clone(), 0x20), 16).is_none()
            );
            assert!(input_partition(&proto, &manager, &Address::new(space, 0x20), 8).is_none());
            let (proto, manager, space) = prototype(big, &[0x20, 0x28], 4);
            assert!(input_partition(&proto, &manager, &Address::new(space, 0x20), 12).is_none());
            let (proto, manager, space) = prototype(big, &[0x20, 0x24], 4);
            for (start, size) in [
                (0x1c, 12),
                (0x22, 6),
                (0x20, 6),
                (0x20, 10),
                (0x20, 0),
                (0x20, 128),
            ] {
                assert!(input_partition(
                    &proto,
                    &manager,
                    &Address::new(space.clone(), start),
                    size
                )
                .is_none());
            }
        }
    }

    #[test]
    fn floating_register_aliases_are_not_integer_argument_partitions() {
        for big in [false, true] {
            let (proto, manager, space) = prototype_ranges_class(
                big,
                "register",
                &[(0x20, 4), (0x24, 4)],
                type_class::TYPECLASS_FLOAT,
            );
            assert!(input_partition(&proto, &manager, &Address::new(space, 0x20), 8).is_none());
        }
    }

    #[test]
    fn mixed_size_unique_entries_are_sorted_by_address() {
        let (proto, manager, space) = prototype_ranges(false, "register", &[(0x24, 8), (0x20, 4)]);
        let pieces = input_partition(&proto, &manager, &Address::new(space, 0x20), 12).unwrap();
        assert_eq!(
            pieces
                .iter()
                .map(|p| (p.offset, p.size))
                .collect::<Vec<_>>(),
            vec![(0x20, 4), (0x24, 8)]
        );
    }

    #[test]
    fn overlapping_aliases_data_spaces_and_too_many_slots_decline() {
        for big in [false, true] {
            let (proto, manager, space) =
                prototype_ranges(big, "register", &[(0x20, 4), (0x24, 4), (0x20, 8)]);
            assert!(input_partition(&proto, &manager, &Address::new(space, 0x20), 8).is_none());
            let (proto, manager, space) = prototype_ranges(big, "data", &[(0x20, 4), (0x24, 4)]);
            assert!(input_partition(&proto, &manager, &Address::new(space, 0x20), 8).is_none());
            let ranges: Vec<_> = (0..9).map(|i| (0x20 + i, 1)).collect();
            let (proto, manager, space) = prototype_ranges(big, "register", &ranges);
            assert!(input_partition(&proto, &manager, &Address::new(space, 0x20), 9).is_none());
        }
    }
}
