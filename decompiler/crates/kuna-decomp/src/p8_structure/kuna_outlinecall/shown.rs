//! What a decompiled function shows a reader outside its regions ([`Shown`]).
//! A call in a region's place may change none of it, whatever the proof said.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use super::effects::Regs;
use crate::context::VarnodeId;
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;

/// Where a value passed to a call or returned comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Const(u64),
    /// A register as the function starts.
    Input(u64),
    /// The result of the call at this address.
    Call(u64),
    Computed,
}

type Passed = BTreeMap<u64, BTreeSet<Vec<Origin>>>;

pub(super) struct Shown {
    params: Vec<(Address, int4, String)>,
    result: (Option<Address>, int4, String),
    /// The values each call takes, by instruction.
    passed: Passed,
    /// The value each return gives back, by instruction.
    returned: Passed,
    /// The instructions that write a value printed as floating-point to memory,
    /// and those (`true`) printed as taking a float's bits for an integer's or
    /// the reverse.
    floats: BTreeSet<(u64, bool)>,
    /// The register bytes it reads that nothing set: as the function starts
    /// (`None`) and no parameter, or as the call at an address left them.
    unset: BTreeSet<(Option<u64>, u64)>,
}

fn type_name(t: &Datatype) -> String {
    match t.get_ptr_to().filter(|_| t.get_metatype() == type_metatype::TYPE_PTR) {
        Some(to) => type_name(&to) + " *",
        None if t.get_name().is_empty() => format!("{:?}{}", t.get_metatype(), t.get_size()),
        None => t.get_name().to_string(),
    }
}

impl Shown {
    pub(super) fn of(regs: &Regs, fd: &Funcdata) -> Option<Shown> {
        let proto = fd.get_func_proto();
        if !proto.has_store() {
            return None;
        }
        let named = |t: Option<&std::rc::Rc<Datatype>>| t.map_or(String::new(), |t| type_name(t));
        let mut params = Vec::new();
        for i in 0..proto.num_params() {
            let p = proto.get_param(i)?;
            params.push((p.get_address(), p.get_size(), named(p.get_type())));
        }
        let out = proto.get_output();
        let at = (!out.get_address().is_invalid()).then(|| out.get_address());
        let result = (at, out.get_size(), named(proto.get_output_type()));

        let in_register = |a: &Address| a.get_space().is_some_and(|s| s.get_index() == regs.space.get_index());
        let taken = |o: u64| params.iter().any(|(a, n, _)| in_register(a) && o >= a.get_offset() && o < a.get_offset() + *n as u64);
        let mut unset = BTreeSet::new();
        for v in fd.vbank().iter_loc().filter_map(|v| fd.vbank().get(v)) {
            let o = v.get_offset();
            if v.is_input() && !v.has_no_descend() && in_register(v.get_addr()) && o != regs.sp && !taken(o) {
                unset.extend((o..o + v.get_size().max(0) as u64).map(|b| (None, b)));
            }
        }
        let (mut passed, mut returned) = (Passed::new(), Passed::new());
        for op in fd.obank().iter_alive().filter_map(|o| fd.obank().get(o)) {
            let of = match op.code() {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => &mut passed,
                OpCode::CPUI_RETURN => &mut returned,
                OpCode::CPUI_INDIRECT if op.is_indirect_creation() => {
                    let left = op.get_out().and_then(|v| fd.vbank().get(v));
                    if let Some(v) = left.filter(|v| in_register(v.get_addr()) && !v.has_no_descend()) {
                        let (at, o) = (op.get_addr().get_offset(), v.get_offset());
                        unset.extend((o..o + v.get_size().max(0) as u64).map(|b| (Some(at), b)));
                    }
                    continue;
                }
                _ => continue,
            };
            let values = (1..op.num_input()).filter_map(|k| op.get_in(k)).map(|v| origin(regs, fd, v)).collect();
            of.entry(op.get_addr().get_offset()).or_default().insert(values);
        }
        Some(Shown { params, result, passed, returned, floats: BTreeSet::new(), unset })
    }

    /// [`of`](Self::of) the function that holds the regions, whose stores count too.
    pub(super) fn of_holder(regs: &Regs, fd: &mut Funcdata) -> Option<Shown> {
        Some(Shown { floats: floats(regs, fd), ..Shown::of(regs, fd)? })
    }

    /// Does it read register byte `b`, which nothing set, from its start?
    pub(super) fn reads_unset(&self, b: u64) -> bool {
        self.unset.contains(&(None, b))
    }

