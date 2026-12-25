//! Port of `decompiler/cpp/kuna_booleanmask.{cc,hh}` — boolean
//! sign-extension-mask simplification (kuna GH-1282, S3 simplification-quiescence).
//!
//! `RuleBoolSignShift` folds `(b << k) s>> k`, the sign extension of a field of
//! `width*8 - k` bits, when the NZMask of `b` shows that `b` stays in the field.
//! Where only the top bit of the field can be set, a boolean in a field of one bit
//! for example, the result is `0 - b` = `INT_2COMP(b)`.  Where the top bit is
//! clear it is `b`.  Always on.
//!
//! ## STUB(W6) — opcode-flag resolution
//!
//! The rewrite calls `opSetOpcode(op, CPUI_INT_2COMP)`, which the C++ resolves to
//! `glb->inst[CPUI_INT_2COMP]` (the interned [`TypeOp`] carrying the op-code's
//! property-flag word).  That `inst` table is the W6 type/typeop subsystem; until
//! it lands the rewrite builds the [`TypeOp`] skeleton directly
//! ([`TypeOp::new`]) with a zero flag word.  `code()` reads the op-code itself
//! (correct), but the cached property flags are the W6 stub — noted in the
//! structured losses.

use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::action::{ActionGroupList, Rule, RuleSpec};
use crate::funcdata::Funcdata;
use crate::context::{OpId, TypeOp, VarnodeId};

/// (kuna GH-1282) Fold `(b << k) s>> k` into `0 - b` or `b` (C++ `RuleBoolSignShift`).
pub struct RuleBoolSignShift {
    /// Rule group (C++ `Rule::basegroup`, set by the `Rule(g,0,"boolsignshift")`
    /// constructor).
    group: String,
}

impl RuleBoolSignShift {
    /// C++ `RuleBoolSignShift(const string &g)`.  The default group is
    /// `"analysis"` (the C++ registers `new RuleBoolSignShift("analysis")` in
    /// oppool1 — `coreaction.cc:5811`).
    pub fn new() -> RuleBoolSignShift {
        RuleBoolSignShift { group: String::from("analysis") }
    }

    /// Construct with an explicit group string.
    pub fn with_group(group: impl Into<String>) -> RuleBoolSignShift {
        RuleBoolSignShift { group: group.into() }
    }
}

