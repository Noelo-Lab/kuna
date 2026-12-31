use std::collections::BTreeSet;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::{Containment, FuncCallSpecs};
use crate::funcdata::Funcdata;

const MAX_STATES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Constant(u8),
    Entry(VarnodeId, int4),
    Clobber(OpId, VarnodeId, int4),
    CallResult(VarnodeId, int4),
    Remainder,
    Computed,
}

fn byte_sources(
    data: &Funcdata,
    vn: VarnodeId,
    byte: int4,
    volatile: Option<&Address>,
) -> Option<Vec<Source>> {
    let mut found = Vec::new();
    let mut work = vec![(vn, byte)];
    let mut seen = BTreeSet::new();
    while let Some((vn, byte)) = work.pop() {
        if !seen.insert((vn, byte)) {
            continue;
        }
        if seen.len() > MAX_STATES {
            return None;
        }
        let node = data.vbank().get(vn)?;
        if node.is_constant() {
            let value = if byte < 8 {
                (node.get_offset() >> (8 * byte)) as u8
            } else {
                0
            };
            found.push(Source::Constant(value));
            continue;
        }
        let Some(def) = node.get_def() else {
            found.push(if node.is_input() {
                Source::Entry(vn, byte)
            } else {
                Source::Computed
            });
            continue;
        };
        let op = data.obank().get(def)?;
        let input = |slot| {
            op.get_in(slot)
                .and_then(|id| Some((id, data.vbank().get(id)?)))
        };
        match op.code() {
            OpCode::CPUI_INDIRECT
                if op.is_indirect_creation()
                    || volatile.is_some_and(|at| {
                        sits_at(data, vn, byte, at) && guards_unknown_callee(data, def)
                    }) =>
            {
                found.push(Source::Clobber(def, vn, byte));
            }
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => {
                work.push((op.get_in(0)?, byte))
            }
            OpCode::CPUI_MULTIEQUAL => {
                for slot in 0..op.num_input() {
                    work.push((op.get_in(slot)?, byte));
                }
            }
            OpCode::CPUI_SUBPIECE => {
                let skip = input(1)?.1.get_offset() as int4;
                work.push((op.get_in(0)?, byte + skip));
            }
            OpCode::CPUI_PIECE => {
                let (low, node) = input(1)?;
                let split = node.get_size();
                work.push(if byte < split {
                    (low, byte)
                } else {
                    (op.get_in(0)?, byte - split)
                });
            }
            OpCode::CPUI_INT_ZEXT => {
                let (whole, node) = input(0)?;
                if byte < node.get_size() {
                    work.push((whole, byte));
                } else {
                    found.push(Source::Constant(0));
                }
            }
            OpCode::CPUI_INT_REM | OpCode::CPUI_INT_SREM => found.push(Source::Remainder),
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => found.push(Source::CallResult(vn, byte)),
            _ => found.push(Source::Computed),
        }
    }
    Some(found)
}

fn byte_address(base: &Address, size: int4, byte: int4) -> Address {
    base + i64::from(if base.is_big_endian() {
        size - 1 - byte
    } else {
        byte
    })
}

fn sits_at(data: &Funcdata, vn: VarnodeId, byte: int4, at: &Address) -> bool {
    data.vbank()
        .get(vn)
        .is_some_and(|v| byte_address(v.get_addr(), v.get_size(), byte) == *at)
}

fn is_register(addr: &Address) -> bool {
    addr.get_space()
        .is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR)
}

fn clobbering_call(data: &Funcdata, creation: OpId) -> Option<&FuncCallSpecs> {
    super::kuna_voidret::call_of(data, data.obank().get(creation)?)
}

fn guards_unknown_callee(data: &Funcdata, indirect: OpId) -> bool {
    clobbering_call(data, indirect)
        .and_then(|fc| data.obank().get(fc.get_op()))
        .is_some_and(|o| o.code() == OpCode::CPUI_CALLIND)
}

fn cannot_return_in(fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    fc.proto().has_model()
        && fc.proto().characterize_as_output(addr, size) == Containment::NoContainment
}

fn precedes(data: &Funcdata, earlier: OpId, later: OpId) -> bool {
    let (Some(a), Some(b)) = (data.obank().get(earlier), data.obank().get(later)) else {
        return false;
    };
    let (Some(from), Some(to)) = (a.get_parent(), b.get_parent()) else {
        return false;
    };
    if from == to {
        return a.get_seq_num().get_order() < b.get_seq_num().get_order();
    }
    data.bblocks_ref().dominates(from, Some(to))
}

