//! (kuna `unsetreads`) Name the locals a function prints reads of and never sets.
//!
//! Such a local stands for a register or stack slot whose value the analysis
//! lost: a call's result it did not connect, an argument no parameter was made
//! for, a slot a callee filled through the address of its neighbour. The body
//! looks complete all the same, so one header line names them.
//!
//! Not named: a parameter, a global, a local whose address is printed (its
//! writer can be anywhere), the word a call pushes its return address in (a
//! program's entry point finds `argc` there), and an environment register, one
//! the calling convention neither passes an argument in nor lets a call destroy, when the
//! function only adds to it or loads through it (a GOT or TOC base, a thread
//! pointer).

use std::collections::{BTreeMap, BTreeSet};

use kuna_num::opcodes::OpCode;
use kuna_base::types::int4;

use crate::architecture::Architecture;
use crate::context::{HighVariableId, OpId};
use crate::fspec::effect_type;
use crate::funcdata::Funcdata;
use crate::printc::high_is_global;

/// The header line, `None` when every local that is read is set.
pub(crate) fn warning(fd: &Funcdata, arch: &Architecture) -> Option<String> {
    let headers = for_headers(fd);
    let mut seen: BTreeSet<HighVariableId> = BTreeSet::new();
    let mut unset: BTreeMap<&str, HighVariableId> = BTreeMap::new();
    for vn in fd.vbank().iter_loc() {
        let Some(v) = fd.vbank().get(vn) else { continue };
        let source = v.is_input()
            || v.get_def().and_then(|op| fd.obank().get(op)).is_some_and(|op| op.is_indirect_creation());
        let Some(high) = v.get_high().filter(|_| source) else { continue };
        if !seen.insert(high) || high_is_global(fd, high) {
            continue;
        }
        let Some(name) = fd.high_bank().get(high).and_then(|h| h.kuna_name()) else { continue };
        if !settles(fd, &headers, high) && is_read(fd, high) && !is_environment(fd, high) {
            unset.entry(name).or_insert(high);
        }
    }
    if unset.is_empty() {
        return None;
    }
    let proto = fd.get_func_proto();
    if proto.has_store() {
        for i in 0..proto.num_params() {
            let Some(param) = proto.get_param(i) else { continue };
            if param.get_name().is_empty() {
                unset.remove(crate::database::kuna_materialized_param_name(arch.name_style_angr, i, "").as_str());
            } else {
                unset.remove(param.get_name());
            }
        }
    }
    // One local can be several HighVariables: pieces of it, or its address.
    for vn in fd.vbank().iter_loc() {
        let Some(high) = fd.vbank().get(vn).and_then(|v| v.get_high()) else { continue };
        let Some(name) = fd.high_bank().get(high).and_then(|h| h.kuna_name()) else { continue };
        if unset.get(name).is_some_and(|&found| found != high) && settles(fd, &headers, high) {
            unset.remove(name);
        }
    }
    let mut found: Vec<(&str, HighVariableId)> = unset.into_iter().collect();
    found.sort_by_key(|(name, _)| (name.len(), *name));
    let names: Vec<String> = found
        .into_iter()
        .map(|(name, high)| {
            let place = crate::printc::decl_rep_varnode(fd, high)
                .and_then(|vn| fd.vbank().get(vn))
                .and_then(|v| crate::kuna_varsources::representative_comment(fd, arch, high, v));
            match place {
                Some((place, _, _)) => format!("{name} ({place})"),
                None => name.to_string(),
            }
        })
        .collect();
    (!names.is_empty()).then(|| format!("WARNING: {STEM}: {}", names.join(", ")))
}

pub(crate) const STEM: &str = "Read but never set";

/// An instance is assigned by a printed operation, or is the constant offset
/// of a printed `&name`. The statements of `for` headers and a step printed as
/// `p++` are marked as not printed, but their text is in the C.
fn settles(fd: &Funcdata, headers: &BTreeSet<OpId>, high: HighVariableId) -> bool {
    instances(fd, high).any(|v| {
        v.is_constant()
            || v.get_def().is_some_and(|id| {
                headers.contains(&id)
                    || fd.obank().get(id).is_some_and(|op| {
                        !op.not_printed()
                            || !op.is_marker() && matches!(op.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD)
                    })
            })
    })
}

