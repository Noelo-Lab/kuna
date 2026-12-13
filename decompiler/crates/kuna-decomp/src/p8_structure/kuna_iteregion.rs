//! S8 **ITE-region → `?:` ternary recovery** (a port of angr's
//! [`ITERegionConverter`] — `angr/analyses/decompiler/optimization_passes/
//! ite_region_converter.py`, and its `_find_ite_assignment_regions`).
//!
//! # The structural gap
//!
//! At `-O0` a source ternary such as `flags ? "%s," : "%s"` compiles to a two-arm
//! register-assignment **diamond**: one arm does `lea rax, "%s,"`, the other
//! `lea rax, "%s"`, and both converge on the shared continuation (the use of the
//! merged value).  kuna inherits Ghidra's collapse-based structurer, which renders
//! each such diamond as a literal `if (c) { v = A } else { v = B }` statement pair
//! — **doubling** the branch count of any function full of them.  On iproute2's
//! `print_link_flags` this pays kuna 41 `if`s / 0 ternaries (232 LOC) where the
//! source and angr emit 21 `if`s / 20 ternaries (107 LOC), GED 140.
//!
//! angr's `ITERegionConverter` matches exactly this schema — a conditional-jump
//! region with two single-assignment children converging on one tail — and
//! rewrites it to `x = c ? a : b`.
//!
//! # Why this is a **runtime choice** (default-ON since DIV-17, agent-flippable)
//!
//! The diamond → ternary rewrite reproduces the source *only when the source used
//! a ternary*.  When the source instead wrote an explicit `if/else`, the same
//! object code is produced, and rewriting it to `?:` **diverges** from the source.
//! There is no way to tell the two apart from the binary, so flipping it OFF per
//! binary is legitimate (ablation-confirmed net-positive default-ON, DIV-17)
//! and per-function agent-flippable (`kuna catalog` → `--option iteregion on`):
//! turn it on for format/print/flag-heavy code (where the ternary form dominates),
//! leave it off where explicit `if/else` is the likely source.  With the option off
//! [`ActionIteRegion::apply`] early-returns, nothing is marked, and output is
//! byte-identical to upstream.
//!
//! # What this pass does
//!
//! Running once after [`ActionFinalStructure`](crate::blockaction::ActionFinalStructure)
//! (the structured tree is final and goto targets are labelled) — alongside
//! [`ActionDedupIteTail`](crate::p8_structure::kuna_dedupitetail::ActionDedupIteTail)
//! and the other post-structuring rewrites — [`ActionIteRegion`] finds every
//! narrow, unambiguous assignment diamond and marks it for ternary rendering:
//!
//! * a 3-component [`BlockIf`](crate::block::BlockKind::If) (`cond` / true-clause /
//!   else-clause) with **no own goto**,
//! * whose condition block is a **single leaf** whose only printed op is the
//!   `CBRANCH` (no side-effecting statement rides on the condition),
//! * whose true- and else-clauses are each a **single leaf** whose only printed op
//!   is a `COPY` writing to the **same variable** (same storage) — the post-SSA
//!   instances of the diamond's merge.
//!
//! The match is **print-only**: the pass mutates *no* p-code.  It sets the
//! [`kuna_iteregion`](crate::op::pcodeop_addlflags::kuna_iteregion) addl-flag on
//! the matched `CBRANCH`; the S9 C printer
//! ([`PrintC::emit_block_if`](crate::printc)) sees that flag, re-derives the same
//! match via [`match_ite_assignment`], and emits the single statement
//! `dest = ( cond ) ? A : B;` in place of the `if/else` — the *only* new
//! infrastructure this feature needs (Ghidra's `printc` has no ternary operator).
//! The two arm COPYs and the condition are still live in the IR, so the merged
//! variable's later uses render unchanged; only the layout of the `if` differs.
//!
//! The transform is bounded and conservative: it declines on anything but the exact
//! single-COPY / single-CBRANCH / same-destination shape (never a nested if/loop, a
//! multi-statement arm, a labelled/goto leaf, or two arms writing different
//! variables), so a follow-up fold of the single-def/single-use temp into its use
//! site is left for a later increment.  It is gated by `option iteregion on|off`
//! (`iteregion`, default-ON per DIV-17); each function with matches is logged via
//! [`Funcdata::warning_header`].