fn argument_at(
    data: &Funcdata,
    fc: &FuncCallSpecs,
    addr: &Address,
    size: int4,
) -> Option<VarnodeId> {
    let slot = if fc.is_input_active() {
        let index = fc.active_input().which_trial(addr, size);
        (index >= 0).then(|| fc.active_input().get_trial(index).get_slot())?
    } else {
        1 + fc
            .final_input_storage()
            .iter()
            .position(|(a, _)| a == addr)? as int4
    };
    data.obank().get(fc.get_op())?.get_in(slot)
}

fn earlier_argument(
    data: &Funcdata,
    call: OpId,
    addr: &Address,
    size: int4,
    byte: int4,
    value: u8,
) -> bool {
    (0..data.num_calls())
        .map(|i| data.get_call_specs(i))
        .any(|fc| {
            fc.get_op() != call
                && precedes(data, fc.get_op(), call)
                && argument_at(data, fc, addr, size)
                    .and_then(|vn| byte_sources(data, vn, byte, None))
                    .is_some_and(|s| s.iter().all(|&s| s == Source::Constant(value)))
        })
}

fn is_leftover(data: &Funcdata, call: OpId, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    let mut lost = false;
    let every = (0..size).all(|byte| {
        let at = byte_address(addr, size, byte);
        byte_sources(data, vn, byte, Some(&at)).is_some_and(|sources| {
            sources.into_iter().all(|source| match source {
                Source::Clobber(indirect, vn, from) => {
                    lost |= guards_unknown_callee(data, indirect);
                    sits_at(data, vn, from, &at)
                        && clobbering_call(data, indirect)
                            .is_some_and(|fc| cannot_return_in(fc, addr, size))
                }
                Source::Constant(value) => earlier_argument(data, call, addr, size, byte, value),
                Source::Remainder => true,
                Source::Entry(..) | Source::CallResult(..) | Source::Computed => false,
            })
        })
    });
    every && lost
}

pub(super) fn drop_leftover_arguments(fc: &mut FuncCallSpecs, data: &Funcdata) {
    let call = fc.get_op();
    if !data.get_arch().arg_clobber
        || fc.is_input_locked()
        || fc.is_dotdotdot()
        || !data
            .obank()
            .get(call)
            .is_some_and(|o| !o.is_dead() && o.code() == OpCode::CPUI_CALLIND)
    {
        return;
    }
    loop {
        let used: Vec<int4> = (0..fc.active_input().get_num_trials())
            .filter(|&i| fc.active_input().get_trial(i).is_used())
            .collect();
        let [_, .., last] = used[..] else { return };
        let trial = fc.active_input().get_trial(last);
        let (addr, size) = (trial.get_address().clone(), trial.get_size());
        let argument = data
            .obank()
            .get(call)
            .and_then(|o| o.get_in(trial.get_slot()));
        if trial.is_unref()
            || !is_register(&addr)
            || !argument.is_some_and(|vn| is_leftover(data, call, vn, &addr, size))
        {
            return;
        }
        fc.get_active_input().get_trial_mut(last).mark_no_use();
    }
}

fn converts_nothing(format: &[u8]) -> bool {
    let mut rest = format;
    while let Some(at) = rest.iter().position(|&b| b == b'%') {
        if rest.get(at + 1) != Some(&b'%') {
            return false;
        }
        rest = &rest[at + 2..];
    }
    true
}

enum Format {
    Fixed,
    Unproven,
}

fn plain_format(data: &Funcdata, fc: &FuncCallSpecs) -> Option<Format> {
    let format = fc
        .proto()
        .get_param(fc.proto().num_params().checked_sub(1)?)?;
    let named = format.get_name().to_ascii_lowercase();
    let is_printf = fc.get_name().contains("printf");
    if fc.get_name().contains("scanf")
        || !(is_printf || named.contains("fmt") || named.contains("format"))
        || !format
            .get_type()?
            .get_ptr_to()
            .is_some_and(|t| t.get_size() == 1 && t.is_char_print())
    {
        return None;
    }
    let index = fc
        .active_input()
        .which_trial(&format.get_address(), format.get_size());
    if index < 0 {
        return None;
    }
    let call = data.obank().get(fc.get_op())?;
    let vn = call.get_in(fc.active_input().get_trial(index).get_slot())?;
    let (value, width) = super::kuna_varargforward::constant_value(data, vn, 0)?;
    let at = call.get_addr();
    if let Some(bytes) = super::kuna_formatwitness::pointed_readonly_format(data, value, width, at)
    {
        // `PyArg_ParseTuple(args, "ii", &a, &b)`: a parameter named `format` need not use `%`.
        let plain = if is_printf { Format::Fixed } else { Format::Unproven };
        return converts_nothing(&bytes).then_some(plain);
    }
    let bytes = super::kuna_formatwitness::pointed_format(data, value, width, at)?;
    converts_nothing(&bytes).then_some(Format::Unproven)
}

