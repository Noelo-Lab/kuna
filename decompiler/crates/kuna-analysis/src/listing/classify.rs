//! Flow classification of a decoded instruction's p-code (design doc §4.3).
//!
//! [`classify`] is a faithful transliteration of the decompiler's single source
//! of truth, `p2_lift/flow.rs::xref_control_flow` (`flow.rs:1039-1185`). It maps
//! the flat p-code op list the SLEIGH decoder emits for one machine instruction
//! into a [`FlowType`], the list of static control targets, and the fall-through
//! VMA. It performs no decode and needs no engine — it is pure over the ops, so
//! it is unit-tested directly (see the tests at the bottom).
//!
//! Three load-bearing rules carried over from `flow.rs` (the design's gotchas):
//!
//!  1. **constant-space `in0` is p-code-relative, not a VMA.** A BRANCH/CBRANCH
//!     whose `in0` is in the constant space is an *intra-instruction* relative
//!     branch (a multi-op instruction branching within itself); for
//!     single-instruction flow it resolves to fall-through and is never a real
//!     target. Only a non-constant `in0` carries an absolute target VMA
//!     (`flow.rs:1067-1109`). Always test `is_constant()` first.
//!  2. **fall-through is decided by the LAST op, not the first.** An
//!     instruction's *targets* come from every op, but its *fall-through* is the
//!     last-op test: it falls through UNLESS the last op is
//!     BRANCH / BRANCHIND / RETURN (`flow.rs:1170-1183`). An instruction that
//!     emits NO ops falls through. So does one that can take a relative branch
//!     past its last op: Hexagon's `if (p0) jump` is a `CBRANCH` over its own
//!     `BRANCH`. Its form is that of any conditional branch. In front of a RETURN
//!     or a BRANCHIND, the next instruction is one of the `flows`, as it is for
//!     ARM's `popeq {pc}`.
//!  3. **delay slots are already folded into `len`** by `one_instruction`, so
//!     `fall_vma = vma + len` is correct — never re-decode the delay slot.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_decomp::kuna_pcread::{reads_own_pc, Facts};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::Translate;

use super::model::{FlowKind, FlowType, RawOp};

/// The result of classifying one instruction's p-code.
#[derive(Clone)]
pub struct Classified {
    /// The instruction's flow type (predicate set + kind).
    pub flow: FlowType,
    /// Static control targets (absolute VMAs), with direct call targets first.
    pub flows: Vec<u64>,
    pub(crate) call_count: usize,
    /// The fall-through VMA, or `None` for a terminal instruction.
    pub fall_through: Option<u64>,
}

/// Classify the p-code `ops` emitted for the instruction at `vma` of byte length
/// `len`. Faithful to `xref_control_flow` (`flow.rs:1039-1185`).
///
/// `flows` collects only *statically derivable* absolute targets: constant-space
/// (p-code-relative) branch operands and indirect (BRANCHIND/CALLIND) ops never
/// contribute a target. The fall-through is the last-op test (gotcha 2).
///
/// A predicated call (ARM `blgt`, A32 or in a Thumb IT block) lifts to a
/// `CBRANCH` to the next instruction ahead of its `CALL`. That skip is the
/// call's fall-through, not a callee, so it is not one of a call's `flows`.
pub fn classify(ops: &[RawOp], vma: u64, len: u32) -> Classified {
    let mut summary = FlowCapture::default();
    for op in ops {
        summary.record(op.opcode, op.in0.as_ref());
    }
    summary.finish(vma, len)
}

/// Flow facts available before the translator reports the instruction length.
/// Conditional target positions are relative to the branch suffix, so adding
/// a call to the front of the list leaves the positions valid.
#[derive(Default)]
pub(super) struct FlowCapture {
    flow: FlowType,
    flows: Vec<u64>,
    call_count: usize,
    conditional: smallvec::SmallVec<[usize; 2]>,
    last_stops: bool,
    /// How many ops were recorded.
    ops: i64,
    /// The relative branches among them: the op and the op it goes to.
    relative: smallvec::SmallVec<[(i64, i64); 2]>,
    /// The ops no later op follows: BRANCH, BRANCHIND and RETURN.
    stops: smallvec::SmallVec<[i64; 2]>,
}