use kuna_base::error::KunaResult;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::action::{Action, ActionBase, ActionContext, ActionGroupList, ApplyResult};
use crate::block::BlockType;
use crate::funcdata::Funcdata;
use crate::op::pcodeop_addlflags;
use crate::options::on_or_off;
use crate::context::{BlockId, OpId, VarnodeId};

use kuna_base::marshal::ElementId;

/// Marshaling element `<iteregion>` (kuna).  ElementIds live in the 4000+ range
/// (4100 gotoreduce … 4109 dedupitetail are taken; this is 4110).
pub const ELEM_ITEREGION: ElementId = ElementId::new("iteregion", 4110);

/// A matched two-arm assignment diamond that renders as `dest = cond ? A : B`.
/// Derived purely from the structured [`BlockIf`]; carries the op handles the S9
/// printer needs so the ternary emit reuses the normal condition/RHS rendering.
#[derive(Clone, Copy)]
pub struct IteAssignMatch {
    /// The condition leaf (structured block 0 of the `if`); rendered with
    /// `ONLY_BRANCH` gives `( cond )`.
    pub cond_block: BlockId,
    /// The `CBRANCH` op in `cond_block` (carries the
    /// [`kuna_iteregion`](pcodeop_addlflags::kuna_iteregion) mark).
    pub cbranch: OpId,
    /// The single `COPY` op of the **true** clause (taken when the rendered
    /// condition is true).  Its RHS renders as the `?` value.
    pub true_op: OpId,
    /// The single `COPY` op of the **else** clause.  Its RHS renders as the `:`
    /// value.  `None` for an `if` without an `else` that `iteregion auto`
    /// prints as a conditional value: the `:` value is `dest` itself.
    pub else_op: Option<OpId>,
    /// The assignment target (`true_op`'s output; storage-equal to `else_op`'s).
    pub dest: VarnodeId,
    /// `else_op` is the condition leaf's last statement, which the select
    /// replaces ([`crate::p8_structure::kuna_truthselect`]).
    pub hoisted: bool,
}

/// \brief Rewrite a two-arm assignment diamond to a `?:` ternary (a port of angr's
/// `ITERegionConverter`).  Print-only + option-gated (`iteregion`), a deliberate
/// runtime choice: it matches the source only when the source used a ternary.
pub struct ActionIteRegion {
    base: ActionBase,
}

impl ActionIteRegion {
    /// Construct in group `g`.
    pub fn boxed(g: impl Into<String>) -> Box<dyn Action> {
        Box::new(ActionIteRegion { base: ActionBase::new(0, "iteregion", g) })
    }
}

impl Action for ActionIteRegion {
    fn base(&self) -> &ActionBase {
        &self.base
    }
    fn base_mut(&mut self) -> &mut ActionBase {
        &mut self.base
    }
    fn clone_filtered(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Action>> {
        if !grouplist.contains(self.get_group()) {
            return None;
        }
        Some(Box::new(ActionIteRegion { base: self.base.clone() }))
    }
    fn apply(&mut self, data: &mut Funcdata, _ctx: &mut ActionContext) -> ApplyResult {
        // P0 assertion `option iteregion on|off`, carried on the Architecture boundary.
        // Default-OFF (a runtime choice) ⇒ nothing marked ⇒ byte-identical output.
        if !data.get_arch().iteregion {
            return 0;
        }
        if data.sblocks_get_size() == 0 {
            return 0; // not structured
        }
        let root = data.sblocks_root();

        // Snapshot the matched CBRANCH of every eligible diamond, then mark them
        // (a pure print-time hint the S9 printer consumes; no p-code is touched).
        let mut marks: Vec<OpId> = Vec::new();
        for n in collect_nodes(data, root) {
            if let Some(m) = match_ite_assignment(data, n) {
                marks.push(m.cbranch);
            }
        }
        if marks.is_empty() {
            return 0;
        }

        let count = marks.len() as int4;
        for cbranch in marks {
            if let Some(o) = data.obank_mut().get_mut(cbranch) {
                o.set_additional_flag(pcodeop_addlflags::kuna_iteregion);
            }
        }

        let name = data.get_name().to_string();
        data.warning_header(&format!(
            "iteregion: rewrote {count} if/else assignment diamond(s) to ?: ternary in {name}"
        ));
        self.base_mut().count += count;
        0
    }
}

/// Depth-first snapshot of every structured-block node reachable from `root`.
fn collect_nodes(data: &Funcdata, root: BlockId) -> Vec<BlockId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        out.push(id);
        let g = data.sblocks_ref();
        let n = g.block(id).get_size();
        for i in 0..n {
            stack.push(g.block(id).get_block(i));
        }
    }
    out
}