    /// What `new`, this function with its regions replaced by the calls at
    /// `calls`, shows otherwise outside them.
    pub(super) fn changed(
        &self, new: &Shown, in_region: impl Fn(u64) -> bool, calls: &BTreeSet<u64>, name: impl Fn(u64) -> String,
    ) -> Option<String> {
        if self.params.len() != new.params.len() {
            return Some(format!("it would have {} parameters, not {}", new.params.len(), self.params.len()));
        }
        if let Some(i) = (0..self.params.len()).find(|&i| self.params[i] != new.params[i]) {
            let (old, new) = (self.params[i].1, new.params[i].1);
            return Some(if old != new {
                format!("its parameter {} would take {new} bytes, not {old}", i + 1)
            } else {
                format!("the type of its parameter {} would change", i + 1)
            });
        }
        if self.result != new.result {
            return Some("its return type would change".into());
        }
        if let Some(&(at, b)) = new.unset.difference(&self.unset).next() {
            let name = name(b);
            return Some(match at {
                Some(at) => format!("it would read what the call at 0x{at:x} leaves in {name}"),
                None => format!("it would read {name}, which nothing sets"),
            });
        }
        if let Some(at) = self.floats.symmetric_difference(&new.floats).map(|f| f.0).find(|a| !in_region(*a)) {
            return Some(format!("the type of what it stores at 0x{at:x} would change"));
        }
        // What the region computed may be the new call's result.
        let replaced = |o: &Origin| match o {
            Origin::Const(_) | Origin::Computed => true,
            Origin::Call(at) => in_region(*at),
            Origin::Input(_) => false,
        };
        let fits = |old: &[Origin], new: &[Origin]| {
            old.len() == new.len()
                && old.iter().zip(new).all(|(o, n)| {
                    o == n || matches!(n, Origin::Call(at) if calls.contains(at)) && replaced(o)
                })
        };
        for (old, new, what) in [(&self.passed, &new.passed, "what the call takes at"), (&self.returned, &new.returned, "what it returns at")] {
            let addresses: BTreeSet<u64> = old.keys().chain(new.keys()).copied().filter(|a| !in_region(*a)).collect();
            for at in addresses {
                let same = old.get(&at).zip(new.get(&at)).is_some_and(|(old, new)| {
                    old.iter().all(|o| new.iter().any(|n| fits(o, n))) && new.iter().all(|n| old.iter().any(|o| fits(o, n)))
                });
                if !same {
                    return Some(format!("{what} 0x{at:x} would print otherwise"));
                }
            }
        }
        None
    }

    /// The first of the region's calls that takes more or fewer arguments than
    /// the twin's own, or another constant. `pairs` holds the addresses of the
    /// region's instructions and the twin's.
    pub(super) fn calls_otherwise(&self, twin: &Shown, pairs: impl IntoIterator<Item = (u64, u64)>) -> Option<u64> {
        let fits = |own: &[Origin], twin: &[Origin]| {
            own.len() == twin.len()
                && own.iter().zip(twin).all(|(o, t)| !matches!((o, t), (Origin::Const(a), Origin::Const(b)) if a != b))
        };
        pairs.into_iter().find_map(|(at, of)| {
            let (own, twin) = (self.passed.get(&at)?, twin.passed.get(&of)?);
            (!own.iter().all(|o| twin.iter().any(|t| fits(o, t)))).then_some(at)
        })
    }
}

/// The [`floats`](Shown::floats) of `fd`.
fn floats(regs: &Regs, fd: &mut Funcdata) -> BTreeSet<(u64, bool)> {
    let memory = |v: VarnodeId| {
        fd.vbank().get(v).is_some_and(|v| v.get_space().get_type() == spacetype::IPTR_PROCESSOR && v.get_space().get_index() != regs.space.get_index())
    };
    let mut floats = BTreeSet::new();
    let mut written = Vec::new();
    for id in fd.obank().iter_alive() {
        let Some(op) = fd.obank().get(id) else { continue };
        let at = op.get_addr().get_offset();
        if crate::kuna_bitcast::storage_transfer(fd, id, |_, _| None).is_some() {
            floats.insert((at, true));
        }
        let value = if op.code() == OpCode::CPUI_STORE { op.get_in(2) } else { op.get_out().filter(|&v| memory(v)) };
        written.extend(value.filter(|_| op.code() != OpCode::CPUI_INDIRECT).map(|v| (at, v)));
    }
    for (at, v) in written {
        if fd.high_get_type(v).is_some_and(|t| t.get_metatype() == type_metatype::TYPE_FLOAT) {
            floats.insert((at, false));
        }
    }
    floats
}

fn origin(regs: &Regs, fd: &Funcdata, mut v: VarnodeId) -> Origin {
    for _ in 0..64 {
        let Some(node) = fd.vbank().get(v) else { break };
        if node.is_constant() {
            return Origin::Const(node.get_offset());
        }
        let Some(op) = node.get_def().and_then(|o| fd.obank().get(o)) else {
            let register = node.is_input() && node.get_space().get_index() == regs.space.get_index();
            return if register { Origin::Input(node.get_offset()) } else { Origin::Computed };
        };
        let whole = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => true,
            OpCode::CPUI_SUBPIECE => op.get_in(1).and_then(|k| fd.vbank().get(k)).is_some_and(|k| k.get_offset() == 0),
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => return Origin::Call(op.get_addr().get_offset()),
            _ => false,
        };
        match op.get_in(0).filter(|_| whole) {
            Some(from) => v = from,
            None => break,
        }
    }
    Origin::Computed
}