impl FlowCapture {
    #[inline]
    pub(super) fn record(&mut self, opcode: OpCode, input: Option<&VarnodeData>) {
        self.last_stops = matches!(opcode, OpCode::CPUI_BRANCH | OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN);
        if matches!(opcode, OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCH) {
            self.relative.extend(relative_input(input).and_then(|by| Some((self.ops, self.ops.checked_add(by)?))));
        }
        if self.last_stops {
            self.stops.push(self.ops);
        }
        self.ops += 1;
        let flow = &mut self.flow;
        let flows = &mut self.flows;
        match opcode {
            OpCode::CPUI_CBRANCH => {
                // Conditional branch: target unless the in0 is p-code-relative
                // (constant space), which resolves to fall-through (gotcha 1).
                if let Some(target) = absolute_input(input) {
                    self.conditional.push(flows.len() - self.call_count);
                    flows.push(target);
                }
                flow.kind = FlowKind::ConditionalBranch;
                flow.is_jump = true;
                flow.is_conditional = true;
            }
            OpCode::CPUI_BRANCH => {
                if let Some(target) = absolute_input(input) {
                    flows.push(target);
                }
                flow.kind = FlowKind::UnconditionalBranch;
                flow.is_jump = true;
            }
            OpCode::CPUI_BRANCHIND => {
                // Indirect/computed jump: no static target (deferred jump-table
                // resolution, design §8). Recorded as computed/indirect.
                flow.kind = FlowKind::ComputedJump;
                flow.is_jump = true;
                flow.is_computed = true;
                flow.is_indirect = true;
            }
            OpCode::CPUI_CALL => {
                // CALL target == in0 (flow.rs CALL case; the in0 address is the
                // callee entry). It is a code address, never constant-relative.
                if let Some(target) = absolute_input(input) {
                    flows.insert(self.call_count, target);
                    self.call_count += 1;
                }
                flow.kind = FlowKind::Call;
                flow.is_call = true;
            }
            OpCode::CPUI_CALLIND => {
                // Indirect call: no static target, but it still falls through.
                flow.kind = FlowKind::ComputedCall;
                flow.is_call = true;
                flow.is_computed = true;
                flow.is_indirect = true;
            }
            OpCode::CPUI_CALLOTHER => {
                flow.kind = FlowKind::CallOther;
            }
            OpCode::CPUI_RETURN => {
                flow.kind = FlowKind::Return;
                flow.is_terminal = true;
            }
            _ => {}
        }
    }

    /// Does a path from the first op take a relative branch past the last one?
    fn skips_to_end(&self) -> bool {
        if !self.relative.iter().any(|&(_, to)| to == self.ops) {
            return false;
        }
        let mut entered: smallvec::SmallVec<[i64; 4]> = smallvec::smallvec![0];
        let mut next = 0;
        while let Some(&start) = entered.get(next) {
            next += 1;
            let stop = self.stops.iter().copied().find(|&at| at >= start).unwrap_or(self.ops);
            for &(at, to) in &self.relative {
                if (start..=stop).contains(&at) && !entered.contains(&to) {
                    entered.push(to);
                }
            }
        }
        entered.contains(&self.ops)
    }

    pub(super) fn finish(self, vma: u64, len: u32) -> Classified {
        let skips = self.last_stops && self.skips_to_end();
        let Self { mut flow, mut flows, call_count, conditional, last_stops, .. } = self;
        let fall_vma = vma.wrapping_add(u64::from(len));
        let past_branch = skips && flow.kind == FlowKind::UnconditionalBranch;
        flow.has_fallthrough = !last_stops || past_branch;
        let fall_through = flow.has_fallthrough.then_some(fall_vma);
        // An absolute skip to the next instruction is the same way on.
        if skips || flow.is_call && flow.has_fallthrough {
            for &index in conditional.iter().rev() {
                if flows[call_count + index] == fall_vma {
                    flows.remove(call_count + index);
                }
            }
        }
        if past_branch && flow.is_conditional {
            flow.kind = FlowKind::ConditionalBranch;
        }
        if skips && !past_branch {
            flows.push(fall_vma);
        }
        Classified { flow, flows, call_count, fall_through }
    }
}

