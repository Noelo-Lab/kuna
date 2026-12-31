//! (kuna) A shift of zero can be the only place that shows a parameter or the
//! width of the return value.
//!
//! `xor eax,eax; mov ecx,edi; shl eax,cl; ret` reads its first argument and
//! returns 32 bits. Folding the shift removes the read of `edi`, so an
//! undeclared parameter disappears, and leaves a bare zero that return recovery
//! takes for the whole register.
//!
//! [`RuleTrivialShift`](crate::ruleaction_3::RuleTrivialShift) folds zero
//! shifted by an unknown count only when [`shows_prototype`] is false. A shift
//! it leaves prints as the binary has it. The rule sees it again on every pass,
//! so one whose result stops reaching the return is folded then.

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// How many data-flow edges one walk may follow. A longer walk counts as
/// evidence.
const MAX_EDGES: usize = 256;

/// The Varnodes a walk has reached, each with a flag of the walk's own.
struct Walk {
    seen: Vec<(VarnodeId, bool)>,
    next: usize,
    edges: usize,
}

impl Walk {
    fn from(vn: VarnodeId) -> Self {
        Walk { seen: vec![(vn, true)], next: 0, edges: 0 }
    }

    fn pop(&mut self) -> Option<(VarnodeId, bool)> {
        let item = self.seen.get(self.next).copied();
        self.next += 1;
        item
    }

    /// Count one edge; false once the walk has followed too many.
    fn step(&mut self) -> bool {
        self.edges += 1;
        self.edges <= MAX_EDGES
    }

    fn push(&mut self, vn: VarnodeId, flag: bool) {
        if !self.seen.contains(&(vn, flag)) {
            self.seen.push((vn, flag));
        }
    }
}

/// Whether folding `op`, a shift of zero, could change a prototype that is not
/// declared: its count may come from a parameter, or a RETURN reads its result.
pub fn shows_prototype(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    let proto = data.get_func_proto();
    (!proto.is_input_locked() && o.get_in(1).is_some_and(|vn| reads_parameter(data, vn)))
        || (!proto.is_output_locked() && o.get_out().is_some_and(|vn| reaches_return(data, vn)))
}

fn reads_parameter(data: &Funcdata, count: VarnodeId) -> bool {
    let proto = data.get_func_proto();
    if !proto.has_model() {
        return false;
    }
    let mut walk = Walk::from(count);
    while let Some((vn, _)) = walk.pop() {
        let Some(v) = data.vbank().get(vn) else { return true };
        if v.is_constant() || v.is_annotation() {
            continue;
        }
        if v.is_free() || (v.is_input() && proto.possible_input_param(v.get_addr(), v.get_size())) {
            return true; // not linked to its definition yet, or a parameter
        }
        let Some(def) = v.get_def().and_then(|d| data.obank().get(d)) else { continue };
        if def.is_call() {
            continue;
        }
        // The frame may not be resolved yet, so this can be a spilled or a stack
        // parameter.
        if def.code() == OpCode::CPUI_LOAD {
            return true;
        }
        for i in 0..def.num_input() {
            if !walk.step() {
                return true;
            }
            if let Some(vn) = def.get_in(i) {
                walk.push(vn, true);
            }
        }
    }
    false
}

/// Whether a RETURN reads `result` through copies and ops that could simplify
/// away once the shift is folded. The flag of the walk says that a value could
/// become a constant, not that it is zero. The walk does not evaluate anything:
/// an op it follows may stay after all, and then the shift is kept for nothing.
/// An op it does not follow stays and still has its own width.
fn reaches_return(data: &Funcdata, result: VarnodeId) -> bool {
    let mut walk = Walk::from(result);
    while let Some((vn, constant)) = walk.pop() {
        let Some(v) = data.vbank().get(vn) else { return true };
        for reader in v.descend_iter() {
            if !walk.step() {
                return true;
            }
            let Some(o) = data.obank().get(reader) else { continue };
            let flag = match o.code() {
                OpCode::CPUI_RETURN => return true,
                // The slot of a frame that is not resolved yet can be returned.
                OpCode::CPUI_STORE if o.get_in(1).is_some_and(|vn| in_frame(data, vn)) => return true,
                OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_SUBPIECE => constant,
                OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT | OpCode::CPUI_PIECE => false,
                _ if !constant || o.is_call() || o.code() == OpCode::CPUI_LOAD => continue,
                _ if with_constants(data, reader, vn) => true,
                OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => false,
                OpCode::CPUI_INT_SUB if o.get_in(1) == Some(vn) => false,
                OpCode::CPUI_INT_AND | OpCode::CPUI_INT_MULT => true,
                _ => continue,
            };
            if let Some(out) = o.get_out() {
                walk.push(out, flag);
            }
        }
    }
    false
}

/// Whether every input of `op` other than `vn` is a constant.
fn with_constants(data: &Funcdata, op: OpId, vn: VarnodeId) -> bool {
    data.obank().get(op).is_some_and(|o| {
        (0..o.num_input()).filter_map(|i| o.get_in(i)).all(|other| {
            other == vn || data.vbank().get(other).is_some_and(|v| v.is_constant())
        })
    })
}

/// Whether `vn` is a stack or frame pointer, plus a constant or not.
fn in_frame(data: &Funcdata, mut vn: VarnodeId) -> bool {
    for _ in 0..MAX_EDGES {
        let Some(v) = data.vbank().get(vn) else { return false };
        if v.is_spacebase() {
            return true;
        }
        let Some(def) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
        if !matches!(def.code(), OpCode::CPUI_COPY | OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB | OpCode::CPUI_PTRADD) {
            return false;
        }
        let Some(base) = def.get_in(0) else { return false };
        vn = base;
    }
    false
}