/// Is `op` the assignment in an arm of a diamond [`ActionIteRegion`] would print
/// as a conditional expression?
pub(crate) fn is_arm(data: &Funcdata, op: OpId) -> bool {
    if !data.get_arch().iteregion || data.sblocks_get_size() == 0 {
        return false;
    }
    let Some(bb) = data.obank().get(op).and_then(|o| o.get_parent()) else { return false };
    let g = data.sblocks_ref();
    let mut cur = data.bblocks_ref().block(bb).get_copy_map();
    while let Some(n) = cur {
        if g.block(n).get_type() == BlockType::If {
            return match_ite_select(data, n).is_some_and(|m| m.true_op == op || m.else_op == Some(op));
        }
        cur = g.block(n).get_parent();
    }
    false
}

/// If the structured node `n` is a narrow two-arm assignment diamond — a
/// 3-component [`BlockIf`](crate::block::BlockKind::If) with no own goto, a
/// single-`CBRANCH` condition leaf, and both clauses a single `COPY` to the same
/// variable — return the [`IteAssignMatch`] the S9 printer needs.  Otherwise
/// `None`.
///
/// Shared by [`ActionIteRegion::apply`] (which marks the `CBRANCH`) and the printer
/// (which re-derives the same match to emit the ternary), so the schema is defined
/// once.
///
/// Both arms must write one variable: the same storage, or two storages of
/// one high variable (a value the compiler builds in a different register in
/// each arm), which the printer names once.
///
/// Under `iteregion auto` the branch's record in an unoptimized function
/// decides ([`crate::p8_structure::kuna_o0select`]): a recorded statement never
/// matches, and a recorded conditional value matches with computed arms, as an
/// `if` without an `else` (`v = c ? A : v`), and over a folded `&&`/`||`
/// condition.
///
/// A select whose only reader is a store the function returns after prints as
/// that store in both arms instead ([`crate::p8_structure::kuna_storesink`]).
pub fn match_ite_assignment(data: &Funcdata, n: BlockId) -> Option<IteAssignMatch> {
    let m = match_ite_select(data, n)?;
    if m.else_op.is_some() && !m.hoisted && crate::p8_structure::kuna_storesink::matched(data, n).is_some() {
        return None;
    }
    Some(m)
}

/// [`match_ite_assignment`] with the stores
/// [`crate::p8_structure::kuna_storesink`] prints in both arms still matched.
fn match_ite_select(data: &Funcdata, n: BlockId) -> Option<IteAssignMatch> {
    let g = data.sblocks_ref();
    let blk = g.block(n);
    // 2- or 3-component if (cond / true / else) with no own unstructured goto.
    if blk.get_type() != BlockType::If || !(2..=3).contains(&blk.get_size()) {
        return None;
    }
    if blk.get_if_goto_target().is_some() {
        return None;
    }
    let cond_block = blk.get_block(0);
    let true_clause = blk.get_block(1);

    // Condition leaf: a leaf block whose terminator (last printed op) is the
    // CBRANCH.  Leading statements are allowed (e.g. the `flags &= ~IFF_x` that
    // precedes each `_PF` diamond) — the printer emits them normally *before* the
    // ternary, so nothing is lost.
    use crate::p8_structure::kuna_o0select::{form_of, Form};
    let cbranch = match cond_cbranch(data, cond_block) {
        Some(op) => op,
        None => chain_cbranch(data, cond_block).filter(|&op| form_of(data, op) == Some(Form::Value))?,
    };
    let form = form_of(data, cbranch);
    let value = form == Some(Form::Value);
    if form == Some(Form::Statement) {
        return None;
    }
    if blk.get_size() == 2 && !value {
        return crate::p8_structure::kuna_truthselect::matched(data, cond_block, cbranch, true_clause);
    }

    // Each arm: a single leaf whose only printed op is a pure value assignment.
    let (true_op, dest_true) = single_assign_arm(data, true_clause, value)?;
    if blk.get_size() == 2 {
        return Some(IteAssignMatch { cond_block, cbranch, true_op, else_op: None, dest: dest_true, hoisted: false });
    }
    let (else_op, dest_else) = single_assign_arm(data, blk.get_block(2), value)?;

    // Both arms must write the SAME variable (the post-SSA merge target), so the
    // ternary has one well-defined destination.  Arms whose outputs sit in
    // different registers but belong to one high variable print as that one
    // variable, so the conditional assigns what each arm assigned.
    if !same_storage(data, dest_true, dest_else) && !same_high(data, dest_true, dest_else) {
        return None;
    }

    Some(IteAssignMatch { cond_block, cbranch, true_op, else_op: Some(else_op), dest: dest_true, hoisted: false })
}