impl Classified {
    /// Follow a call that only reads the PC as the branch it is
    /// ([`kuna_decomp::kuna_pcread`]), so its target is no function. One of the
    /// `entries` is a function on other evidence and keeps the call.
    pub(super) fn follow_pc_read(
        &mut self,
        facts: Option<&Facts>,
        translate: &dyn Translate,
        code_space: &Rc<AddrSpace>,
        vma: u64,
        entries: &[u64],
    ) {
        let &[target] = self.calls() else { return };
        if !reads_own_pc(facts, translate, &Address::new(Rc::clone(code_space), vma), target)
            || entries.contains(&target)
        {
            return;
        }
        self.flow = FlowType { kind: FlowKind::UnconditionalBranch, is_jump: true, ..Default::default() };
        self.flows.truncate(1);
        self.call_count = 0;
        self.fall_through = None;
    }

    pub(crate) fn calls(&self) -> &[u64] {
        &self.flows[..self.call_count]
    }

    pub(crate) fn branches(&self) -> &[u64] {
        &self.flows[self.call_count..]
    }

    /// Separate direct callees and branches, retaining the existing storage
    /// when only one kind of edge is present.
    pub fn into_calls_and_branches(self) -> (Vec<u64>, Vec<u64>) {
        let Self { mut flows, call_count, .. } = self;
        if call_count == 0 {
            return (Vec::new(), flows);
        }
        let branches = flows.split_off(call_count);
        (flows, branches)
    }

    /// The skip a predicated instruction (`ldrne`, `moveq`, `popeq {..,pc}`,
    /// `bxne r3`) lifts to ahead of its own `ops`, when it is one of `flows`:
    /// a `CBRANCH` to the next instruction that other ops follow. It is a flow
    /// like any other, so every walk still takes it, but it is not a branch
    /// the code makes: Ghidra's SLEIGH keeps a `goto inst_next` out of an
    /// instruction's flows. A conditional branch whose label is the next
    /// instruction (`bne` to the next line) is its only op and keeps its
    /// target.
    pub fn condition_skip(&self, ops: &[RawOp], vma: u64, len: u32) -> Option<u64> {
        let skip = vma.wrapping_add(u64::from(len));
        let (_, body) = ops.split_last()?;
        (self.branches().contains(&skip)
            && body.iter().any(|op| op.opcode == OpCode::CPUI_CBRANCH && absolute_branch_target(op) == Some(skip)))
        .then_some(skip)
    }

    /// The skip of a predicated computed jump (A32 `addls pc,pc,rN,lsl #2`,
    /// Thumb `it ne; bxne r3`): the `CBRANCH` to the next instruction it lifts
    /// to ahead of its `BRANCHIND`. [`classify`] keeps the skip among `flows`
    /// with no fall-through, so every consumer sees one shape; a walk that reads
    /// A32 tables asks for it to tell a table dispatch from other jumps.
    pub fn predicated_skip(&self, vma: u64, len: u32) -> Option<u64> {
        let skip = vma.wrapping_add(u64::from(len));
        (self.flow.is_computed && self.flow.is_jump && !self.flow.is_call && self.fall_through.is_none())
            .then_some(skip)
            .filter(|skip| self.flows.contains(skip))
    }
}

/// The absolute target VMA carried by a branch/call op's `in0`, or `None` if the
/// `in0` is constant-space (p-code-relative, intra-instruction — gotcha 1) or
/// absent.
pub(super) fn absolute_branch_target(op: &RawOp) -> Option<u64> {
    absolute_input(op.in0.as_ref())
}

/// How many ops ahead a p-code-relative branch goes, or `None` for a branch to
/// a code address.
fn relative_input(input: Option<&VarnodeData>) -> Option<i64> {
    let input = input?;
    let unused = 64 - 8 * input.size.clamp(1, 8);
    input.get_addr().is_constant().then(|| (input.get_addr().get_offset() as i64) << unused >> unused)
}