impl Rule for RuleBoolSignShift {
    /// C++ `RuleBoolSignShift::getOpList`: `oplist.push_back(CPUI_INT_SRIGHT);`
    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_SRIGHT]
    }

    /// C++ `RuleBoolSignShift::clone(grouplist)`:
    /// `if (!grouplist.contains(getGroup())) return 0; return new ...(getGroup());`
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleBoolSignShift { group: self.group.clone() }))
    }

    /// C++ `RuleBoolSignShift::applyOp` (`kuna_booleanmask.cc:19`) — transcribed.
    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let in1 = match op_in(data, op, 1) {
            Some(v) => v,
            None => return 0,
        };
        if !vn_is_constant(data, in1) {
            return 0;
        }
        let sa: uintb = vn_offset(data, in1);
        if sa == 0 {
            return 0;
        }

        let shiftin = match op_in(data, op, 0) {
            Some(v) => v,
            None => return 0,
        };
        if !vn_is_written(data, shiftin) {
            return 0;
        }
        let leftshift = match vn_def(data, shiftin) {
            Some(d) => d,
            None => return 0,
        };
        if op_code(data, leftshift) != OpCode::CPUI_INT_LEFT {
            return 0;
        }
        let ls1 = match op_in(data, leftshift, 1) {
            Some(v) => v,
            None => return 0,
        };
        if !vn_is_constant(data, ls1) {
            return 0;
        }
        // Same shift amount.
        if vn_offset(data, ls1) != sa {
            return 0;
        }

        // RuleLeftRight already handles the byte-aligned case; defer to it there.
        if (sa & 7) == 0 {
            return 0;
        }

        let boolvn = match op_in(data, leftshift, 0) {
            Some(v) => v,
            None => return 0,
        };
        let width: int4 = vn_size(data, boolvn);
        // The value shifted up must occupy only the low (width*8 - sa) bits.
        let field = (width as uintb).wrapping_mul(8).saturating_sub(sa);
        if width > 8 || field == 0 {
            return 0; // The known-nonzero mask stops at 8 bytes
        }
        let top: uintb = 1u64 << (field - 1);
        let bits = vn_nzmask(data, boolvn);
        // A field that is zero or its own top bit negates itself: `1 << 31 s>> 31` is -1 and
        // `2 << 30 s>> 30` is -2.  A field whose top bit is known clear is unchanged.
        let negates = bits & !top == 0;
        if !negates && bits & !(top - 1) != 0 {
            return 0;
        }

        if data.lone_descend(shiftin) != Some(op) {
            return 0;
        }

        // Rewrite `(b << sa) s>> sa`  =>  `0 - b`  (INT_2COMP), or `b`.
        // STUB(W6): glb->inst[CPUI_INT_2COMP] property flags (see module docs).
        if negates {
            data.op_set_opcode(op, TypeOp::new(OpCode::CPUI_INT_2COMP, 0, "INT_2COMP"));
        } else {
            data.op_set_opcode_code(op, OpCode::CPUI_COPY);
        }
        data.op_set_input(op, boolvn, 0)
            .expect("RuleBoolSignShift: opSetInput on a live op (internal invariant)");
        // Drop the shift-amount constant.
        data.op_remove_input(op, 1);
        1
    }
}

/// Per-file registration rows in C++ definition order (W8 assembles
/// `universalAction` from these).  This file defines exactly one rule.
pub fn specs() -> Vec<RuleSpec> {
    vec![RuleSpec {
        // C++ `new RuleBoolSignShift("analysis")` in oppool1 (coreaction.cc:5811).
        group: "analysis",
        ctor: || Box::new(RuleBoolSignShift::with_group("analysis")),
    }]
}

// ---------------------------------------------------------------------------
// Local IR read helpers (the C++ `vn->isConstant()` / `op->getIn(i)` cascade).
// These mirror the established `kuna_v850indbranch.rs` access pattern through the
// op/varnode banks.
// ---------------------------------------------------------------------------

/// `op->getIn(slot)` (C++).
fn op_in(data: &Funcdata, op: OpId, slot: int4) -> Option<VarnodeId> {
    data.obank().get(op).and_then(|o| o.get_in(slot))
}

/// `op->code()` (C++).
fn op_code(data: &Funcdata, op: OpId) -> OpCode {
    data.obank().get(op).expect("op_code: stale op").code()
}

/// `vn->isConstant()` (C++).
fn vn_is_constant(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).map(|v| v.is_constant()).unwrap_or(false)
}

/// `vn->isWritten()` (C++).
fn vn_is_written(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).map(|v| v.is_written()).unwrap_or(false)
}

/// `vn->getDef()` (C++).
fn vn_def(data: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    data.vbank().get(vn).and_then(|v| v.get_def())
}

/// `vn->getOffset()` (C++).
fn vn_offset(data: &Funcdata, vn: VarnodeId) -> uintb {
    data.vbank().get(vn).map(|v| v.get_offset()).unwrap_or(0)
}

/// `vn->getSize()` (C++).
fn vn_size(data: &Funcdata, vn: VarnodeId) -> int4 {
    data.vbank().get(vn).map(|v| v.get_size()).unwrap_or(0)
}

/// `vn->getNZMask()` (C++).
fn vn_nzmask(data: &Funcdata, vn: VarnodeId) -> uintb {
    data.vbank().get(vn).map(|v| v.get_nz_mask()).unwrap_or(0)
}

#[cfg(test)]
#[path = "kuna_booleanmask/tests.rs"]
mod tests;