fn same_high(data: &Funcdata, a: VarnodeId, b: VarnodeId) -> bool {
    let high = |v: VarnodeId| data.vbank().get(v).filter(|v| !v.is_implied()).and_then(|v| v.get_high());
    high(a).is_some() && high(a) == high(b)
}

/// The single basic block underlying a structured leaf `id`, descending through a
/// one-component `Ls`/`Graph` wrapper (a structured arm is usually a list of one).
/// `None` if `id` (or its sole child) is not a clean, unlabelled `Copy`/`Basic`
/// leaf.
pub(crate) fn leaf_bblock(data: &Funcdata, id: BlockId) -> Option<BlockId> {
    let g = data.sblocks_ref();
    let blk = g.block(id);
    match blk.get_type() {
        BlockType::Basic => Some(id),
        BlockType::Copy => {
            // A leaf that is itself an unstructured-goto target (labelled) must not
            // be collapsed into a ternary — its label is referenced elsewhere.
            if (blk.get_flags() & crate::block::block_flags::f_unstructured_targ) != 0 {
                return None;
            }
            blk.get_copy()
        }
        BlockType::Ls | BlockType::Graph => {
            if blk.get_size() != 1 {
                return None;
            }
            leaf_bblock(data, blk.get_block(0))
        }
        _ => None,
    }
}

/// If the structured leaf `id` is a condition block whose **last** printed op is a
/// `CBRANCH`, return that op.  Any leading statements (the `flags &= ~IFF_x` in
/// front of each `_PF` diamond) are permitted — the printer re-emits them normally
/// before the ternary, so nothing is dropped.  Declines a block that does not end
/// in a `CBRANCH`.
///
/// A multi-component condition `BlockList` is descended to its last component
/// first
/// ([`cond_list_tail`](crate::p8_structure::kuna_itecondlist::cond_list_tail)) — the
/// same tolerance across a block boundary, and the reason a chain of diamonds no
/// longer folds only every other one.
fn cond_cbranch(data: &Funcdata, id: BlockId) -> Option<OpId> {
    let bb = leaf_bblock(data, crate::p8_structure::kuna_itecondlist::cond_list_tail(data, id))?;
    let ops = printed_ops(data, bb);
    let op = *ops.last()?;
    if data.obank().get(op)?.code() != OpCode::CPUI_CBRANCH {
        return None;
    }
    Some(op)
}

/// The terminal `CBRANCH` of a condition component that is a folded `&&`/`||`
/// chain ([`crate::p8_structure::kuna_iteboolean::cond_terminal_cbranch`]).
fn chain_cbranch(data: &Funcdata, id: BlockId) -> Option<OpId> {
    let tail = crate::p8_structure::kuna_itecondlist::cond_list_tail(data, id);
    if data.sblocks_ref().block(tail).get_type() != BlockType::Condition {
        return None;
    }
    crate::p8_structure::kuna_iteboolean::cond_terminal_cbranch(data, tail, 0)
}