fn absolute_input(input: Option<&VarnodeData>) -> Option<u64> {
    let addr = input?.get_addr();
    if addr.is_constant() {
        // p-code-relative: resolves to fall-through, never a real target.
        None
    } else {
        Some(addr.get_offset())
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use kuna_base::space::{spacetype, AddrSpace};
    use kuna_num::opcodes::OpCode;
    use kuna_num::pcoderaw::VarnodeData;

    use super::*;
    use crate::listing::model::FlowKind;

    /// A throwaway processor (RAM) space and the constant space, so we can build
    /// `VarnodeData` whose `in0` is either an absolute code address (RAM) or a
    /// p-code-relative constant.
    fn spaces() -> (Rc<AddrSpace>, Rc<AddrSpace>) {
        let ram = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR));
        let cst = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_CONSTANT));
        (ram, cst)
    }

    /// A varnode at `offset` in the given space, 8 bytes wide.
    fn vn(space: &Rc<AddrSpace>, offset: u64) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(space)), offset, size: 8 }
    }

    fn op(opcode: OpCode, in0: Option<VarnodeData>) -> RawOp {
        RawOp { opcode, in0 }
    }

    #[test]
    fn delayed_length_filters_only_conditional_skips_after_calls_move_to_the_front() {
        let (ram, _) = spaces();
        let mut flow = FlowCapture::default();
        for (opcode, target) in [
            (OpCode::CPUI_CBRANCH, 2),
            (OpCode::CPUI_BRANCH, 2),
            (OpCode::CPUI_CALL, 0x1000),
            (OpCode::CPUI_CBRANCH, 0x2000),
            (OpCode::CPUI_CBRANCH, 2),
            (OpCode::CPUI_CALL, 2),
            (OpCode::CPUI_CBRANCH, 2),
            (OpCode::CPUI_RETURN, 0),
            (OpCode::CPUI_COPY, 0),
        ] {
            flow.record(opcode, Some(&vn(&ram, target)));
        }
        let classified = flow.finish(u64::MAX - 1, 4);
        assert_eq!(classified.calls(), &[0x1000, 2]);
        assert_eq!(classified.branches(), &[2, 0x2000]);
        assert_eq!(classified.fall_through, Some(2));
    }

    /// CBRANCH to an absolute target: two successors (target + fall-through),
    /// ConditionalBranch, is_conditional set, falls through.
    #[test]
    fn cbranch_target_and_fallthrough() {
        let (ram, _cst) = spaces();
        let ops = vec![op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x2000)))];
        let c = classify(&ops, 0x1000, 4);
        assert_eq!(c.flow.kind, FlowKind::ConditionalBranch);
        assert!(c.flow.is_conditional);
        assert!(c.flow.is_jump);
        assert!(c.flow.has_fallthrough);
        assert_eq!(c.flows, vec![0x2000]);
        assert_eq!(c.fall_through, Some(0x1004));
    }

    /// A predicated computed jump keeps its skip as a flow and names it as
    /// its predicated skip.
    #[test]
    fn predicated_computed_jump_keeps_its_skip_as_a_flow() {
        let (ram, _cst) = spaces();
        let ops = vec![
            op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004))),
            op(OpCode::CPUI_BRANCHIND, Some(vn(&ram, 0))),
        ];
        let c = classify(&ops, 0x1000, 4);
        assert_eq!((c.flows.clone(), c.fall_through), (vec![0x1004], None));
        assert_eq!(c.predicated_skip(0x1000, 4), Some(0x1004));
    }

    /// A conditional branch to the next instruction, or a predicated call, has
    /// no predicated skip.
    #[test]
    fn only_a_computed_jump_has_a_predicated_skip() {
        let (ram, _cst) = spaces();
        let branch = vec![op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004))), op(OpCode::CPUI_BRANCH, Some(vn(&ram, 0x2000)))];
        assert_eq!(classify(&branch, 0x1000, 4).predicated_skip(0x1000, 4), None);
        let call = vec![op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004))), op(OpCode::CPUI_CALLIND, Some(vn(&ram, 0)))];
        assert_eq!(classify(&call, 0x1000, 4).predicated_skip(0x1000, 4), None);
    }

    /// A predicated non-branch instruction's skip is its condition skip; a
    /// conditional branch to the next instruction is not.
    #[test]
    fn a_predicated_instruction_skip_is_a_condition_skip() {
        let (ram, _cst) = spaces();
        let load = vec![op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004))), op(OpCode::CPUI_LOAD, None)];
        let c = classify(&load, 0x1000, 4);
        assert_eq!((c.flows.clone(), c.fall_through), (vec![0x1004], Some(0x1004)));
        assert_eq!(c.condition_skip(&load, 0x1000, 4), Some(0x1004));
        let branch = vec![op(OpCode::CPUI_COPY, None), op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004)))];
        assert_eq!(classify(&branch, 0x1000, 4).condition_skip(&branch, 0x1000, 4), None);
        let jump = vec![
            op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004))),
            op(OpCode::CPUI_BRANCHIND, Some(vn(&ram, 0))),
        ];
        assert_eq!(classify(&jump, 0x1000, 4).condition_skip(&jump, 0x1000, 4), Some(0x1004));
        let call = vec![op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004))), op(OpCode::CPUI_CALL, Some(vn(&ram, 0x4000)))];
        assert_eq!(classify(&call, 0x1000, 4).condition_skip(&call, 0x1000, 4), None);
    }

    /// Unconditional BRANCH: the target, NO fall-through.
    #[test]
    fn unconditional_branch_no_fallthrough() {
        let (ram, _cst) = spaces();
        let ops = vec![op(OpCode::CPUI_BRANCH, Some(vn(&ram, 0x3000)))];
        let c = classify(&ops, 0x1000, 4);
        assert_eq!(c.flow.kind, FlowKind::UnconditionalBranch);
        assert!(!c.flow.has_fallthrough);
        assert_eq!(c.flows, vec![0x3000]);
        assert_eq!(c.fall_through, None);
    }

    /// CALL: the callee target, is_call, falls through (a call returns).
    #[test]
    fn call_target_falls_through() {
        let (ram, _cst) = spaces();
        let ops = vec![op(OpCode::CPUI_CALL, Some(vn(&ram, 0x4000)))];
        let c = classify(&ops, 0x1000, 5);
        assert_eq!(c.flow.kind, FlowKind::Call);
        assert!(c.flow.is_call);
        assert!(c.flow.has_fallthrough);
        assert_eq!(c.flows, vec![0x4000]);
        assert_eq!(c.fall_through, Some(0x1005));
    }

    /// A predicated call skips to the next instruction when its condition fails:
    /// that skip is the fall-through, and the callee is the only call target.
    #[test]
    fn predicated_call_targets_only_its_callee() {
        let (ram, _cst) = spaces();
        let ops = vec![
            op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004))),
            op(OpCode::CPUI_CALL, Some(vn(&ram, 0x4000))),
        ];
        let c = classify(&ops, 0x1000, 4);
        assert!(c.flow.is_call);
        assert_eq!(c.flows, vec![0x4000]);
        assert_eq!(c.fall_through, Some(0x1004));
    }

    #[test]
    fn explicit_non_fallthrough_continuation_is_not_a_callee() {
        let (ram, _) = spaces();
        let continuation = op(OpCode::CPUI_BRANCH, Some(vn(&ram, 0x1008)));
        let direct = classify(&[
            op(OpCode::CPUI_CALL, Some(vn(&ram, 0x4000))), continuation.clone(),
        ], 0x1000, 4);
        assert_eq!(direct.calls(), [0x4000]);
        assert_eq!(direct.branches(), [0x1008]);
        assert_eq!(direct.fall_through, None);

        let indirect = classify(&[
            op(OpCode::CPUI_CALLIND, Some(vn(&ram, 0x9999))), continuation,
        ], 0x1000, 4);
        assert!(indirect.flow.is_call && indirect.flow.is_indirect);
        assert!(indirect.calls().is_empty());
        assert_eq!(indirect.branches(), [0x1008]);
    }

    /// A call to the next instruction (the i386 `call $+5` get-PC idiom) keeps
    /// that target: only a conditional skip is folded into the fall-through.
    #[test]
    fn call_to_the_next_instruction_keeps_its_target() {
        let (ram, _cst) = spaces();
        let ops = vec![op(OpCode::CPUI_CALL, Some(vn(&ram, 0x1005)))];
        let c = classify(&ops, 0x1000, 5);
        assert_eq!(c.flows, vec![0x1005]);
    }

    /// RETURN: terminal — no fall-through, no target.
    #[test]
    fn return_is_terminal() {
        let ops = vec![op(OpCode::CPUI_RETURN, None)];
        let c = classify(&ops, 0x1000, 1);
        assert_eq!(c.flow.kind, FlowKind::Return);
        assert!(c.flow.is_terminal);
        assert!(!c.flow.has_fallthrough);
        assert!(c.flows.is_empty());
        assert_eq!(c.fall_through, None);
    }

    /// BRANCHIND: computed/indirect, NO static target, no fall-through.
    #[test]
    fn branchind_is_computed_no_target() {
        let (ram, _cst) = spaces();
        // in0 of a BRANCHIND is a register/temp, not a code address; classify
        // must NOT treat it as a target regardless.
        let ops = vec![op(OpCode::CPUI_BRANCHIND, Some(vn(&ram, 0x9999)))];
        let c = classify(&ops, 0x1000, 2);
        assert_eq!(c.flow.kind, FlowKind::ComputedJump);
        assert!(c.flow.is_computed);
        assert!(c.flow.is_indirect);
        assert!(c.flow.is_jump);
        assert!(c.flows.is_empty(), "BRANCHIND yields no static target");
        assert_eq!(c.fall_through, None);
    }

    /// CALLIND: computed/indirect call, NO static target, but FALLS THROUGH.
    #[test]
    fn callind_is_computed_falls_through() {
        let (ram, _cst) = spaces();
        let ops = vec![op(OpCode::CPUI_CALLIND, Some(vn(&ram, 0x9999)))];
        let c = classify(&ops, 0x1000, 2);
        assert_eq!(c.flow.kind, FlowKind::ComputedCall);
        assert!(c.flow.is_call);
        assert!(c.flow.is_computed);
        assert!(c.flow.is_indirect);
        assert!(c.flows.is_empty(), "CALLIND yields no static target");
        assert_eq!(c.fall_through, Some(0x1002));
    }

    /// Gotcha 1: a constant-space BRANCH `in0` is p-code-relative (intra-insn),
    /// NOT a real target. The instruction still classifies as a branch (so the
    /// last-op test drops the fall-through), but it contributes no `flows` entry.
    #[test]
    fn constant_space_branch_in0_is_not_a_target() {
        let (_ram, cst) = spaces();
        // A relative BRANCH back to the first op of its own instruction.
        let ops = vec![op(OpCode::CPUI_COPY, None), op(OpCode::CPUI_BRANCH, Some(vn(&cst, u64::MAX)))];
        let c = classify(&ops, 0x1000, 4);
        assert_eq!(c.flow.kind, FlowKind::UnconditionalBranch);
        assert!(
            c.flows.is_empty(),
            "a constant-space (p-code-relative) BRANCH in0 must not be a VMA target"
        );
        // Last op is BRANCH ⇒ still no fall-through.
        assert_eq!(c.fall_through, None);
    }

    /// Hexagon `if (p0) jump 0x2000`: a relative skip over its own BRANCH.
    #[test]
    fn a_relative_skip_over_a_branch_falls_through() {
        let (ram, cst) = spaces();
        let skip = |by| op(OpCode::CPUI_CBRANCH, Some(VarnodeData { size: 4, ..vn(&cst, by) }));
        let jump = |to| op(OpCode::CPUI_BRANCH, Some(vn(&ram, to)));
        let c = classify(&[skip(2), jump(0x2000)], 0x1000, 4);
        assert_eq!(c.flow.kind, FlowKind::ConditionalBranch);
        assert!(c.flow.is_conditional && c.flow.has_fallthrough);
        assert_eq!((c.flows, c.fall_through), (vec![0x2000], Some(0x1004)));

        // Two in one packet: the first skip lands on the second.
        let c = classify(&[skip(2), jump(0x2000), skip(2), jump(0x3000)], 0x1000, 8);
        assert_eq!((c.flows, c.fall_through), (vec![0x2000, 0x3000], Some(0x1008)));

        // The last jump is taken whenever it is reached.
        let c = classify(&[skip(2), jump(0x2000), jump(0x3000)], 0x1000, 8);
        assert_eq!((c.flows, c.fall_through), (vec![0x2000, 0x3000], None));
    }

    /// Hexagon `if (p0) jumpr r31`: the skip has the form of ARM's `bxne lr`.
    #[test]
    fn a_relative_skip_over_a_return_goes_to_the_next_instruction() {
        let (_ram, cst) = spaces();
        let ops = [op(OpCode::CPUI_CBRANCH, Some(vn(&cst, 2))), op(OpCode::CPUI_RETURN, None)];
        let c = classify(&ops, 0x1000, 4);
        assert!(c.flow.is_terminal);
        assert_eq!((c.flows, c.fall_through), (vec![0x1004], None));
    }

    /// A skip behind a jump that is always taken is never reached.
    #[test]
    fn an_unreachable_relative_skip_is_no_fall_through() {
        let (ram, cst) = spaces();
        let skip = || op(OpCode::CPUI_CBRANCH, Some(vn(&cst, 2)));
        let ret = || op(OpCode::CPUI_RETURN, None);
        let external = op(OpCode::CPUI_BRANCH, Some(vn(&ram, 0x2000)));
        let c = classify(&[external, skip(), ret()], 0x1000, 4);
        assert_eq!((c.flows, c.fall_through), (vec![0x2000], None));
        let over = op(OpCode::CPUI_BRANCH, Some(vn(&cst, 2)));
        let c = classify(&[over, skip(), ret()], 0x1000, 4);
        assert_eq!((c.flows, c.fall_through), (vec![], None));
        // A relative branch into it makes it reachable.
        let into = op(OpCode::CPUI_CBRANCH, Some(vn(&cst, 2)));
        let external = op(OpCode::CPUI_BRANCH, Some(vn(&ram, 0x2000)));
        let c = classify(&[into, external, skip(), ret()], 0x1000, 4);
        assert_eq!((c.flows, c.fall_through), (vec![0x2000, 0x1004], None));
    }

    /// The next instruction is one way on, however many skips lead there.
    #[test]
    fn two_skips_to_the_next_instruction_are_one_edge() {
        let (ram, cst) = spaces();
        let absolute = || op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x1004)));
        let relative = || op(OpCode::CPUI_CBRANCH, Some(vn(&cst, 2)));
        let c = classify(&[absolute(), relative(), op(OpCode::CPUI_RETURN, None)], 0x1000, 4);
        assert_eq!((c.flows, c.fall_through), (vec![0x1004], None));
        let c = classify(&[absolute(), relative(), op(OpCode::CPUI_BRANCH, Some(vn(&ram, 0x2000)))], 0x1000, 4);
        assert_eq!((c.flows, c.fall_through), (vec![0x2000], Some(0x1004)));
    }

    /// A call in the same instruction drops the absolute skips as well, once.
    #[test]
    fn a_call_and_two_skips_in_front_of_a_branch_keep_the_other_edges() {
        let (ram, cst) = spaces();
        let branch = |opcode, to| op(opcode, Some(vn(&ram, to)));
        let relative = op(OpCode::CPUI_CBRANCH, Some(vn(&cst, 2)));
        for targets in [vec![0x2000], vec![0x2000, 0x3000]] {
            let mut ops = vec![branch(OpCode::CPUI_CALL, 0x4000), branch(OpCode::CPUI_CBRANCH, 0x1004)];
            if let [taken, _] = targets[..] {
                ops.push(branch(OpCode::CPUI_CBRANCH, taken));
            }
            ops.extend([relative.clone(), branch(OpCode::CPUI_BRANCH, targets[targets.len() - 1])]);
            let c = classify(&ops, 0x1000, 4);
            assert_eq!((c.calls(), c.branches()), (&[0x4000][..], &targets[..]));
            assert_eq!(c.fall_through, Some(0x1004));
        }
    }

    #[test]
    fn a_relative_branch_out_of_range_goes_nowhere() {
        let (_ram, cst) = spaces();
        let far = op(OpCode::CPUI_CBRANCH, Some(vn(&cst, i64::MAX as u64)));
        let c = classify(&[op(OpCode::CPUI_COPY, None), far, op(OpCode::CPUI_RETURN, None)], 0x1000, 4);
        assert_eq!((c.flows, c.fall_through), (vec![], None));
    }

    /// An ordinary multi-op instruction (no flow break): falls through, no
    /// targets, Fallthrough kind.
    #[test]
    fn plain_instruction_falls_through() {
        let (ram, _cst) = spaces();
        let ops = vec![
            op(OpCode::CPUI_COPY, Some(vn(&ram, 0x10))),
            op(OpCode::CPUI_INT_ADD, Some(vn(&ram, 0x10))),
        ];
        let c = classify(&ops, 0x1000, 3);
        assert_eq!(c.flow.kind, FlowKind::Fallthrough);
        assert!(c.flow.has_fallthrough);
        assert!(c.flows.is_empty());
        assert_eq!(c.fall_through, Some(0x1003));
    }

    /// Gotcha 2: a CBRANCH followed by trailing non-flow ops still falls through
    /// (the LAST op is not a flow break), AND keeps its absolute target.
    #[test]
    fn cbranch_then_trailing_op_keeps_fallthrough() {
        let (ram, _cst) = spaces();
        let ops = vec![
            op(OpCode::CPUI_CBRANCH, Some(vn(&ram, 0x2000))),
            op(OpCode::CPUI_COPY, Some(vn(&ram, 0x10))),
        ];
        let c = classify(&ops, 0x1000, 4);
        assert_eq!(c.flow.kind, FlowKind::ConditionalBranch);
        assert_eq!(c.flows, vec![0x2000]);
        assert_eq!(c.fall_through, Some(0x1004));
    }
}