/// The operations that `for` headers print.
fn for_headers(fd: &Funcdata) -> BTreeSet<OpId> {
    let graph = fd.sblocks_ref();
    let mut found = BTreeSet::new();
    let mut stack: Vec<_> = graph.root.into_iter().collect();
    while let Some(id) = stack.pop() {
        let block = graph.block(id);
        stack.extend((0..block.get_size()).map(|i| block.get_block(i)));
        found.extend([block.get_initialize_op(), block.get_iterate_op()].into_iter().flatten());
    }
    found
}

fn is_read(fd: &Funcdata, high: HighVariableId) -> bool {
    readers(fd, high).next().is_some()
}

fn is_environment(fd: &Funcdata, high: HighVariableId) -> bool {
    let proto = fd.get_func_proto();
    if instances(fd, high).any(|v| {
        v.is_input() && proto.has_effect(v.get_addr(), v.get_size()) == effect_type::RETURN_ADDRESS
    }) {
        return true;
    }
    instances(fd, high).filter(|v| v.is_input()).any(|v| {
        proto.has_effect(v.get_addr(), v.get_size()) != effect_type::KILLEDBYCALL
            && !(proto.has_model() && proto.model().possible_input_param(v.get_addr(), v.get_size()))
            && outside_stack(fd, v)
    }) && readers(fd, high).all(|(op, slot)| is_base(fd, op, slot))
}

fn outside_stack(fd: &Funcdata, v: &crate::varnode::Varnode) -> bool {
    let stack = fd.get_arch().manage().get_stack_space();
    v.get_addr().get_space().is_some_and(|s| stack.is_none_or(|stack| stack.get_index() != s.get_index()))
}

/// The operand is the base of an address: loaded or stored through, or one
/// side of an addition whose other side is a constant.
fn is_base(fd: &Funcdata, op: OpId, slot: int4) -> bool {
    let Some(o) = fd.obank().get(op) else { return false };
    match o.code() {
        OpCode::CPUI_LOAD | OpCode::CPUI_STORE => slot == 1,
        OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => {
            slot < 2 && o.get_in(1 - slot).and_then(|other| fd.vbank().get(other)).is_some_and(|other| other.is_constant())
        }
        OpCode::CPUI_CAST => o.get_out().and_then(|out| fd.vbank().get(out)).is_some_and(|out| {
            out.is_implied()
                && out.descend_iter().all(|next| {
                    fd.obank().get(next).is_some_and(|n| {
                        (0..n.num_input()).any(|at| n.get_in(at) == o.get_out() && is_base(fd, next, at))
                    })
                })
        }),
        _ => false,
    }
}

/// The printed operations that read an instance of `high`, with the operand.
fn readers(fd: &Funcdata, high: HighVariableId) -> impl Iterator<Item = (OpId, int4)> + '_ {
    let h = fd.high_bank().get(high);
    let count = h.map_or(0, |h| h.num_instances());
    (0..count).filter_map(move |i| h.map(|h| h.get_instance(i))).flat_map(move |vn| {
        fd.vbank().get(vn).into_iter().flat_map(|v| v.descend_iter()).filter_map(move |op| {
            let o = fd.obank().get(op).filter(|o| !o.not_printed())?;
            (0..o.num_input()).find(|&slot| o.get_in(slot) == Some(vn)).map(|slot| (op, slot))
        })
    })
}

fn instances(fd: &Funcdata, high: HighVariableId) -> impl Iterator<Item = &'_ crate::varnode::Varnode> + '_ {
    let h = fd.high_bank().get(high);
    let count = h.map_or(0, |h| h.num_instances());
    (0..count).filter_map(move |i| h.and_then(|h| fd.vbank().get(h.get_instance(i))))
}