/// If the structured leaf `id` is an arm whose single printed op is a pure
/// value-producing assignment to a variable, return `(assign_op, out_vn)`.  This
/// is the "single assignment" arm angr's `_find_ite_assignment_regions` requires
/// (each child is exactly one assignment statement).
///
/// The op need not be a plain `COPY`: any pure value op renders as the ternary's
/// `? A`/`: B` expression via `op_push_ir` (a `LOAD` → `*p`, an `INT_ADD` → `a +
/// b`, …), and because a C ternary evaluates only the taken branch the rewrite is
/// semantics-preserving — exactly what angr does (`dest = cond ? *p : q`).  Any
/// second-level operands the RHS reads are single-use *implied* varnodes that
/// `printed_ops` already inlines, so the arm remains one statement.  Only ops that
/// carry a **side effect** or **control flow** (a `STORE`, a call, a branch, an
/// `INDIRECT`/`MULTIEQUAL` bookkeeping op) are rejected — those cannot be a ternary
/// branch expression.  In a recorded conditional value (`value`) any pure op is
/// an arm, and so is a call whose result the arm assigns.
fn single_assign_arm(data: &Funcdata, id: BlockId, value: bool) -> Option<(OpId, VarnodeId)> {
    let bb = leaf_bblock(data, id)?;
    let ops = printed_ops(data, bb);
    if ops.len() != 1 {
        return None;
    }
    let op = ops[0];
    let o = data.obank().get(op)?;
    // A plain `COPY` arm is the shipped `iteregion` behaviour (byte-identical).
    // Any OTHER pure value op (a `LOAD` → `*p`, an `INT_ADD` → `a + b`, …) is the
    // `iteexpr` extension: `?:` recovery over computed arms,
    // gated on `option iteexpr` (default on).  Side-effecting / control /
    // bookkeeping ops (a `STORE`, a call, a branch, an `INDIRECT`/`MULTIEQUAL`)
    // can never be a ternary branch expression and are always rejected.
    if o.code() != OpCode::CPUI_COPY {
        if !data.get_arch().iteexpr && !value {
            return None;
        }
        let call = matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND);
        if call && !value || matches!(
            o.code(),
            OpCode::CPUI_STORE
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_RETURN
                | OpCode::CPUI_BRANCH
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_INDIRECT
        ) {
            return None;
        }
    }
    let out = o.get_out()?;
    // The op must have a readable source operand to render as the ternary value.
    o.get_in(0)?;
    Some((op, out))
}

/// The **statement-bearing** ops of bblock `bb`, in order — exactly what the C
/// printer would emit as separate statements ([`crate::printc`]'s
/// `emit_basic_block_ops`): skip non-printing SSA-bookkeeping ops, skip the
/// unconditional [`CPUI_BRANCH`] terminator (no C), and skip any op whose output is
/// an **implied** varnode (inlined at its single use site, so it emits no statement
/// of its own — e.g. the `INT_NOTEQUAL` feeding a `CBRANCH`, or a folded RHS).  A
/// [`CPUI_CBRANCH`] (no output) *is* kept.  Skipping implied ops is what makes a
/// bare `if (a != 0)` condition block count as one statement (the CBRANCH), not two.
pub(crate) fn printed_ops(data: &Funcdata, bb: BlockId) -> Vec<OpId> {
    let mut out = Vec::new();
    let mut op = data.bb_op_head(bb);
    while let Some(o) = op {
        op = data.bb_op_next(o);
        if let Some(opref) = data.obank().get(o) {
            if opref.not_printed() || opref.code() == OpCode::CPUI_BRANCH {
                continue;
            }
            // An op whose output is implied is inlined at its use — no statement.
            if let Some(outvn) = opref.get_out() {
                if data.vbank().get(outvn).map(|v| v.is_implied()).unwrap_or(false) {
                    continue;
                }
            }
            out.push(o);
        }
    }
    out
}

/// Do two varnodes render as the **same variable** — same storage space, offset,
/// and size?  (The two post-SSA COPY outputs of a merged diamond share storage.)
pub(crate) fn same_storage(data: &Funcdata, a: VarnodeId, b: VarnodeId) -> bool {
    let (ra, rb) = match (data.vbank().get(a), data.vbank().get(b)) {
        (Some(x), Some(y)) => (x, y),
        _ => return false,
    };
    let aa = ra.get_addr();
    let ab = rb.get_addr();
    let a_space = aa.get_space().map(|s| s.get_name().to_string());
    let b_space = ab.get_space().map(|s| s.get_name().to_string());
    a_space == b_space && aa.get_offset() == ab.get_offset() && ra.get_size() == rb.get_size()
}

//===========================================================================
// Option parse (`iteregion on|off`).
//===========================================================================

/// The `iteregion on|off` ArchOption (angr `ITERegionConverter`).
pub struct OptionIteRegion;

impl OptionIteRegion {
    /// The option name.
    pub const NAME: &'static str = "iteregion";

    /// Parse `on`/`off`/`auto`, returning whether diamonds fold, whether the
    /// recorded conditional values decide unoptimized functions, and a
    /// confirmation message.
    pub fn apply(&self, p1: &str) -> KunaResult<(bool, bool, String)> {
        if p1 == "auto" {
            return Ok((
                true,
                true,
                "ITE-region ?: recovery turned on, recorded conditional values in unoptimized functions".to_string(),
            ));
        }
        let val = on_or_off(p1)?;
        let prop = if val { "on" } else { "off" };
        Ok((val, false, format!("ITE-region assignment-diamond -> ?: ternary recovery turned {prop}")))
    }
}