fn lost_on_some_path(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    let at = byte_address(addr, size, 0);
    byte_sources(data, vn, 0, Some(&at)).is_some_and(|sources| {
        sources.into_iter().any(|source| {
            matches!(source, Source::Clobber(creation, vn, from)
                if sits_at(data, vn, from, &at)
                    && clobbering_call(data, creation).is_some_and(|fc| cannot_return_in(fc, addr, size)))
        })
    })
}

pub(super) fn drop_unformatted_arguments(fc: &mut FuncCallSpecs, data: &Funcdata) {
    if !data.get_arch().arg_clobber || !fc.is_dotdotdot() || !fc.is_input_locked() {
        return;
    }
    let Some(format) = plain_format(data, fc) else {
        return;
    };
    let named: Vec<(Address, int4)> = (0..fc.proto().num_params())
        .filter_map(|i| fc.proto().get_param(i))
        .map(|p| (p.get_address(), p.get_size()))
        .collect();
    for i in (0..fc.active_input().get_num_trials()).rev() {
        let trial = fc.active_input().get_trial(i);
        if !trial.is_used() {
            continue;
        }
        let (addr, size) = (trial.get_address().clone(), trial.get_size());
        if !is_register(&addr)
            || named
                .iter()
                .any(|(a, s)| a.overlap(0, &addr, size) >= 0 || addr.overlap(0, a, *s) >= 0)
        {
            return;
        }
        let argument = data
            .obank()
            .get(fc.get_op())
            .and_then(|o| o.get_in(trial.get_slot()));
        let extra = match format {
            Format::Fixed => true,
            Format::Unproven => {
                !trial.is_unref()
                    && argument.is_some_and(|vn| lost_on_some_path(data, vn, &addr, size))
            }
        };
        if !extra {
            return;
        }
        fc.get_active_input().get_trial_mut(i).mark_no_use();
    }
}

fn passes_in_registers(data: &Funcdata) -> bool {
    let proto = data.get_func_proto();
    proto.has_model()
        && proto.model().input_opt().is_some_and(|l| {
            l.get_entry()
                .iter()
                .any(|e| e.get_space().get_type() == spacetype::IPTR_PROCESSOR)
        })
}

fn never_set(data: &Funcdata, returns: &[OpId], slot: int4, addr: &Address, size: int4) -> bool {
    let mut unset = false;
    let every = returns.iter().all(|&r| {
        let Some(vn) = data.obank().get(r).and_then(|o| o.get_in(slot)) else {
            return false;
        };
        (0..size).all(|byte| {
            let at = byte_address(addr, size, byte);
            byte_sources(data, vn, byte, None).is_some_and(|sources| {
                sources.into_iter().all(|source| match source {
                    Source::Entry(vn, from) => {
                        unset = true;
                        sits_at(data, vn, from, &at)
                            && data
                                .vbank()
                                .get(vn)
                                .is_some_and(|v| !super::kuna_voidret::parameter_register(data, v))
                    }
                    Source::Clobber(_, vn, from) | Source::CallResult(vn, from) => {
                        sits_at(data, vn, from, &at)
                    }
                    Source::Constant(_) | Source::Remainder | Source::Computed => false,
                })
            })
        })
    });
    every && unset
}

pub(super) fn drop_unset_return(data: &mut Funcdata) -> bool {
    if data.get_func_proto().is_output_locked() || !passes_in_registers(data) {
        return false;
    }
    let returns: Vec<OpId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter(|&r| data.obank().get(r).is_some_and(|o| !o.is_dead()))
        .collect();
    let live: Vec<OpId> = returns
        .iter()
        .copied()
        .filter(|&r| data.obank().get(r).is_some_and(|o| o.get_halt_type() == 0))
        .collect();
    let value = live
        .first()
        .and_then(|&r| data.vbank().get(data.obank().get(r)?.get_in(1)?));
    let Some((addr, size)) = value.map(|v| (v.get_addr().clone(), v.get_size())) else {
        return false;
    };
    if !is_register(&addr)
        || super::kuna_voidret::forced(data, &addr, size)
        || !never_set(data, &live, 1, &addr, size)
    {
        return false;
    }
    for r in returns {
        if data.obank().get(r).is_some_and(|o| o.num_input() == 2) {
            data.op_remove_input(r, 1);
        }
    }
    true
}

#[cfg(test)]
mod tests;
