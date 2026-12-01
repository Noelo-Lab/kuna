//! Check an explicit prototype against the incoming register values used by its body.
use std::collections::{BTreeMap, HashSet};

use kuna_base::address::Address;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::context::VarnodeId;
use kuna_decomp::funcdata::Funcdata;
use kuna_decomp::varnode::varnode_flags;
use kuna_num::opcodes::OpCode::*;

use crate::assertions::ProtoTarget;

pub(crate) enum Source {
    Directive(usize),
    Command(String),
}

#[derive(Default)]
pub(crate) struct Checks {
    entries: BTreeMap<Address, Source>,
    names: BTreeMap<String, Source>,
}

impl Checks {
    pub(crate) fn bind(&mut self, target: &ProtoTarget, source: Source) {
        match target {
            ProtoTarget::At(entry, _) => self.entries.insert(entry.clone(), source),
            ProtoTarget::Named(name) => self.names.insert(name.clone(), source),
        };
    }

    pub(crate) fn check(&self, arch: &Architecture, fd: &Funcdata) -> Option<(&Source, String)> {
        let source = self
            .entries
            .get(fd.get_address())
            .or_else(|| self.names.get(fd.get_name()))?;
        let proto = fd.get_func_proto();
        if arch.archid != "x86:LE:64:default:gcc"
            || !proto.has_model()
            || proto.model().get_name() != "__stdcall"
            || !proto.is_input_locked()
            || proto.is_dotdotdot()
        {
            return None;
        }
        let mut candidates = Vec::new();
        for name in ["RDI", "RSI", "RDX", "RCX", "R8", "R9"] {
            let reg = arch.get_register_varnode(name.as_bytes()).ok()?;
            let addr = Address::new(reg.space?, reg.offset);
            // A narrow argument, the hidden result pointer, and each physical
            // piece of an aggregate all occupy their ABI register slot.
            if (0..proto.num_params())
                .filter_map(|i| proto.get_param(i))
                .any(|p| {
                    let at = p.get_address();
                    !at.is_invalid()
                        && addr
                            .overlap_join(0, &at, p.get_size())
                            .is_ok_and(|off| off >= 0)
                })
            {
                continue;
            }
            candidates.push((name, addr, reg.size as i32));
        }

        let inputs: Vec<_> = fd
            .vbank()
            .iter_def_flag(varnode_flags::input)
            .filter_map(|id| {
                let node = fd.vbank().get(id)?;
                let (name, _, _) = candidates.iter().find(|(_, addr, size)| {
                    node.get_addr().contained_by(node.get_size(), addr, *size)
                })?;
                Some((id, *name))
            })
            .collect();
        if inputs.is_empty() {
            return None;
        }
        let live = used_values(fd);
        let missing: Vec<_> = candidates
            .iter()
            .filter_map(|(name, _, _)| {
                inputs
                    .iter()
                    .any(|(id, reg)| reg == name && live.contains(id))
                    .then_some(*name)
            })
            .collect();
        (!missing.is_empty()).then(|| {
            (
                source,
                format!(
                    "{} uses incoming {} outside the asserted parameter storage",
                    fd.get_name(),
                    missing.join(", ")
                ),
            )
        })
    }
}

/// Trace observable uses back through the surviving SSA definitions. A call
/// result or INDIRECT side effect is a new value. Speculative call arguments
/// alone cannot establish that the incoming value is used.
fn used_values(fd: &Funcdata) -> HashSet<VarnodeId> {
    let mut work = Vec::new();
    for id in fd.obank().iter_alive() {
        let op = fd.obank().get(id).unwrap();
        match op.code() {
            CPUI_LOAD | CPUI_CBRANCH => work.extend(op.get_in(1)),
            CPUI_BRANCHIND | CPUI_CALLIND => work.extend(op.get_in(0)),
            CPUI_STORE | CPUI_CALLOTHER => {
                work.extend((1..op.num_input()).filter_map(|i| op.get_in(i)))
            }
            CPUI_RETURN if op.get_halt_type() == 0 => work.extend(op.get_in(1)),
            _ => {}
        }
        if let Some(out) = op
            .get_out()
            .filter(|&v| fd.vbank().get(v).is_some_and(|n| n.is_persist()))
        {
            work.push(out);
        }
    }
    for i in 0..fd.num_calls() {
        let call = fd.get_call_specs(i);
        if call.is_input_locked() {
            if let Some(op) = fd.obank().get(call.get_op()) {
                let end = (op.num_input() - 1).min(call.proto().num_params());
                work.extend((1..=end).filter_map(|slot| op.get_in(slot)));
            }
        }
    }
    let mut seen = HashSet::new();
    while let Some(id) = work.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(op) = fd
            .vbank()
            .get(id)
            .and_then(|v| v.get_def())
            .and_then(|d| fd.obank().get(d))
        else {
            continue;
        };
        if !matches!(
            op.code(),
            CPUI_INDIRECT | CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER
        ) {
            work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)));
        }
    }
    seen
}
