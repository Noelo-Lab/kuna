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
        let uses = observable_uses(fd);
        let missing: Vec<_> = candidates
            .iter()
            .filter_map(|(name, _, _)| {
                inputs
                    .iter()
                    .any(|(id, reg)| reg == name && reaches_use(fd, *id, &uses))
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

/// The values memory accesses, control flow, returns, persistent writes and
/// declared call arguments consume. Speculative call arguments alone cannot
/// establish that an incoming value is used.
fn observable_uses(fd: &Funcdata) -> HashSet<VarnodeId> {
    let mut uses = HashSet::new();
    for id in fd.obank().iter_alive() {
        let op = fd.obank().get(id).unwrap();
        match op.code() {
            CPUI_LOAD | CPUI_CBRANCH => uses.extend(op.get_in(1)),
            CPUI_BRANCHIND | CPUI_CALLIND => uses.extend(op.get_in(0)),
            CPUI_STORE | CPUI_CALLOTHER => {
                uses.extend((1..op.num_input()).filter_map(|i| op.get_in(i)))
            }
            CPUI_RETURN if op.get_halt_type() == 0 => uses.extend(op.get_in(1)),
            _ => {}
        }
        if let Some(out) = op
            .get_out()
            .filter(|&v| fd.vbank().get(v).is_some_and(|n| n.is_persist()))
        {
            uses.insert(out);
        }
    }
    for i in 0..fd.num_calls() {
        let call = fd.get_call_specs(i);
        if call.is_input_locked() {
            if let Some(op) = fd.obank().get(call.get_op()) {
                let end = (op.num_input() - 1).min(call.proto().num_params());
                uses.extend((1..=end).filter_map(|slot| op.get_in(slot)));
            }
        }
    }
    uses
}

/// Whether the entry value `input` flows into one of `uses`. A call result or
/// INDIRECT side effect is a new value. A merge carries the entry value only
/// when every value it merges is computed from it: a merge with an independent
/// value may stand for a path a correlated test never takes, as when gcc sinks
/// a store guarded by a flag set beside the register.
fn reaches_use(fd: &Funcdata, input: VarnodeId, uses: &HashSet<VarnodeId>) -> bool {
    let derived = flow(fd, input, |_| true);
    flow(fd, input, |op| {
        op.code() != CPUI_MULTIEQUAL
            || (0..op.num_input()).all(|i| op.get_in(i).is_some_and(|v| derived.contains(&v)))
    })
    .iter()
    .any(|v| uses.contains(v))
}

fn flow(
    fd: &Funcdata,
    input: VarnodeId,
    admits: impl Fn(&kuna_decomp::op::PcodeOp) -> bool,
) -> HashSet<VarnodeId> {
    let mut seen = HashSet::from([input]);
    let mut work = vec![input];
    while let Some(id) = work.pop() {
        let Some(node) = fd.vbank().get(id) else {
            continue;
        };
        for op in node.descend_iter().filter_map(|o| fd.obank().get(o)) {
            if op.is_dead()
                || matches!(
                    op.code(),
                    CPUI_INDIRECT | CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER
                )
                || !admits(op)
            {
                continue;
            }
            if let Some(out) = op.get_out() {
                if seen.insert(out) {
                    work.push(out);
                }
            }
        }
    }
    seen
}
