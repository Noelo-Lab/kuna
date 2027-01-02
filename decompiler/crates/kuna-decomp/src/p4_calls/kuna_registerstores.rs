//! (kuna) A result behind stores that could have written its register, but did not.
//!
//! Carmel's p-code keeps a late result in a history slot at a constant distance from its
//! register (`*[register] (&rn3 + slot) = word`), on the paths where one is in flight. Heritage
//! guards every register against such a store with an INDIRECT, and the two ways then meet in a phi
//! of the value and itself. An epilogue that pops address registers has several of them
//! between the load of `a0` and the RETURN: `ancestorOpUse` spent a level of its
//! allowance on each, never reached the load, and `__mul_dpf` lost its `double`.
//!
//! Only one write may lie behind them, so that every path makes it: `ancestorOpUse` accepts a
//! phi for one of its inputs, and what the other paths leave there is no result. The write
//! has to set the whole trial. `a0l = 7` in an accumulator that heritage keeps in one piece is a
//! PIECE with the old `a0h`. Where `a1l` is written so, the result can be 48 bits wide, and `a0` alone
//! would lose the rest. A `pop(a0)` restores what the caller had there. A pointer register is left alone. The function also steps, saves
//! and restores it for itself.

use std::collections::{BTreeMap, BTreeSet};

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::ParamTrial;
use crate::funcdata::Funcdata;
use crate::op::PcodeOp;
use crate::p4_calls::kuna_epiloguepop::is_stack_pointer;
use crate::p4_calls::kuna_pairslots::beside_first;
use crate::p4_calls::kuna_writtenreturn::store_misses;

/// How many merges and guards one search looks at.
const MAX_STEPS: usize = 64;

/// The one write that the RETURN `reader` gets in `vn` for the result `trial`, if only
/// stores to other registers lie between them.
pub(crate) fn passed_by(data: &Funcdata, reader: OpId, trial: &ParamTrial, vn: VarnodeId) -> Option<VarnodeId> {
    if !data.get_arch().private_registers || data.obank().get(reader)?.code() != OpCode::CPUI_RETURN {
        return None;
    }
    let proto = data.get_func_proto();
    if proto.has_model()
        && crate::p4_calls::kuna_pointerslots::is_pointer_result(proto.model(), trial.get_address(), trial.get_size())
    {
        return None;
    }
    let mut search = Search { data, found: BTreeMap::new() };
    let source = search.source(vn);
    let written = !matches!(
        definition(data, source)?.code(),
        OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT | OpCode::CPUI_PIECE
    );
    if source == vn || !written || popped(data, source) {
        return None;
    }
    if let Some(second) = beside_first(proto, trial.get_address(), trial.get_size()) {
        let ret = data.obank().get(reader)?;
        for v in (1..ret.num_input()).filter_map(|slot| ret.get_in(slot)) {
            // The RETURN reads a slice of the register, which can be a temporary by now.
            let whole = definition(data, v).filter(|o| o.code() == OpCode::CPUI_SUBPIECE).and_then(|o| o.get_in(0));
            let register = whole.unwrap_or(v);
            if data.vbank().get(register)?.get_addr() != &second {
                continue;
            }
            let last = search.source(register);
            if definition(data, last).is_some_and(|o| o.code() == OpCode::CPUI_PIECE) {
                return None;
            }
        }
    }
    Some(source)
}

fn definition(data: &Funcdata, vn: VarnodeId) -> Option<&PcodeOp> {
    data.obank().get(data.vbank().get(vn)?.get_def()?)
}

/// Did the instruction that writes `vn` load it through the stack pointer? A result is
/// loaded from the frame through the frame pointer.
fn popped(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(at) = definition(data, vn).map(|o| o.get_addr()) else { return false };
    let (mut work, mut seen) = (vec![(vn, false)], BTreeSet::new());
    while let Some((v, pointer)) = work.pop() {
        if !seen.insert((v, pointer)) {
            continue;
        }
        if seen.len() > 4 * MAX_STEPS || (pointer && is_stack_pointer(data, v)) {
            return true;
        }
        let Some(def) = definition(data, v).filter(|o| o.get_addr() == at) else { continue };
        match def.code() {
            OpCode::CPUI_LOAD => work.extend(def.get_in(1).map(|p| (p, true))),
            OpCode::CPUI_INDIRECT => work.extend(def.get_in(0).map(|p| (p, pointer))),
            _ => work.extend((0..def.num_input()).filter_map(|i| def.get_in(i)).map(|p| (p, pointer))),
        }
    }
    false
}

struct Search<'a> {
    data: &'a Funcdata,
    /// Each value met so far, and the one it stands for. A loop comes back to itself,
    /// so its phi is not taken for one value.
    found: BTreeMap<VarnodeId, VarnodeId>,
}

impl Search<'_> {
    fn source(&mut self, vn: VarnodeId) -> VarnodeId {
        if let Some(&source) = self.found.get(&vn) {
            return source;
        }
        if self.found.len() >= MAX_STEPS {
            return vn;
        }
        self.found.insert(vn, vn);
        let source = self.step(vn).unwrap_or(vn);
        self.found.insert(vn, source);
        source
    }

    fn step(&mut self, vn: VarnodeId) -> Option<VarnodeId> {
        let data = self.data;
        let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
        match op.code() {
            // A creation has no earlier value, and a call can change the register.
            OpCode::CPUI_INDIRECT if !op.is_indirect_creation() => {
                let effect = data.vbank().get(op.get_in(1)?)?;
                let store = crate::funcdata_varnode::op_iop_decode(effect.get_offset());
                let out = data.vbank().get(vn)?;
                store_misses(data, store, out.get_addr(), out.get_size()).then_some(())?;
                Some(self.source(op.get_in(0)?))
            }
            OpCode::CPUI_MULTIEQUAL => {
                let first = self.source(op.get_in(0)?);
                (1..op.num_input()).all(|i| op.get_in(i).is_some_and(|v| self.source(v) == first)).then_some(first)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "kuna_registerstores/tests.rs"]
mod tests;
