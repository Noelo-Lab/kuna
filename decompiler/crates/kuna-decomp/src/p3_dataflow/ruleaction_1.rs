//! Port of `decompiler/cpp/ruleaction.cc` lines 1-1443 — the first batch of the
//! expression-simplification [`Rule`](crate::action::Rule) set
//! (`RuleEarlyRemoval` .. `RuleRangeMeld`, 25 classes, in C++ definition order).
//!
//! # Faithfulness
//!
//! Each rule reproduces the upstream `applyOp` body statement-for-statement and
//! `getOpList` opcode-for-opcode (the rule body **is** decompiler output — a
//! reordered guard changes datatest text).  The C++ semantic comments are carried
//! through.  Mixed-sign comparisons and wrapping arithmetic are made explicit per
//! the porting rules.
//!
//! # Cross-wave stubs
//!
//! Several upstream `Funcdata`/global helpers are not yet ported; the rule that
//! needs one transcribes every early-out guard *up to* the call and then returns
//! `0` (no change) at the stub, with a `// STUB(...)` note and a recorded loss.
//! The affected calls:
//!
//! * `op_set_output` / `new_varnode_out` / `new_unique_out` (W3 IR stub — the
//!   `Funcdata::banks_mut()` split-borrow accessor is missing, so any rule that
//!   *creates a new op with an output* defers at the output-creation step):
//!   `RuleCollectTerms`, `RuleNotDistribute`, `RuleAndDistribute`,
//!   `RulePullsubMulti`, `RulePullsubIndirect`.
//!   (`RulePushMulti` no longer defers — its full body, including
//!   `findSubstitute`, is ported below.)
//! * `deadRemovalAllowedSeen` (heritage stub): `RuleEarlyRemoval`.
//! * `cseEliminateList` (funcdata CSE stub): `RuleSelectCse`.
//! * `replaceLessequal` (funcdata compare-form stub): `RuleIntLessEqual`.
//! * `distributeIntMultAdd` + `TermOrder` (expression stub): `RuleCollectTerms`.
//! * `functionalEquality` / `functionalEqualityLevel` (expression stub):
//!   `RuleEquality`, `RuleRangeMeld`.
//! * `getOpFromConst` / `newIndirectCreation` (W3/W4 stub): `RulePullsubIndirect`.
//! * `findJoin` (W5 join-record stub): `RulePullsubMulti::build_subpiece`.
//!   (`cseFindInBlock` / `earliestUse` for `RulePushMulti` are now wired to the
//!   ported `Funcdata::cse_find_in_block` / `block_earliest_use`.)
//! * `CircleRange::pullBack`/`circleUnion`/`translate2Op`/`intersect`
//!   (rangeutil stub): `RuleRangeMeld`.
//! * `op_set_opcode` requires a fully-formed `TypeOp` (opcode + property flags +
//!   name); the `glb->inst[opc]` table that supplies the **property flags** is
//!   the W6 `TypeFactory`.  [`set_opcode_typed`] builds the `TypeOp` with the
//!   correct opcode value and an empty flag word (`0`).  The opcode *value* — the
//!   load-bearing part for these rules and the action engine's per-op dispatch —
//!   is correct; the cached flag bits are filled when W6 lands.  // STUB(W6)

use std::rc::Rc;

use kuna_base::address::{calc_mask, leastsigbit_set, pcode_left, pcode_right};
use kuna_base::error::KunaResult;
use kuna_base::types::{int4, uintb, Wrap};
use kuna_num::opcodes::OpCode;

use crate::action::{ActionGroupList, Rule, RuleSpec};
use crate::expression::TermOrder;
use crate::funcdata::Funcdata;
use crate::p3_dataflow::kuna_framealign;
use crate::p3_dataflow::kuna_volatileload;
use crate::context::{OpId, VarnodeId};

/// `sizeof(uintb)` from the C++ — the rules cap at 8-byte precision
/// (`if (size > sizeof(uintb)) return 0`).
const SIZEOF_UINTB: int4 = 8;

/// Resolve an [`OpCode`] to the [`TypeOp`] that [`Funcdata::op_set_opcode`]
/// expects (C++ `glb->inst[opc]`).  // STUB(W6)
///
/// The C++ `Funcdata::opSetOpcode` does `obank.changeOpcode(op, glb->inst[opc])`,
/// resolving the singleton `TypeOp` (opcode value + cached property flags +
/// display name) from the architecture's `inst` table.  That table is the W6
/// `TypeFactory`; until it lands we construct the `TypeOp` with the right opcode
/// value, an empty property-flag word, and the debug name.  The opcode value is
/// what the rules and the action engine's per-op dispatch read; the flags are a
/// W6 fill.
fn set_opcode_typed(data: &mut Funcdata, op: OpId, opc: OpCode) {
    // obank.changeOpcode(op, glb->inst[opc]).  The canonical `type_op_info` table
    // carries the real `opflags` (eval-type, commutative, booloutput, …) — exactly
    // what `glb->inst[opc]` would; resolving through it rather than a flag-less
    // `TypeOp::new(opc,0,..)` is load-bearing: an op created without its eval-type
    // bit (e.g. a SUBPIECE) reports `getEvalType()==0`, so `PcodeOp::collapse` /
    // `RuleCollapseConstants` cannot fold it (it latches `nocollapse`), leaving
    // redundant `value & SUB(mask,0)` masks unfolded in the rendered C.
    data.op_set_opcode(op, crate::typeop::type_op_for(opc));
}

// =============================================================================
// RuleEarlyRemoval (ruleaction.cc:24-45)
// =============================================================================

/// Get rid of unused PcodeOp objects where we can guarantee the output is unused
/// (C++ `RuleEarlyRemoval`).
pub struct RuleEarlyRemoval {
    group: String,
}

impl RuleEarlyRemoval {
    /// Rule `RuleEarlyRemoval` (name "earlyremoval").
    pub fn new(g: impl Into<String>) -> RuleEarlyRemoval {
        RuleEarlyRemoval { group: g.into() }
    }
}

impl Rule for RuleEarlyRemoval {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleEarlyRemoval::new(self.group.clone())))
    }

    // This rule applies to all ops (default get_op_list).

    fn removes_dead_ops(&self) -> bool {
        true
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if !Self::removable(op, data) {
            return 0;
        }
        // Get rid of unused op
        data.note_dead_removal(op);
        if data.dead_cascade_now() {
            crate::p3_dataflow::kuna_deadcascade::remove(data, op, Self::removable);
        } else {
            data.op_destroy(op);
        }
        1
    }
}

impl RuleEarlyRemoval {
    /// Can `op` go: nothing reads its output and nothing else keeps it?
    pub(crate) fn removable(op: OpId, data: &mut Funcdata) -> bool {
        // Functions automatically consumed
        if data.obank().get(op).expect("RuleEarlyRemoval: stale op").is_call() {
            return false;
        }
        if data.obank().get(op).expect("RuleEarlyRemoval: stale op").is_indirect_source() {
            return false;
        }
        let vn = match data.obank().get(op).expect("RuleEarlyRemoval: stale op").get_out() {
            None => return false,
            Some(v) => v,
        };
        if !data.vbank().get(vn).expect("RuleEarlyRemoval: stale vn").has_no_descend() {
            return false;
        }
        if data.vbank().get(vn).expect("RuleEarlyRemoval: stale vn").is_auto_live() {
            return false;
        }
        let spc = data.vbank().get(vn).expect("RuleEarlyRemoval: stale vn").get_space().clone();
        if spc.does_deadcode() {
            if !data.dead_removal_allowed_seen(&spc) {
                return false;
            }
        }

        let mut memo = kuna_volatileload::Memo::new();
        !(kuna_volatileload::is_volatile_with(data, op, &mut memo)
            && !kuna_volatileload::rereads(data, op, &mut memo, |data, load| {
                data.obank()
                    .get(load)
                    .and_then(|o| o.get_out())
                    .and_then(|v| data.vbank().get(v))
                    .is_some_and(|v| !v.has_no_descend() || v.is_auto_live())
            }))
    }
}

// =============================================================================
// RuleCollectTerms (ruleaction.cc:76-177)
// =============================================================================

/// Collect terms in a sum: `V * c + V * d => V * (c + d)` (C++ `RuleCollectTerms`).
pub struct RuleCollectTerms {
    group: String,
}

impl RuleCollectTerms {
    /// Rule `RuleCollectTerms` (name "collect_terms").
    pub fn new(g: impl Into<String>) -> RuleCollectTerms {
        RuleCollectTerms { group: g.into() }
    }

    /// Get the multiplicative coefficient (C++ `RuleCollectTerms::getMultCoeff`).
    ///
    /// Given a Varnode term, if its defining op is `V * c` with `c` constant,
    /// pass back `c` and return `V`; otherwise pass back `1` and return the
    /// original Varnode.  This static is shared with the `applyOp` body below; it
    /// reads only the IR so it is portable.
    pub fn get_mult_coeff(data: &Funcdata, vn: VarnodeId, coef: &mut uintb) -> VarnodeId {
        let v = data.vbank().get(vn).expect("getMultCoeff: stale vn");
        if !v.is_written() {
            *coef = 1;
            return vn;
        }
        let testop = v.get_def().expect("getMultCoeff: written vn has no def");
        let to = data.obank().get(testop).expect("getMultCoeff: stale def op");
        // C++ short-circuits on `||`: `getIn(1)` is only evaluated once the code
        // is confirmed INT_MULT (which always has two inputs).  Preserve that
        // ordering so a single-input def op never reaches `getIn(1)`.
        if to.code() != OpCode::CPUI_INT_MULT {
            *coef = 1;
            return vn;
        }
        let in1 = to.get_in(1);
        let in1_const = in1
            .map(|i| data.vbank().get(i).expect("getMultCoeff: stale in1").is_constant())
            .unwrap_or(false);
        if !in1_const {
            *coef = 1;
            return vn;
        }
        *coef = data
            .vbank()
            .get(in1.expect("getMultCoeff: in1"))
            .expect("getMultCoeff: stale in1")
            .get_offset();
        data.obank().get(testop).expect("getMultCoeff: stale def op").get_in(0).expect(
            "getMultCoeff: INT_MULT has no in0",
        )
    }
}

/// (kuna) Recompute the non-zero masks of the partial sums from `op` up to, but not
/// including, `root`. Moving a term changes their values, only the root keeps its own.
fn refresh_partial_sums(data: &mut Funcdata, op: OpId, root: OpId) {
    let mut cur = op;
    while cur != root {
        let Some(o) = data.obank().get(cur) else { return };
        let Some(out) = o.get_out() else { return };
        let mask = crate::op::get_nz_mask_local(o, data.vbank(), false, &|_| false);
        if let Some(v) = data.vbank_mut().get_mut(out) {
            v.set_nz_mask(mask);
        }
        let Some(next) = data.lone_descend(out) else { return };
        cur = next;
    }
}

impl Rule for RuleCollectTerms {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleCollectTerms::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_ADD]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let outvn = data.obank().get(op).expect("RuleCollectTerms: stale op").get_out().expect(
            "RuleCollectTerms: INT_ADD has no output",
        );
        let nextop = data.lone_descend(outvn);
        // Do we have the root of an ADD tree
        if let Some(no) = nextop {
            if data.obank().get(no).expect("RuleCollectTerms: stale nextop").code()
                == OpCode::CPUI_INT_ADD
            {
                return 0;
            }
        }

        let mut termorder = TermOrder::new(op);
        termorder.collect(data);
        termorder.sort_terms(data);
        let order: Vec<usize> = termorder.get_sort().clone();
        let mut i: usize = 0;

        let v0 = termorder.term(order[0]).get_varnode();
        if !data.vbank().get(v0).expect("RuleCollectTerms: stale order[0] vn").is_constant() {
            i = 1;
            while i < order.len() {
                let mut vn1 = termorder.term(order[i - 1]).get_varnode();
                let mut vn2 = termorder.term(order[i]).get_varnode();
                if data.vbank().get(vn2).expect("RuleCollectTerms: stale vn2").is_constant() {
                    break;
                }
                let mut coef1: uintb = 0;
                let mut coef2: uintb = 0;
                vn1 = RuleCollectTerms::get_mult_coeff(data, vn1, &mut coef1);
                vn2 = RuleCollectTerms::get_mult_coeff(data, vn2, &mut coef2);
                if vn1 == vn2 {
                    if let Some(m) = termorder.term(order[i - 1]).get_multiplier() {
                        return if data
                            .distribute_int_mult_add(m)
                            .expect("RuleCollectTerms: distribute (i-1)")
                        {
                            1
                        } else {
                            0
                        };
                    }
                    if let Some(m) = termorder.term(order[i]).get_multiplier() {
                        return if data
                            .distribute_int_mult_add(m)
                            .expect("RuleCollectTerms: distribute (i)")
                        {
                            1
                        } else {
                            0
                        };
                    }
                    // new coefficient
                    let vn1sz = data.vbank().get(vn1).expect("RuleCollectTerms: stale vn1").get_size();
                    coef1 = coef1.wrapping_add(coef2) & calc_mask(vn1sz);
                    let newcoeff = data.new_constant(vn1sz, coef1);
                    let zerocoeff = data.new_constant(vn1sz, 0);
                    let (op_im1, slot_im1) = {
                        let e = termorder.term(order[i - 1]);
                        (e.get_op(), e.get_slot())
                    };
                    data.op_set_input(op_im1, zerocoeff, slot_im1)
                        .expect("RuleCollectTerms: op_set_input zerocoeff");
                    let (op_i, slot_i) = {
                        let e = termorder.term(order[i]);
                        (e.get_op(), e.get_slot())
                    };
                    if coef1 == 0 {
                        data.op_set_input(op_i, newcoeff, slot_i)
                            .expect("RuleCollectTerms: op_set_input newcoeff");
                    } else {
                        let addr = data.obank().get(op_i).expect("RuleCollectTerms: stale op_i").get_addr().clone();
                        let nextop = data.new_op(2, addr);
                        let new_out = data
                            .new_unique_out(vn1sz, nextop)
                            .expect("RuleCollectTerms: new_unique_out");
                        set_opcode_typed(data, nextop, OpCode::CPUI_INT_MULT);
                        data.op_set_input(nextop, vn1, 0).expect("RuleCollectTerms: mult in0");
                        data.op_set_input(nextop, newcoeff, 1).expect("RuleCollectTerms: mult in1");
                        data.op_insert_before(nextop, op_i);
                        data.op_set_input(op_i, new_out, slot_i)
                            .expect("RuleCollectTerms: op_set_input new_out");
                    }
                    refresh_partial_sums(data, op_i, op);
                    refresh_partial_sums(data, op_im1, op);
                    return 1;
                }
                i += 1;
            }
        }
        let mut coef1: uintb = 0;
        let mut nonzerocount: i32 = 0;
        let mut lastconst: usize = 0;
        let mut j = order.len();
        while j > i {
            j -= 1;
            if termorder.term(order[j]).get_multiplier().is_some() {
                continue;
            }
            let vnj = termorder.term(order[j]).get_varnode();
            let val = data.vbank().get(vnj).expect("RuleCollectTerms: stale vnj").get_offset();
            if val != 0 {
                nonzerocount += 1;
                coef1 = coef1.wrapping_add(val); // Sum up all the constants
                lastconst = j;
            }
        }
        // Must sum at least two things
        if nonzerocount <= 1 {
            return 0;
        }
        if crate::kuna_globalarrayanchor::preserve_array_base(data, op) {
            return 0;
        }
        let vn1 = termorder.term(order[lastconst]).get_varnode();
        let vn1sz = data.vbank().get(vn1).expect("RuleCollectTerms: stale lastconst vn").get_size();
        coef1 &= calc_mask(vn1sz);
        // Lump all the non-zero constants into one varnode
        for &edge_idx in &order[(lastconst + 1)..] {
            if termorder.term(edge_idx).get_multiplier().is_none() {
                let zero = data.new_constant(vn1sz, 0);
                let (op_j, slot_j) = {
                    let e = termorder.term(edge_idx);
                    (e.get_op(), e.get_slot())
                };
                data.op_set_input(op_j, zero, slot_j).expect("RuleCollectTerms: zero out constant");
                refresh_partial_sums(data, op_j, op);
            }
        }
        let lumped = data.new_constant(vn1sz, coef1);
        let (op_lc, slot_lc) = {
            let e = termorder.term(order[lastconst]);
            (e.get_op(), e.get_slot())
        };
        data.op_set_input(op_lc, lumped, slot_lc).expect("RuleCollectTerms: lumped constant");
        refresh_partial_sums(data, op_lc, op);

        1
    }
}

// =============================================================================
// RuleSelectCse (ruleaction.cc:179-210)
// =============================================================================

/// Look for common sub-expressions built from a restricted set of ops
/// (C++ `RuleSelectCse`).
pub struct RuleSelectCse {
    group: String,
    /// Memoized `heritage_pass(addr)` results for the current heritage epoch.
    /// The `LocationMap` is read-only while an oppool wave runs, but the same
    /// stack/context addresses are queried for thousands of candidate pairs
    /// across the pool's restarts; the BTree range query is otherwise repeated
    /// every time.  Invalidated on [`Rule::reset`] and whenever `epoch` moves.
    hp_cache: crate::kuna_fasthash::FxHashMap<kuna_base::address::Address, int4>,
    /// The heritage pass and the long pool run both memos are for.  A shorter
    /// run ([`Funcdata::long_rule_run`] is 0) remembers nothing.
    epoch: (int4, u32),
    /// Dirty-generation memo for the full `(in0 varnode, opcode)` sibling
    /// group.  Value is the root varnode's `dirty_gen` when a full scan last
    /// found nothing to eliminate.  A later offer with the same generation has
    /// an identical hash list and is a no-op, so the repeated full descend scan
    /// that every sibling triggers is skipped.  Cleared with `hp_cache`.
    cse_done: crate::kuna_fasthash::FxHashMap<(VarnodeId, OpCode), u64>,
}

impl RuleSelectCse {
    /// Rule `RuleSelectCse` (name "selectcse").
    pub fn new(g: impl Into<String>) -> RuleSelectCse {
        RuleSelectCse {
            group: g.into(),
            hp_cache: crate::kuna_fasthash::FxHashMap::default(),
            epoch: (-1, 0),
            cse_done: crate::kuna_fasthash::FxHashMap::default(),
        }
    }

    /// `Funcdata::heritage_pass` memoized for the current epoch.
    fn heritage_pass_cached(&mut self, data: &Funcdata, addr: &kuna_base::address::Address) -> int4 {
        if self.epoch.1 == 0 {
            return data.heritage_pass(addr);
        }
        if let Some(pass) = self.hp_cache.get(addr) {
            return *pass;
        }
        let pass = data.heritage_pass(addr);
        self.hp_cache.insert(addr.clone(), pass);
        pass
    }
}

impl Rule for RuleSelectCse {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleSelectCse::new(self.group.clone())))
    }

    fn reset(&mut self, _data: &mut Funcdata) {
        self.hp_cache.clear();
        self.epoch = (-1, 0);
        self.cse_done.clear();
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        // For division optimization corrections
        vec![OpCode::CPUI_SUBPIECE, OpCode::CPUI_INT_SRIGHT]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        // Drop the memo when heritage moved to a new pass (a rebuild without
        // a Rule::reset still changes the LocationMap answers), and between long
        // runs, where changes to ops advanced no generation.
        let epoch = (data.get_heritage_pass(), data.long_rule_run());
        if epoch != self.epoch {
            self.hp_cache.clear();
            self.cse_done.clear();
            self.epoch = epoch;
        }
        let vn = data.obank().get(op).expect("RuleSelectCse: stale op").get_in(0).expect(
            "RuleSelectCse: op has no in0",
        );
        let opc = data.obank().get(op).expect("RuleSelectCse: stale op").code();
        if crate::p3_dataflow::ruleaction_7::RulePtrFlow::is_live(data) {
            if let Some(out) = data.obank().get(op).expect("RuleSelectCse: stale op").get_out() {
                let addr = data.vbank().get(out).expect("RuleSelectCse: stale out").get_addr().clone();
                if self.heritage_pass_cached(data, &addr) < 0 {
                    return 0;
                }
            }
        }

        if epoch.1 == 0 {
            return self.run_group(vn, opc, data);
        }
        let gen = data.vbank().dirty_gen(vn);
        let key = (vn, opc);
        if self.cse_done.get(&key).copied() == Some(gen) {
            return 0;
        }
        let res = self.run_group(vn, opc, data);
        // Only a scan that removed nothing settles the group: a run of equal
        // ops is merged in disjoint pairs, so one scan leaves half of a run of
        // four, which the next offer merges.
        if res == 0 {
            self.cse_done.insert(key, gen);
        }
        res
    }
}

impl RuleSelectCse {
    fn run_group(&mut self, vn: VarnodeId, opc: OpCode, data: &mut Funcdata) -> int4 {
        // (kuna) `getCseHash`/`cseEliminateList`/`cseElimination` are ported
        // (op.rs / funcdata_op.rs), and the `isHeritaged(outvn)` test —
        // `Funcdata::isHeritaged(vn) = heritage.heritagePass(vn->getAddr()) >= 0`
        // (funcdata.hh:274) — is now satisfiable via the owned Heritage engine
        // (`Funcdata::heritage_pass`).  This is the keystone for the signed
        // division/modulo correction `(x s/ N) + (x s>> 63) - (x s>> 63)`: the
        // two identical `x s>> 63` ops must CSE-merge before `RuleCollectTerms`
        // can cancel them.

        let descend: Vec<OpId> =
            data.vbank().get(vn).expect("RuleSelectCse: stale vn").descend_iter().collect();
        let mut list: Vec<(kuna_base::types::uintm, OpId)> = Vec::new();
        for otherop in descend {
            let ob = data.obank().get(otherop).expect("RuleSelectCse: stale descend op");
            if ob.code() != opc {
                continue;
            }
            let hash = crate::op::get_cse_hash(ob, data.vbank());
            if hash == 0 {
                continue;
            }
            list.push((hash, otherop));
        }
        if list.len() <= 1 {
            return 0;
        }
        let mut vlist: Vec<VarnodeId> = Vec::new();
        data.cse_eliminate_list(&mut list, &mut vlist, |fd, v| {
            // C++ `Funcdata::isHeritaged(vn) = heritage.heritagePass(vn->getAddr()) >= 0`,
            // memoized per heritage epoch on this rule.
            let addr = fd.vbank().get(v).expect("RuleSelectCse: stale isHeritaged vn").get_addr().clone();
            self.heritage_pass_cached(fd, &addr) >= 0
        })
        .expect("RuleSelectCse: cseEliminateList");
        if vlist.is_empty() {
            return 0;
        }
        1
    }
}

// =============================================================================
// RulePiece2Zext (ruleaction.cc:212-231)
// =============================================================================

/// Concatenation with 0 becomes an extension: `V = concat(#0,W) => V = zext(W)`
/// (C++ `RulePiece2Zext`).
pub struct RulePiece2Zext {
    group: String,
}

impl RulePiece2Zext {
    /// Rule `RulePiece2Zext` (name "piece2zext").
    pub fn new(g: impl Into<String>) -> RulePiece2Zext {
        RulePiece2Zext { group: g.into() }
    }
}

impl Rule for RulePiece2Zext {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RulePiece2Zext::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_PIECE]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        // Constant must be most significant bits
        let constvn = data.obank().get(op).expect("RulePiece2Zext: stale op").get_in(0).expect(
            "RulePiece2Zext: PIECE has no in0",
        );
        let cv = data.vbank().get(constvn).expect("RulePiece2Zext: stale constvn");
        // Must append with constant
        // (kuna) or with the register half above the runtime's `argc`.
        if !cv.is_constant() && !crate::p4_calls::kuna_statedcall::above_argument(data, op) {
            return 0;
        }
        // of value 0
        if cv.is_constant() && cv.get_offset() != 0 {
            return 0;
        }
        // Remove the constant
        data.op_remove_input(op, 0);
        set_opcode_typed(data, op, OpCode::CPUI_INT_ZEXT);
        1
    }
}

// =============================================================================
// RulePiece2Sext (ruleaction.cc:233-260)
// =============================================================================

/// Concatenation with sign bits becomes an extension:
/// `concat( V s>> #0x1f , V) => sext(V)` (C++ `RulePiece2Sext`).
pub struct RulePiece2Sext {
    group: String,
}

impl RulePiece2Sext {
    /// Rule `RulePiece2Sext` (name "piece2sext").
    pub fn new(g: impl Into<String>) -> RulePiece2Sext {
        RulePiece2Sext { group: g.into() }
    }
}

impl Rule for RulePiece2Sext {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RulePiece2Sext::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_PIECE]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let shiftout = data.obank().get(op).expect("RulePiece2Sext: stale op").get_in(0).expect(
            "RulePiece2Sext: PIECE has no in0",
        );
        if !data.vbank().get(shiftout).expect("RulePiece2Sext: stale shiftout").is_written() {
            return 0;
        }
        let shiftop = data
            .vbank()
            .get(shiftout)
            .expect("RulePiece2Sext: stale shiftout")
            .get_def()
            .expect("RulePiece2Sext: written shiftout has no def");
        if data.obank().get(shiftop).expect("RulePiece2Sext: stale shiftop").code()
            != OpCode::CPUI_INT_SRIGHT
        {
            return 0;
        }
        let sh_in1 = data.obank().get(shiftop).expect("RulePiece2Sext: stale shiftop").get_in(1)
            .expect("RulePiece2Sext: SRIGHT has no in1");
        if !data.vbank().get(sh_in1).expect("RulePiece2Sext: stale sh_in1").is_constant() {
            return 0;
        }
        let n = data.vbank().get(sh_in1).expect("RulePiece2Sext: stale sh_in1").get_offset() as int4;
        let x = data.obank().get(shiftop).expect("RulePiece2Sext: stale shiftop").get_in(0).expect(
            "RulePiece2Sext: SRIGHT has no in0",
        );
        let op_in1 = data.obank().get(op).expect("RulePiece2Sext: stale op").get_in(1).expect(
            "RulePiece2Sext: PIECE has no in1",
        );
        if x != op_in1 {
            return 0;
        }
        let xsize = data.vbank().get(x).expect("RulePiece2Sext: stale x").get_size();
        if n != 8 * xsize - 1 {
            return 0;
        }

        data.op_remove_input(op, 0);
        set_opcode_typed(data, op, OpCode::CPUI_INT_SEXT);
        1
    }
}

// =============================================================================
// RuleBxor2NotEqual (ruleaction.cc:262-275)
// =============================================================================

/// Eliminate BOOL_XOR: `V ^^ W => V != W` (C++ `RuleBxor2NotEqual`).
pub struct RuleBxor2NotEqual {
    group: String,
}

impl RuleBxor2NotEqual {
    /// Rule `RuleBxor2NotEqual` (name "bxor2notequal").
    pub fn new(g: impl Into<String>) -> RuleBxor2NotEqual {
        RuleBxor2NotEqual { group: g.into() }
    }
}

impl Rule for RuleBxor2NotEqual {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleBxor2NotEqual::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_BOOL_XOR]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        set_opcode_typed(data, op, OpCode::CPUI_INT_NOTEQUAL);
        1
    }
}

// =============================================================================
// RuleOrMask (ruleaction.cc:277-301)
// =============================================================================

/// Simplify INT_OR with full mask: `V = W | 0xffff => V = W` (C++ `RuleOrMask`).
pub struct RuleOrMask {
    group: String,
}

impl RuleOrMask {
    /// Rule `RuleOrMask` (name "ormask").
    pub fn new(g: impl Into<String>) -> RuleOrMask {
        RuleOrMask { group: g.into() }
    }
}

impl Rule for RuleOrMask {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleOrMask::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_OR]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let outvn = data.obank().get(op).expect("RuleOrMask: stale op").get_out().expect(
            "RuleOrMask: INT_OR has no output",
        );
        let size = data.vbank().get(outvn).expect("RuleOrMask: stale outvn").get_size();
        // FIXME: uintb should be arbitrary precision
        if size > SIZEOF_UINTB {
            return 0;
        }
        let constvn = data.obank().get(op).expect("RuleOrMask: stale op").get_in(1).expect(
            "RuleOrMask: INT_OR has no in1",
        );
        if !data.vbank().get(constvn).expect("RuleOrMask: stale constvn").is_constant() {
            return 0;
        }
        let val = data.vbank().get(constvn).expect("RuleOrMask: stale constvn").get_offset();
        let mask = calc_mask(size);
        if (val & mask) != mask {
            return 0;
        }
        set_opcode_typed(data, op, OpCode::CPUI_COPY);
        data.op_set_input(op, constvn, 0).expect("RuleOrMask: op_set_input");
        data.op_remove_input(op, 1);
        1
    }
}

// =============================================================================
// RuleAndMask (ruleaction.cc:303-343)
// =============================================================================

/// Collapse unnecessary INT_AND (C++ `RuleAndMask`).
pub struct RuleAndMask {
    group: String,
}

impl RuleAndMask {
    /// Rule `RuleAndMask` (name "andmask").
    pub fn new(g: impl Into<String>) -> RuleAndMask {
        RuleAndMask { group: g.into() }
    }
}

impl Rule for RuleAndMask {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleAndMask::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_AND]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let outvn = data.obank().get(op).expect("RuleAndMask: stale op").get_out().expect(
            "RuleAndMask: INT_AND has no output",
        );
        let size = data.vbank().get(outvn).expect("RuleAndMask: stale outvn").get_size();

        // FIXME: uintb should be arbitrary precision
        if size > SIZEOF_UINTB {
            return 0;
        }
        let in0 = data.obank().get(op).expect("RuleAndMask: stale op").get_in(0).expect(
            "RuleAndMask: INT_AND has no in0",
        );
        // (kuna) A pad rounding a frame address up reads the frame as
        // kuna_framealign does.
        let in1 = data.obank().get(op).expect("RuleAndMask: stale op").get_in(1).expect(
            "RuleAndMask: INT_AND has no in1",
        );
        let low = data.vbank().get(in1).filter(|v| v.is_constant()).map(|v| v.get_offset());
        if let Some(pad) = low.and_then(|low| kuna_framealign::frame_pad(data, in0, low)) {
            let vn = data.new_constant(size, pad);
            set_opcode_typed(data, op, OpCode::CPUI_COPY);
            data.op_remove_input(op, 1);
            data.op_set_input(op, vn, 0).expect("RuleAndMask: op_set_input");
            return 1;
        }
        let mask1 = kuna_framealign::and_operand_nz_mask(data, in0, op);
        let andmask: uintb = if mask1 == 0 {
            0
        } else {
            let in1 = data.obank().get(op).expect("RuleAndMask: stale op").get_in(1).expect(
                "RuleAndMask: INT_AND has no in1",
            );
            let mask2 = data.vbank().get(in1).expect("RuleAndMask: stale in1").get_nz_mask();
            mask1 & mask2
        };

        // C++ evaluates `op->getOut()->getConsume()` only in the second branch; it
        // has no side effects so hoisting it does not change behavior.
        let consume = data.vbank().get(outvn).expect("RuleAndMask: stale outvn").get_consume();
        let vn: VarnodeId;
        // Result of AND is always zero
        if andmask == 0 || (andmask & consume) == 0 {
            vn = data.new_constant(size, 0);
        } else if andmask == mask1 {
            let in1 = data.obank().get(op).expect("RuleAndMask: stale op").get_in(1).expect(
                "RuleAndMask: INT_AND has no in1",
            );
            if !data.vbank().get(in1).expect("RuleAndMask: stale in1").is_constant() {
                return 0;
            }
            // Result of AND is equal to input(0)
            vn = data.obank().get(op).expect("RuleAndMask: stale op").get_in(0).expect(
                "RuleAndMask: INT_AND has no in0",
            );
        } else {
            // else return 0;
            return 0;
        }
        if !data.vbank().get(vn).expect("RuleAndMask: stale vn").is_heritage_known() {
            return 0;
        }

        set_opcode_typed(data, op, OpCode::CPUI_COPY);
        data.op_remove_input(op, 1);
        data.op_set_input(op, vn, 0).expect("RuleAndMask: op_set_input");
        1
    }
}

// =============================================================================
// RuleOrConsume (ruleaction.cc:345-372)
// =============================================================================

/// Simplify OR/XOR with unconsumed input:
/// `V = A | B => V = B  if nzm(A) & consume(V) == 0` (C++ `RuleOrConsume`).
pub struct RuleOrConsume {
    group: String,
}

impl RuleOrConsume {
    /// Rule `RuleOrConsume` (name "orconsume").
    pub fn new(g: impl Into<String>) -> RuleOrConsume {
        RuleOrConsume { group: g.into() }
    }
}

impl Rule for RuleOrConsume {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleOrConsume::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_OR, OpCode::CPUI_INT_XOR]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let outvn = data.obank().get(op).expect("RuleOrConsume: stale op").get_out().expect(
            "RuleOrConsume: op has no output",
        );
        let size = data.vbank().get(outvn).expect("RuleOrConsume: stale outvn").get_size();
        // FIXME: uintb should be arbitrary precision
        if size > SIZEOF_UINTB {
            return 0;
        }
        let consume = data.vbank().get(outvn).expect("RuleOrConsume: stale outvn").get_consume();
        let in0 = data.obank().get(op).expect("RuleOrConsume: stale op").get_in(0).expect(
            "RuleOrConsume: op has no in0",
        );
        let nzm0 = data.vbank().get(in0).expect("RuleOrConsume: stale in0").get_nz_mask();
        if (consume & nzm0) == 0 {
            data.op_remove_input(op, 0);
            set_opcode_typed(data, op, OpCode::CPUI_COPY);
            return 1;
        }
        let in1 = data.obank().get(op).expect("RuleOrConsume: stale op").get_in(1).expect(
            "RuleOrConsume: op has no in1",
        );
        let nzm1 = data.vbank().get(in1).expect("RuleOrConsume: stale in1").get_nz_mask();
        if (consume & nzm1) == 0 {
            data.op_remove_input(op, 1);
            set_opcode_typed(data, op, OpCode::CPUI_COPY);
            return 1;
        }
        0
    }
}

// =============================================================================
// RuleOrCollapse (ruleaction.cc:374-402)
// =============================================================================

/// Collapse unnecessary INT_OR: replace `V | c` with `c` if every bit not set in
/// `c` is also not set in `V` (C++ `RuleOrCollapse`).
pub struct RuleOrCollapse {
    group: String,
}

impl RuleOrCollapse {
    /// Rule `RuleOrCollapse` (name "orcollapse").
    pub fn new(g: impl Into<String>) -> RuleOrCollapse {
        RuleOrCollapse { group: g.into() }
    }
}

impl Rule for RuleOrCollapse {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleOrCollapse::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_OR]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let outvn = data.obank().get(op).expect("RuleOrCollapse: stale op").get_out().expect(
            "RuleOrCollapse: INT_OR has no output",
        );
        let size = data.vbank().get(outvn).expect("RuleOrCollapse: stale outvn").get_size();

        let vn = data.obank().get(op).expect("RuleOrCollapse: stale op").get_in(1).expect(
            "RuleOrCollapse: INT_OR has no in1",
        );
        if !data.vbank().get(vn).expect("RuleOrCollapse: stale vn").is_constant() {
            return 0;
        }
        // FIXME: uintb should be arbitrary precision
        if size > SIZEOF_UINTB {
            return 0;
        }
        let in0 = data.obank().get(op).expect("RuleOrCollapse: stale op").get_in(0).expect(
            "RuleOrCollapse: INT_OR has no in0",
        );
        let mask = data.vbank().get(in0).expect("RuleOrCollapse: stale in0").get_nz_mask();
        let val = data.vbank().get(vn).expect("RuleOrCollapse: stale vn").get_offset();
        // first param may turn on other bits
        if (mask | val) != val {
            return 0;
        }

        set_opcode_typed(data, op, OpCode::CPUI_COPY);
        data.op_remove_input(op, 0);
        1
    }
}

// =============================================================================
// RuleAndOrLump (ruleaction.cc:404-443)
// =============================================================================

/// Collapse constants in logical expressions: `(V & c) & d => V & (c & d)`
/// (C++ `RuleAndOrLump`).
pub struct RuleAndOrLump {
    group: String,
}

impl RuleAndOrLump {
    /// Rule `RuleAndOrLump` (name "andorlump").
    pub fn new(g: impl Into<String>) -> RuleAndOrLump {
        RuleAndOrLump { group: g.into() }
    }
}

impl Rule for RuleAndOrLump {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleAndOrLump::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_AND, OpCode::CPUI_INT_OR, OpCode::CPUI_INT_XOR]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let opc = data.obank().get(op).expect("RuleAndOrLump: stale op").code();
        let op_in1 = data.obank().get(op).expect("RuleAndOrLump: stale op").get_in(1).expect(
            "RuleAndOrLump: op has no in1",
        );
        if !data.vbank().get(op_in1).expect("RuleAndOrLump: stale op_in1").is_constant() {
            return 0;
        }
        let vn1 = data.obank().get(op).expect("RuleAndOrLump: stale op").get_in(0).expect(
            "RuleAndOrLump: op has no in0",
        );
        if !data.vbank().get(vn1).expect("RuleAndOrLump: stale vn1").is_written() {
            return 0;
        }
        let op2 = data.vbank().get(vn1).expect("RuleAndOrLump: stale vn1").get_def().expect(
            "RuleAndOrLump: written vn1 has no def",
        );
        // Must be same op
        if data.obank().get(op2).expect("RuleAndOrLump: stale op2").code() != opc {
            return 0;
        }
        let op2_in1 = data.obank().get(op2).expect("RuleAndOrLump: stale op2").get_in(1).expect(
            "RuleAndOrLump: op2 has no in1",
        );
        if !data.vbank().get(op2_in1).expect("RuleAndOrLump: stale op2_in1").is_constant() {
            return 0;
        }
        let basevn = data.obank().get(op2).expect("RuleAndOrLump: stale op2").get_in(0).expect(
            "RuleAndOrLump: op2 has no in0",
        );
        if data.vbank().get(basevn).expect("RuleAndOrLump: stale basevn").is_free() {
            return 0;
        }

        let mut val = data.vbank().get(op_in1).expect("RuleAndOrLump: stale op_in1").get_offset();
        let val2 = data.vbank().get(op2_in1).expect("RuleAndOrLump: stale op2_in1").get_offset();
        if opc == OpCode::CPUI_INT_AND {
            val &= val2;
        } else if opc == OpCode::CPUI_INT_OR {
            val |= val2;
        } else if opc == OpCode::CPUI_INT_XOR {
            val ^= val2;
        }

        data.op_set_input(op, basevn, 0).expect("RuleAndOrLump: op_set_input basevn");
        let basevn_size = data.vbank().get(basevn).expect("RuleAndOrLump: stale basevn").get_size();
        let newc = data.new_constant(basevn_size, val);
        data.op_set_input(op, newc, 1).expect("RuleAndOrLump: op_set_input newc");
        1
    }
}

// =============================================================================
// RuleNegateIdentity (ruleaction.cc:445-475)
// =============================================================================

/// Apply INT_NEGATE identities: `V & ~V => #0, V | ~V -> #-1` (C++
/// `RuleNegateIdentity`).
pub struct RuleNegateIdentity {
    group: String,
}

impl RuleNegateIdentity {
    /// Rule `RuleNegateIdentity` (name "negateidentity").
    pub fn new(g: impl Into<String>) -> RuleNegateIdentity {
        RuleNegateIdentity { group: g.into() }
    }
}

impl Rule for RuleNegateIdentity {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleNegateIdentity::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_NEGATE]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn = data.obank().get(op).expect("RuleNegateIdentity: stale op").get_in(0).expect(
            "RuleNegateIdentity: NEGATE has no in0",
        );
        let out_vn = data.obank().get(op).expect("RuleNegateIdentity: stale op").get_out().expect(
            "RuleNegateIdentity: NEGATE has no output",
        );
        let descs: Vec<OpId> =
            data.vbank().get(out_vn).expect("RuleNegateIdentity: stale outVn").descend_iter().collect();
        for logic_op in descs {
            let opc = data.obank().get(logic_op).expect("RuleNegateIdentity: stale logicOp").code();
            if opc != OpCode::CPUI_INT_AND
                && opc != OpCode::CPUI_INT_OR
                && opc != OpCode::CPUI_INT_XOR
            {
                continue;
            }
            let slot = data.obank().get(logic_op).expect("RuleNegateIdentity: stale logicOp").get_slot(out_vn);
            let other = data.obank().get(logic_op).expect("RuleNegateIdentity: stale logicOp").get_in(1 - slot);
            if other != Some(vn) {
                continue;
            }
            let vn_size = data.vbank().get(vn).expect("RuleNegateIdentity: stale vn").get_size();
            let value = if opc != OpCode::CPUI_INT_AND { calc_mask(vn_size) } else { 0 };
            let newc = data.new_constant(vn_size, value);
            data.op_set_input(logic_op, newc, 0).expect("RuleNegateIdentity: op_set_input");
            data.op_remove_input(logic_op, 1);
            set_opcode_typed(data, logic_op, OpCode::CPUI_COPY);
            return 1;
        }
        0
    }
}

// =============================================================================
// RuleShiftBitops (ruleaction.cc:477-567)
// =============================================================================

/// Shifting away all non-zero bits of one side of a logical/arithmetic op:
/// `( V & 0xf000 ) << 4 => #0 << 4`, `( V + 0xf000 ) << 4 => V << 4`
/// (C++ `RuleShiftBitops`).
pub struct RuleShiftBitops {
    group: String,
}

impl RuleShiftBitops {
    /// Rule `RuleShiftBitops` (name "shiftbitops").
    pub fn new(g: impl Into<String>) -> RuleShiftBitops {
        RuleShiftBitops { group: g.into() }
    }
}

impl Rule for RuleShiftBitops {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleShiftBitops::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![
            OpCode::CPUI_INT_LEFT,
            OpCode::CPUI_INT_RIGHT,
            OpCode::CPUI_SUBPIECE,
            OpCode::CPUI_INT_MULT,
        ]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let constvn = data.obank().get(op).expect("RuleShiftBitops: stale op").get_in(1).expect(
            "RuleShiftBitops: op has no in1",
        );
        // Must be a constant shift
        if !data.vbank().get(constvn).expect("RuleShiftBitops: stale constvn").is_constant() {
            return 0;
        }
        let mut vn = data.obank().get(op).expect("RuleShiftBitops: stale op").get_in(0).expect(
            "RuleShiftBitops: op has no in0",
        );
        if !data.vbank().get(vn).expect("RuleShiftBitops: stale vn").is_written() {
            return 0;
        }
        // FIXME: Can't exceed uintb precision
        let vn_size = data.vbank().get(vn).expect("RuleShiftBitops: stale vn").get_size();
        if vn_size > SIZEOF_UINTB {
            return 0;
        }
        let sa: int4;
        let leftshift: bool;
        let op_code = data.obank().get(op).expect("RuleShiftBitops: stale op").code();
        let const_off =
            data.vbank().get(constvn).expect("RuleShiftBitops: stale constvn").get_offset();
        match op_code {
            OpCode::CPUI_INT_LEFT => {
                sa = const_off as int4;
                leftshift = true;
            }
            OpCode::CPUI_INT_RIGHT => {
                sa = const_off as int4;
                leftshift = false;
            }
            OpCode::CPUI_SUBPIECE => {
                sa = (const_off as int4) * 8;
                leftshift = false;
            }
            OpCode::CPUI_INT_MULT => {
                sa = leastsigbit_set(const_off);
                if sa == -1 {
                    return 0;
                }
                leftshift = true;
            }
            // default: return 0;			// Never reaches here
            _ => return 0,
        }

        let bitop = data.vbank().get(vn).expect("RuleShiftBitops: stale vn").get_def().expect(
            "RuleShiftBitops: written vn has no def",
        );
        let bitop_code = data.obank().get(bitop).expect("RuleShiftBitops: stale bitop").code();
        match bitop_code {
            // case CPUI_INT_AND: case CPUI_INT_OR: case CPUI_INT_XOR: break;
            OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => {}
            OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_ADD => {
                if !leftshift {
                    return 0;
                }
            }
            // default: return 0;
            _ => return 0,
        }

        let outvn = data.obank().get(op).expect("RuleShiftBitops: stale op").get_out().expect(
            "RuleShiftBitops: op has no output",
        );
        let numinput = data.obank().get(bitop).expect("RuleShiftBitops: stale bitop").num_input();
        let mut i = 0;
        while i < numinput {
            let bin = data.obank().get(bitop).expect("RuleShiftBitops: stale bitop").get_in(i)
                .expect("RuleShiftBitops: bitop input null");
            let mut nzm = data.vbank().get(bin).expect("RuleShiftBitops: stale bitop in").get_nz_mask();
            let out_size = data.vbank().get(outvn).expect("RuleShiftBitops: stale outvn").get_size();
            let mask = calc_mask(out_size);
            if leftshift {
                nzm = pcode_left(nzm, sa);
            } else {
                nzm = pcode_right(nzm, sa);
            }
            if (nzm & mask) == 0 {
                break;
            }
            i += 1;
        }
        if i == numinput {
            return 0;
        }
        match bitop_code {
            // case CPUI_INT_MULT: case CPUI_INT_AND:
            OpCode::CPUI_INT_MULT | OpCode::CPUI_INT_AND => {
                let vn_size = data.vbank().get(vn).expect("RuleShiftBitops: stale vn").get_size();
                vn = data.new_constant(vn_size, 0);
                data.op_set_input(op, vn, 0).expect("RuleShiftBitops: op_set_input const");
            }
            // case CPUI_INT_ADD: case CPUI_INT_XOR: case CPUI_INT_OR:
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_OR => {
                vn = data.obank().get(bitop).expect("RuleShiftBitops: stale bitop").get_in(1 - i)
                    .expect("RuleShiftBitops: bitop in (1-i) null");
                if !data.vbank().get(vn).expect("RuleShiftBitops: stale vn").is_heritage_known() {
                    return 0;
                }
                data.op_set_input(op, vn, 0).expect("RuleShiftBitops: op_set_input vn");
            }
            _ => {}
        }
        1
    }
}

// =============================================================================
// RuleRightShiftAnd (ruleaction.cc:569-601)
// =============================================================================

/// Simplify INT_RIGHT and INT_SRIGHT where an INT_AND mask becomes unnecessary:
/// `( V & 0xf000 ) >> 24 => V >> 24` (C++ `RuleRightShiftAnd`).
pub struct RuleRightShiftAnd {
    group: String,
}

impl RuleRightShiftAnd {
    /// Rule `RuleRightShiftAnd` (name "rightshiftand").
    pub fn new(g: impl Into<String>) -> RuleRightShiftAnd {
        RuleRightShiftAnd { group: g.into() }
    }
}

impl Rule for RuleRightShiftAnd {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleRightShiftAnd::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_RIGHT, OpCode::CPUI_INT_SRIGHT]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let const_vn = data.obank().get(op).expect("RuleRightShiftAnd: stale op").get_in(1).expect(
            "RuleRightShiftAnd: op has no in1",
        );
        if !data.vbank().get(const_vn).expect("RuleRightShiftAnd: stale constVn").is_constant() {
            return 0;
        }
        let in_vn = data.obank().get(op).expect("RuleRightShiftAnd: stale op").get_in(0).expect(
            "RuleRightShiftAnd: op has no in0",
        );
        if !data.vbank().get(in_vn).expect("RuleRightShiftAnd: stale inVn").is_written() {
            return 0;
        }
        let and_op = data.vbank().get(in_vn).expect("RuleRightShiftAnd: stale inVn").get_def().expect(
            "RuleRightShiftAnd: written inVn has no def",
        );
        if data.obank().get(and_op).expect("RuleRightShiftAnd: stale andOp").code()
            != OpCode::CPUI_INT_AND
        {
            return 0;
        }
        let mask_vn = data.obank().get(and_op).expect("RuleRightShiftAnd: stale andOp").get_in(1).expect(
            "RuleRightShiftAnd: andOp has no in1",
        );
        if !data.vbank().get(mask_vn).expect("RuleRightShiftAnd: stale maskVn").is_constant() {
            return 0;
        }

        let sa = data.vbank().get(const_vn).expect("RuleRightShiftAnd: stale constVn").get_offset() as int4;
        // sa is a data-derived p-code shift count that can be >= 64 (or negative
        // after the (int4) truncation); the C++ raw `>>` on the x86-64 reference
        // build masks the count to 6 bits (`>> 64` behaves like `>> 0`), so use
        // wshr (wrapping_shr, count taken mod 64) to replicate that exactly.
        let mask = data.vbank().get(mask_vn).expect("RuleRightShiftAnd: stale maskVn").get_offset().wshr(sa as u32);
        let root_vn = data.obank().get(and_op).expect("RuleRightShiftAnd: stale andOp").get_in(0).expect(
            "RuleRightShiftAnd: andOp has no in0",
        );
        let root_size = data.vbank().get(root_vn).expect("RuleRightShiftAnd: stale rootVn").get_size();
        let full = calc_mask(root_size).wshr(sa as u32);
        if full != mask {
            return 0;
        }
        if data.vbank().get(root_vn).expect("RuleRightShiftAnd: stale rootVn").is_free() {
            return 0;
        }
        // Bypass the INT_AND
        data.op_set_input(op, root_vn, 0).expect("RuleRightShiftAnd: op_set_input");
        1
    }
}

// =============================================================================
// RuleIntLessEqual (ruleaction.cc:603-618)
// =============================================================================

/// Convert LESSEQUAL to LESS: `V <= c => V < (c+1)` (C++ `RuleIntLessEqual`).
pub struct RuleIntLessEqual {
    group: String,
}

impl RuleIntLessEqual {
    /// Rule `RuleIntLessEqual` (name "intlessequal").
    pub fn new(g: impl Into<String>) -> RuleIntLessEqual {
        RuleIntLessEqual { group: g.into() }
    }
}

impl Rule for RuleIntLessEqual {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleIntLessEqual::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_LESSEQUAL, OpCode::CPUI_INT_SLESSEQUAL]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if data.replace_lessequal(op).expect("RuleIntLessEqual: replace_lessequal") {
            1
        } else {
            0
        }
    }
}

// =============================================================================
// RuleEquality (ruleaction.cc:620-644)
// =============================================================================

/// Collapse INT_EQUAL and INT_NOTEQUAL: `f(V,W) == f(V,W) => true` (C++
/// `RuleEquality`).
pub struct RuleEquality {
    group: String,
}

impl RuleEquality {
    /// Rule `RuleEquality` (name "equality").
    pub fn new(g: impl Into<String>) -> RuleEquality {
        RuleEquality { group: g.into() }
    }
}

impl Rule for RuleEquality {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleEquality::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_EQUAL, OpCode::CPUI_INT_NOTEQUAL]
    }

    fn apply_op(&mut self, op: OpId, _data: &mut Funcdata) -> int4 {
        //   ... opSetOpcode(COPY); opRemoveInput(1); newConstant; opSetInput ...
        // STUB(expression): `functionalEquality` lives in expression.cc (not yet
        // ported), so the gating predicate is unavailable and the rule defers
        // before any mutation.  No change.
        let _ = op;
        0
    }
}

// =============================================================================
// RuleTermOrder (ruleaction.cc:646-675) — Reversible rules
// =============================================================================

/// Order the inputs to commutative operations (constants come last)
/// (C++ `RuleTermOrder`).
pub struct RuleTermOrder {
    group: String,
}

impl RuleTermOrder {
    /// Rule `RuleTermOrder` (name "termorder").
    pub fn new(g: impl Into<String>) -> RuleTermOrder {
        RuleTermOrder { group: g.into() }
    }
}

impl Rule for RuleTermOrder {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleTermOrder::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        // FIXME:  All the commutative ops -- Use the TypeOp::commutative function
        // uint4 list[]={ CPUI_INT_EQUAL, CPUI_INT_NOTEQUAL, CPUI_INT_ADD, CPUI_INT_CARRY,
        //   CPUI_INT_SCARRY, CPUI_INT_XOR, CPUI_INT_AND, CPUI_INT_OR, CPUI_INT_MULT,
        //   CPUI_BOOL_XOR, CPUI_BOOL_AND, CPUI_BOOL_OR, CPUI_FLOAT_EQUAL,
        //   CPUI_FLOAT_NOTEQUAL, CPUI_FLOAT_ADD, CPUI_FLOAT_MULT };
        vec![
            OpCode::CPUI_INT_EQUAL,
            OpCode::CPUI_INT_NOTEQUAL,
            OpCode::CPUI_INT_ADD,
            OpCode::CPUI_INT_CARRY,
            OpCode::CPUI_INT_SCARRY,
            OpCode::CPUI_INT_XOR,
            OpCode::CPUI_INT_AND,
            OpCode::CPUI_INT_OR,
            OpCode::CPUI_INT_MULT,
            OpCode::CPUI_BOOL_XOR,
            OpCode::CPUI_BOOL_AND,
            OpCode::CPUI_BOOL_OR,
            OpCode::CPUI_FLOAT_EQUAL,
            OpCode::CPUI_FLOAT_NOTEQUAL,
            OpCode::CPUI_FLOAT_ADD,
            OpCode::CPUI_FLOAT_MULT,
        ]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn1 = data.obank().get(op).expect("RuleTermOrder: stale op").get_in(0).expect(
            "RuleTermOrder: op has no in0",
        );
        let vn2 = data.obank().get(op).expect("RuleTermOrder: stale op").get_in(1).expect(
            "RuleTermOrder: op has no in1",
        );
        let vn1_const = data.vbank().get(vn1).expect("RuleTermOrder: stale vn1").is_constant();
        let vn2_const = data.vbank().get(vn2).expect("RuleTermOrder: stale vn2").is_constant();
        if vn1_const && !vn2_const {
            // Reverse the order of the terms
            data.op_swap_input(op, 0, 1);
            return 1;
        }
        0
    }
}

// =============================================================================
// RulePullsubMulti (ruleaction.cc:677-953) — and its shared statics
// =============================================================================

/// Pull SUBPIECE back through MULTIEQUAL (C++ `RulePullsubMulti`).
///
/// The static helpers `min_max_use`, `replace_descendants`, `accept_size`,
/// `build_subpiece`, `find_subpiece` are shared with [`RulePullsubIndirect`]
/// (which lives in this same batch and calls them); the C++ defines them on
/// `RulePullsubMulti` so they stay here as associated functions.
pub struct RulePullsubMulti {
    group: String,
}

impl RulePullsubMulti {
    /// Rule `RulePullsubMulti` (name "pullsub_multi").
    pub fn new(g: impl Into<String>) -> RulePullsubMulti {
        RulePullsubMulti { group: g.into() }
    }

    /// Compute minimum and maximum bytes being used (C++
    /// `RulePullsubMulti::minMaxUse`).  Reads only the IR, so it is portable.
    pub fn min_max_use(data: &Funcdata, vn: VarnodeId, max_byte: &mut int4, min_byte: &mut int4) {
        let in_size = data.vbank().get(vn).expect("minMaxUse: stale vn").get_size();
        *max_byte = -1;
        *min_byte = in_size;
        let descs: Vec<OpId> = data.vbank().get(vn).expect("minMaxUse: stale vn").descend_iter().collect();
        for op in descs {
            let opc = data.obank().get(op).expect("minMaxUse: stale op").code();
            if opc == OpCode::CPUI_SUBPIECE {
                let in1 = data.obank().get(op).expect("minMaxUse: stale op").get_in(1).expect(
                    "minMaxUse: SUBPIECE has no in1",
                );
                let min = data.vbank().get(in1).expect("minMaxUse: stale in1").get_offset() as int4;
                let outvn = data.obank().get(op).expect("minMaxUse: stale op").get_out().expect(
                    "minMaxUse: SUBPIECE has no output",
                );
                let outsize = data.vbank().get(outvn).expect("minMaxUse: stale outvn").get_size();
                let max = min + outsize - 1;
                if min < *min_byte {
                    *min_byte = min;
                }
                if max > *max_byte {
                    *max_byte = max;
                }
            } else {
                // By default assume all bytes are used
                *max_byte = in_size - 1;
                *min_byte = 0;
                return;
            }
        }
    }

    /// Return \b true if given size is a suitable truncated size (C++
    /// `RulePullsubMulti::acceptableSize`).
    pub fn acceptable_size(size: int4) -> bool {
        if size == 0 {
            return false;
        }
        if size >= 8 {
            return true;
        }
        if size == 1 || size == 2 || size == 4 || size == 8 {
            return true;
        }
        false
    }

    /// Build a SUBPIECE of the given base Varnode near its definition (C++
    /// `RulePullsubMulti::buildSubpiece`, `ruleaction.cc:777`).
    pub fn build_subpiece(
        data: &mut Funcdata,
        basevn: VarnodeId,
        outsize: u32,
        shift: u32,
    ) -> KunaResult<VarnodeId> {
        // Address newaddr; PcodeOp *new_op; Varnode *outvn;
        let basev = data.vbank().get(basevn).expect("build_subpiece: stale basevn");
        let base_is_input = basev.is_input();
        let base_is_written = basev.is_written();
        let base_addr = basev.get_addr().clone();
        let base_size = basev.get_size();
        let base_space = Rc::clone(basev.get_space());
        let newaddr: kuna_base::address::Address = if base_is_input {
            let bb0 = data.bblocks_get_block(0);
            data.bblocks_block_start(bb0)
        } else {
            let def = basev.get_def().expect("build_subpiece: undefined pullsub");
            data.obank().get(def).expect("build_subpiece: stale def").get_addr().clone()
        };

        // Compute the truncated-piece address (smalladdr1) and the usetmp flag.
        let mut smalladdr1: Option<kuna_base::address::Address> = None;
        let mut usetmp = false;
        if base_addr.is_join() {
            // C++: usetmp=true; joinrec = glb->findJoin(basevn->getOffset()); ...
            usetmp = true;
            let joinrec = data
                .get_arch()
                .manage()
                .find_join(base_addr.get_offset())
                .expect("build_subpiece: findJoin");
            if joinrec.num_pieces() > 1 {
                let mut skipleft = shift;
                // Move from least significant to most (i from numPieces-1 down to 0).
                let mut i = joinrec.num_pieces() - 1;
                loop {
                    let vdata = joinrec.get_piece(i);
                    let vsize = vdata.size;
                    if skipleft >= vsize {
                        skipleft -= vsize;
                    } else {
                        if skipleft + outsize > vsize {
                            break;
                        }
                        let vaddr = vdata.get_addr();
                        let vbe = vdata
                            .space
                            .as_ref()
                            .map(|s| s.is_big_endian())
                            .unwrap_or(false);
                        if vbe {
                            smalladdr1 = Some(&vaddr + (vsize - (outsize + skipleft)) as i64);
                        } else {
                            smalladdr1 = Some(&vaddr + skipleft as i64);
                        }
                        usetmp = false;
                        break;
                    }
                    if i == 0 {
                        break;
                    }
                    i -= 1;
                }
            }
        } else if !base_space.is_big_endian() {
            smalladdr1 = Some(&base_addr + shift as i64);
        } else {
            smalladdr1 = Some(&base_addr + (base_size as u32 - (shift + outsize)) as i64);
        }

        // Build new subpiece near definition of basevn.
        let new_op = data.new_op(2, newaddr);
        data.op_set_opcode_code(new_op, OpCode::CPUI_SUBPIECE);
        let outvn = if usetmp {
            data.new_unique_out(outsize as int4, new_op)?
        } else {
            let mut sa = smalladdr1.expect("build_subpiece: smalladdr1 unset");
            sa.renormalize(outsize as i32, data.get_arch().manage())
                .expect("build_subpiece: renormalize");
            data.new_varnode_out(outsize as int4, &sa, new_op)?
        };
        data.op_set_input(new_op, basevn, 0)?;
        let shiftc = data.new_constant(4, shift as uintb);
        data.op_set_input(new_op, shiftc, 1)?;

        if base_is_input {
            let bb0 = data.bblocks_get_block(0);
            data.op_insert_begin(new_op, bb0);
        } else {
            debug_assert!(base_is_written);
            let def =
                data.vbank().get(basevn).expect("build_subpiece: stale basevn").get_def().expect(
                    "build_subpiece: undefined pullsub",
                );
            data.op_insert_after(new_op, def);
        }
        Ok(outvn)
    }

    /// Find a predefined SUBPIECE of a base Varnode in the same block (C++
    /// `RulePullsubMulti::findSubpiece`, `ruleaction.cc:850`).
    pub fn find_subpiece(
        data: &Funcdata,
        basevn: VarnodeId,
        outsize: int4,
        shift: uintb,
    ) -> Option<VarnodeId> {
        let basev = data.vbank().get(basevn).expect("find_subpiece: stale basevn");
        let base_is_input = basev.is_input();
        let base_is_written = basev.is_written();
        let base_def = basev.get_def();
        let descs: Vec<OpId> = basev.descend_iter().collect();
        for prevop in descs {
            let pop = data.obank().get(prevop).expect("find_subpiece: stale prevop");
            if pop.code() != OpCode::CPUI_SUBPIECE {
                continue;
            }
            if base_is_input {
                let par = pop.get_parent().expect("find_subpiece: prevop has no parent");
                if data.bblocks_ref().block(par).get_index() != 0 {
                    continue;
                }
            }
            if !base_is_written {
                continue;
            }
            let def = base_def.expect("find_subpiece: written basevn has no def");
            let def_par =
                data.obank().get(def).expect("find_subpiece: stale def").get_parent();
            if def_par != pop.get_parent() {
                continue;
            }
            // Match the SUBPIECE form: in0==basevn, out size==outsize, in1 offset==shift
            let in0 = pop.get_in(0);
            let out = pop.get_out().expect("find_subpiece: SUBPIECE has no out");
            let in1 = pop.get_in(1).expect("find_subpiece: SUBPIECE has no in1");
            let out_size = data.vbank().get(out).expect("find_subpiece: stale out").get_size();
            let in1_off = data.vbank().get(in1).expect("find_subpiece: stale in1").get_offset();
            if in0 == Some(basevn) && out_size == outsize && in1_off == shift {
                return Some(out);
            }
        }
        None
    }

    /// (kuna) [`find_subpiece`](Self::find_subpiece) for a new reader, which
    /// may take bytes of the piece that nothing took so far.
    fn reuse_subpiece(data: &mut Funcdata, basevn: VarnodeId, outsize: int4, min_byte: int4) -> Option<VarnodeId> {
        let piece = Self::find_subpiece(data, basevn, outsize, min_byte as uintb)?;
        let read = if min_byte < SIZEOF_UINTB {
            data.vbank().get(basevn)?.get_consume() >> (8 * min_byte)
        } else {
            uintb::MAX
        };
        let v = data.vbank_mut().get_mut(piece)?;
        v.set_consume(v.get_consume() | read & calc_mask(outsize));
        Some(piece)
    }

    /// Replace given Varnode with the smaller `new_vn` in all (SUBPIECE)
    /// descendants (C++ `RulePullsubMulti::replaceDescendants`, `ruleaction.cc:720`).
    pub fn replace_descendants(
        data: &mut Funcdata,
        orig_vn: VarnodeId,
        new_vn: VarnodeId,
        _max_byte: int4,
        min_byte: int4,
    ) -> KunaResult<()> {
        let new_size = data.vbank().get(new_vn).expect("replace_descendants: stale new_vn").get_size();
        // Snapshot the descend list (C++ advances the iterator before mutating).
        let descs: Vec<OpId> =
            data.vbank().get(orig_vn).expect("replace_descendants: stale orig").descend_iter().collect();
        for op in descs {
            let opc = data.obank().get(op).expect("replace_descendants: stale op").code();
            if opc == OpCode::CPUI_SUBPIECE {
                let in1 = data.obank().get(op).expect("replace_descendants: stale op").get_in(1).expect(
                    "replace_descendants: SUBPIECE has no in1",
                );
                let trunc_amount =
                    data.vbank().get(in1).expect("replace_descendants: stale in1").get_offset() as int4;
                let outsz = {
                    let outv = data.obank().get(op).expect("replace_descendants: stale op").get_out().expect(
                        "replace_descendants: SUBPIECE has no out",
                    );
                    data.vbank().get(outv).expect("replace_descendants: stale out").get_size()
                };
                data.op_set_input(op, new_vn, 0)?;
                if new_size == outsz {
                    if trunc_amount != min_byte {
                        panic!("Could not perform -replaceDescendants-");
                    }
                    data.op_set_opcode_code(op, OpCode::CPUI_COPY);
                    data.op_remove_input(op, 1);
                } else if new_size > outsz {
                    let new_trunc = trunc_amount - min_byte;
                    if new_trunc < 0 {
                        panic!("Could not perform -replaceDescendants-");
                    }
                    if new_trunc != trunc_amount {
                        let nc = data.new_constant(4, new_trunc as uintb);
                        data.op_set_input(op, nc, 1)?;
                    }
                } else {
                    panic!("Could not perform -replaceDescendants-");
                }
            } else {
                panic!("Could not perform -replaceDescendants-");
            }
        }
        Ok(())
    }
}

impl Rule for RulePullsubMulti {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RulePullsubMulti::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_SUBPIECE]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let mut max_byte: int4 = 0;
        let mut min_byte: int4 = 0;

        let vn = data.obank().get(op).expect("RulePullsubMulti: stale op").get_in(0).expect(
            "RulePullsubMulti: SUBPIECE has no in0",
        );
        if !data.vbank().get(vn).expect("RulePullsubMulti: stale vn").is_written() {
            return 0;
        }
        let mult = data.vbank().get(vn).expect("RulePullsubMulti: stale vn").get_def().expect(
            "RulePullsubMulti: written vn has no def",
        );
        if data.obank().get(mult).expect("RulePullsubMulti: stale mult").code()
            != OpCode::CPUI_MULTIEQUAL
        {
            return 0;
        }
        // We only pull up, do not pull "down" to bottom of loop
        let parent = data.obank().get(mult).expect("RulePullsubMulti: stale mult").get_parent().expect(
            "RulePullsubMulti: mult has no parent",
        );
        if data.bblocks_ref().block(parent).has_loop_in() {
            return 0;
        }
        // Figure out what part of -vn- is used
        RulePullsubMulti::min_max_use(data, vn, &mut max_byte, &mut min_byte);
        let new_size = max_byte - min_byte + 1;
        let vn_size = data.vbank().get(vn).expect("RulePullsubMulti: stale vn").get_size();
        if max_byte < min_byte || new_size >= vn_size {
            return 0;
        }
        if !RulePullsubMulti::acceptable_size(new_size) {
            return 0;
        }
        let outvn = data.obank().get(op).expect("RulePullsubMulti: stale op").get_out().expect(
            "RulePullsubMulti: SUBPIECE has no output",
        );
        // Don't pull apart double precision
        let ov = data.vbank().get(outvn).expect("RulePullsubMulti: stale outvn");
        if ov.is_precis_lo() || ov.is_precis_hi() {
            return 0;
        }

        // Make sure we don't add new SUBPIECE ops that aren't going to cancel in some way
        if min_byte > SIZEOF_UINTB {
            return 0;
        }
        let mut consume: uintb = if min_byte < SIZEOF_UINTB {
            calc_mask(new_size) << (8 * min_byte)
        } else {
            0
        };
        // Check for use of bits outside of what gets truncated later
        consume = !consume;
        let branches = data.obank().get(mult).expect("RulePullsubMulti: stale mult").num_input();
        for i in 0..branches {
            let in_vn = data.obank().get(mult).expect("RulePullsubMulti: stale mult").get_in(i).expect(
                "RulePullsubMulti: mult input null",
            );
            // Check if bits not truncated are still used
            let in_consume = data.vbank().get(in_vn).expect("RulePullsubMulti: stale inVn").get_consume();
            if (consume & in_consume) != 0 {
                // Check if there's an extension that matches the truncation
                let in_written = data.vbank().get(in_vn).expect("RulePullsubMulti: stale inVn").is_written();
                if min_byte == 0 && in_written {
                    let def_op = data.vbank().get(in_vn).expect("RulePullsubMulti: stale inVn").get_def()
                        .expect("RulePullsubMulti: written inVn has no def");
                    let opc = data.obank().get(def_op).expect("RulePullsubMulti: stale defOp").code();
                    if opc == OpCode::CPUI_INT_ZEXT || opc == OpCode::CPUI_INT_SEXT {
                        let def_in0 = data.obank().get(def_op).expect("RulePullsubMulti: stale defOp").get_in(0)
                            .expect("RulePullsubMulti: ext has no in0");
                        let def_in0_size = data.vbank().get(def_in0).expect("RulePullsubMulti: stale def_in0").get_size();
                        if new_size == def_in0_size {
                            // We have matching extension, so new SUBPIECE will cancel anyway
                            continue;
                        }
                    }
                }
                return 0;
            }
        }

        // Address smalladdr2;
        let vn_addr = data.vbank().get(vn).expect("RulePullsubMulti: stale vn").get_addr().clone();
        let vn_space_be =
            data.vbank().get(vn).expect("RulePullsubMulti: stale vn").get_space().is_big_endian();
        let mut smalladdr2 = if !vn_space_be {
            &vn_addr + min_byte as i64
        } else {
            &vn_addr + (vn_size - max_byte - 1) as i64
        };

        // vector<Varnode *> params; for each MULTIEQUAL branch build/find a SUBPIECE.
        let mut params: Vec<VarnodeId> = Vec::with_capacity(branches as usize);
        for i in 0..branches {
            let vn_piece = data.obank().get(mult).expect("RulePullsubMulti: stale mult").get_in(i).expect(
                "RulePullsubMulti: mult input null",
            );
            // We have to be wary of exponential splittings here: reuse a previous SUBPIECE.
            let vn_sub = match RulePullsubMulti::reuse_subpiece(data, vn_piece, new_size, min_byte) {
                Some(s) => s,
                None => RulePullsubMulti::build_subpiece(
                    data,
                    vn_piece,
                    new_size as u32,
                    min_byte as u32,
                )
                .expect("RulePullsubMulti: build_subpiece"),
            };
            params.push(vn_sub);
        }

        // Build new multiequal near original multiequal.
        let mult_addr = data.obank().get(mult).expect("RulePullsubMulti: stale mult").get_addr().clone();
        let mult_parent = data.obank().get(mult).expect("RulePullsubMulti: stale mult").get_parent().expect(
            "RulePullsubMulti: mult has no parent",
        );
        let new_multi = data.new_op(params.len() as int4, mult_addr);
        smalladdr2
            .renormalize(new_size, data.get_arch().manage())
            .expect("RulePullsubMulti: renormalize");
        let new_vn = data
            .new_varnode_out(new_size, &smalladdr2, new_multi)
            .expect("RulePullsubMulti: newVarnodeOut");
        data.op_set_opcode_code(new_multi, OpCode::CPUI_MULTIEQUAL);
        data.op_set_all_input(new_multi, &params).expect("RulePullsubMulti: opSetAllInput");
        data.op_insert_begin(new_multi, mult_parent);

        RulePullsubMulti::replace_descendants(data, vn, new_vn, max_byte, min_byte)
            .expect("RulePullsubMulti: replaceDescendants");
        1
    }
}

// =============================================================================
// RulePullsubIndirect (ruleaction.cc:955-1020)
// =============================================================================

/// Pull-back SUBPIECE through INDIRECT (C++ `RulePullsubIndirect`).
///
/// The input piece starts at `minByte`, like the output piece; upstream takes
/// the triggering SUBPIECE's offset, which slices the wrong bytes (out of range
/// on big-endian) whenever another use reads a lower byte.
pub struct RulePullsubIndirect {
    group: String,
}

impl RulePullsubIndirect {
    /// Rule `RulePullsubIndirect` (name "pullsub_indirect").
    pub fn new(g: impl Into<String>) -> RulePullsubIndirect {
        RulePullsubIndirect { group: g.into() }
    }
}

impl Rule for RulePullsubIndirect {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RulePullsubIndirect::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_SUBPIECE]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn = data.obank().get(op).expect("RulePullsubIndirect: stale op").get_in(0).expect(
            "RulePullsubIndirect: SUBPIECE has no in0",
        );
        if !data.vbank().get(vn).expect("RulePullsubIndirect: stale vn").is_written() {
            return 0;
        }
        let vn_size = data.vbank().get(vn).expect("RulePullsubIndirect: stale vn").get_size();
        if vn_size > SIZEOF_UINTB {
            return 0;
        }
        let indir = data.vbank().get(vn).expect("RulePullsubIndirect: stale vn").get_def().expect(
            "RulePullsubIndirect: written vn has no def",
        );
        if data.obank().get(indir).expect("RulePullsubIndirect: stale indir").code()
            != OpCode::CPUI_INDIRECT
        {
            return 0;
        }
        let indir_in1 = data.obank().get(indir).expect("RulePullsubIndirect: stale indir").get_in(1).expect(
            "RulePullsubIndirect: INDIRECT has no in1",
        );
        let in1_space_type = data
            .vbank()
            .get(indir_in1)
            .expect("RulePullsubIndirect: stale indir_in1")
            .get_space()
            .get_type();
        if in1_space_type != kuna_base::space::spacetype::IPTR_IOP {
            return 0;
        }

        // The iop-space second input encodes the affected PcodeOp (the same
        // decode heritage's INDIRECT carve-out uses: op_iop_decode of the iop
        // varnode's offset — C++ `PcodeOp::getOpFromConst`).
        let iop_off = data
            .vbank()
            .get(indir_in1)
            .expect("RulePullsubIndirect: stale indir_in1")
            .get_addr()
            .get_offset();
        let targ_op = crate::funcdata_varnode::op_iop_decode(iop_off);
        if data.obank().get(targ_op).map(|o| o.is_dead()).unwrap_or(true) {
            return 0;
        }
        if data.vbank().get(vn).expect("RulePullsubIndirect: stale vn").is_addr_force() {
            return 0;
        }

        let mut max_byte: int4 = 0;
        let mut min_byte: int4 = 0;
        RulePullsubMulti::min_max_use(data, vn, &mut max_byte, &mut min_byte);
        let new_size = max_byte - min_byte + 1;
        if max_byte < min_byte || new_size >= vn_size {
            return 0;
        }
        if !RulePullsubMulti::acceptable_size(new_size) {
            return 0;
        }
        if super::kuna_stackstoreguard::keeps_store_indirect_whole(data, vn, targ_op) {
            return 0;
        }
        let outvn = data.obank().get(op).expect("RulePullsubIndirect: stale op").get_out().expect(
            "RulePullsubIndirect: SUBPIECE has no output",
        );
        // Don't pull apart double precision
        {
            let ov = data.vbank().get(outvn).expect("RulePullsubIndirect: stale outvn");
            if ov.is_precis_lo() || ov.is_precis_hi() {
                return 0;
            }
        }

        let consume: uintb = !(calc_mask(new_size) << (8 * min_byte));
        let indir_in0 = data.obank().get(indir).expect("RulePullsubIndirect: stale indir").get_in(0).expect(
            "RulePullsubIndirect: INDIRECT has no in0",
        );
        let in0_consume =
            data.vbank().get(indir_in0).expect("RulePullsubIndirect: stale indir_in0").get_consume();
        if (consume & in0_consume) != 0 {
            return 0;
        }

        // Compute the truncated-piece address (smalladdr2).
        let vn_addr = data.vbank().get(vn).expect("RulePullsubIndirect: stale vn").get_addr().clone();
        let vn_be =
            data.vbank().get(vn).expect("RulePullsubIndirect: stale vn").get_space().is_big_endian();
        let smalladdr2 = if !vn_be {
            &vn_addr + min_byte as i64
        } else {
            &vn_addr + (vn_size - max_byte - 1) as i64
        };

        let small2: VarnodeId;
        if data.obank().get(indir).expect("RulePullsubIndirect: stale indir").is_indirect_creation() {
            let possibleout =
                !data.vbank().get(indir_in0).expect("RulePullsubIndirect: stale indir_in0").is_indirect_zero();
            let new_ind = data.new_indirect_creation(targ_op, &smalladdr2, new_size, possibleout);
            small2 = data.obank().get(new_ind).expect("RulePullsubIndirect: stale new_ind").get_out().expect(
                "RulePullsubIndirect: newIndirectCreation has no out",
            );
        } else {
            let basevn = indir_in0;
            let small1 = match RulePullsubMulti::reuse_subpiece(data, basevn, new_size, min_byte) {
                Some(s) => s,
                None => RulePullsubMulti::build_subpiece(
                    data,
                    basevn,
                    new_size as u32,
                    min_byte as u32,
                )
                .expect("RulePullsubIndirect: build_subpiece"),
            };
            // Create new indirect near original indirect.
            let indir_addr =
                data.obank().get(indir).expect("RulePullsubIndirect: stale indir").get_addr().clone();
            let new_ind = data.new_op(2, indir_addr);
            data.op_set_opcode_code(new_ind, OpCode::CPUI_INDIRECT);
            small2 = data
                .new_varnode_out(new_size, &smalladdr2, new_ind)
                .expect("RulePullsubIndirect: newVarnodeOut");
            data.op_set_input(new_ind, small1, 0).expect("RulePullsubIndirect: opSetInput 0");
            let iop = data.new_varnode_iop(targ_op);
            data.op_set_input(new_ind, iop, 1).expect("RulePullsubIndirect: opSetInput 1");
            data.op_insert_before(new_ind, indir);
        }

        RulePullsubMulti::replace_descendants(data, vn, small2, max_byte, min_byte)
            .expect("RulePullsubIndirect: replaceDescendants");
        1
    }
}

// =============================================================================
// RulePushMulti (ruleaction.cc:1022-1138) — and its shared static findSubstitute
// =============================================================================

/// Simplify MULTIEQUAL where both branches hold the same value (C++
/// `RulePushMulti`).
pub struct RulePushMulti {
    group: String,
}

impl RulePushMulti {
    /// Rule `RulePushMulti` (name "push_multi").
    pub fn new(g: impl Into<String>) -> RulePushMulti {
        RulePushMulti { group: g.into() }
    }

    /// Find a previously existing MULTIEQUAL taking the given inputs in block
    /// `bb`, or an equivalent common sub-expression (C++
    /// `RulePushMulti::findSubstitute`, `ruleaction.cc:1032`).
    fn find_substitute(
        data: &Funcdata,
        in1: VarnodeId,
        in2: VarnodeId,
        bb: crate::context::BlockId,
        earliest: Option<OpId>,
    ) -> Option<OpId> {
        let descend: Vec<OpId> =
            data.vbank().get(in1).expect("find_substitute: stale in1").descend_iter().collect();
        for op in descend {
            let opref = data.obank().get(op).expect("find_substitute: stale descend op");
            if opref.get_parent() != Some(bb) {
                continue;
            }
            if opref.code() != OpCode::CPUI_MULTIEQUAL {
                continue;
            }
            if opref.get_in(0) != Some(in1) {
                continue;
            }
            if opref.get_in(1) != Some(in2) {
                continue;
            }
            return Some(op);
        }
        if in1 == in2 {
            return None;
        }
        let mut buf1 = [in1, in1];
        let mut buf2 = [in2, in2];
        if crate::expression::functional_equality_level(
            in1,
            in2,
            &mut buf1,
            &mut buf2,
            data.vbank(),
            data.obank(),
        ) != 0
        {
            return None;
        }
        // in1 and in2 must be written to not be equal and pass functional equality test
        let op1 = data.vbank().get(in1).expect("find_substitute: stale in1").get_def().expect(
            "find_substitute: in1 not written (functionalEqualityLevel==0 implies written)",
        );
        let op2 = data.vbank().get(in2).expect("find_substitute: stale in2").get_def().expect(
            "find_substitute: in2 not written (functionalEqualityLevel==0 implies written)",
        );
        let num = data.obank().get(op1).expect("find_substitute: stale op1").num_input();
        for i in 0..num {
            let vn = data
                .obank()
                .get(op1)
                .expect("find_substitute: stale op1")
                .get_in(i)
                .expect("find_substitute: op1 null input");
            if data.vbank().get(vn).expect("find_substitute: stale vn").is_constant() {
                continue;
            }
            if Some(vn) == data.obank().get(op2).expect("find_substitute: stale op2").get_in(i) {
                return data.cse_find_in_block(op1, vn, bb, earliest);
            }
        }
        None
    }
}

impl Rule for RulePushMulti {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RulePushMulti::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_MULTIEQUAL]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        if data.obank().get(op).expect("RulePushMulti: stale op").num_input() != 2 {
            return 0;
        }
        let in1 = data.obank().get(op).expect("RulePushMulti: stale op").get_in(0).expect(
            "RulePushMulti: MULTIEQUAL has no in0",
        );
        let in2 = data.obank().get(op).expect("RulePushMulti: stale op").get_in(1).expect(
            "RulePushMulti: MULTIEQUAL has no in1",
        );
        if !data.vbank().get(in1).expect("RulePushMulti: stale in1").is_written() {
            return 0;
        }
        if !data.vbank().get(in2).expect("RulePushMulti: stale in2").is_written() {
            return 0;
        }
        if data.vbank().get(in1).expect("RulePushMulti: stale in1").is_spacebase() {
            return 0;
        }
        if data.vbank().get(in2).expect("RulePushMulti: stale in2").is_spacebase() {
            return 0;
        }

        let mut buf1 = [in1, in1];
        let mut buf2 = [in2, in2];
        let res = crate::expression::functional_equality_level(
            in1,
            in2,
            &mut buf1,
            &mut buf2,
            data.vbank(),
            data.obank(),
        );
        if res < 0 {
            return 0;
        }
        if res > 1 {
            return 0;
        }
        let op1 = data.vbank().get(in1).expect("RulePushMulti: stale in1").get_def().expect(
            "RulePushMulti: in1 written but no def",
        );
        // SUBPIECE is pulled not pushed
        if data.obank().get(op1).expect("RulePushMulti: stale op1").code() == OpCode::CPUI_SUBPIECE {
            return 0;
        }

        let bl = data
            .obank()
            .get(op)
            .expect("RulePushMulti: stale op")
            .get_parent()
            .expect("RulePushMulti: MULTIEQUAL has no parent");
        let outvn = data
            .obank()
            .get(op)
            .expect("RulePushMulti: stale op")
            .get_out()
            .expect("RulePushMulti: MULTIEQUAL has no output");
        let earliest = data.block_earliest_use(bl, outvn);

        let op1_code = data.obank().get(op1).expect("RulePushMulti: stale op1").code();
        if op1_code == OpCode::CPUI_COPY {
            if res == 0 {
                return 0;
            }
            // (kuna) a global's join of stores kept for its loads stays; see
            // [`crate::p3_dataflow::kuna_pointeestorekeep::keeps_join`].
            if crate::p3_dataflow::kuna_pointeestorekeep::keeps_join(data, op)
                || crate::p3_dataflow::kuna_storecopyeffects::joins_word(data, outvn)
            {
                return 0;
            }
            let substitute = match RulePushMulti::find_substitute(data, buf1[0], buf2[0], bl, earliest)
            {
                None => return 0,
                Some(s) => s,
            };
            // Eliminate this op in favor of the shadowed merge
            let subout = data
                .obank()
                .get(substitute)
                .expect("RulePushMulti: stale substitute")
                .get_out()
                .expect("RulePushMulti: substitute has no output");
            // (kuna) An existing merge gets new readers, and may have been read in part so far.
            data.join_consume(outvn, subout);
            data.total_replace(outvn, subout).expect("RulePushMulti: totalReplace (COPY case)");
            data.op_destroy(op);
            return 1;
        }

        let op2 = data.vbank().get(in2).expect("RulePushMulti: stale in2").get_def().expect(
            "RulePushMulti: in2 written but no def",
        );
        if data.lone_descend(in1) != Some(op) {
            return 0;
        }
        if data.lone_descend(in2) != Some(op) {
            return 0;
        }

        if res == 1 && op1_code == OpCode::CPUI_INT_ADD
            && crate::p6_variables::kuna_framejoin::keeps_offset(data, op1, op2)
        {
            return 0;
        }

        // Move MULTIEQUAL output to op1
        data.op_set_output(op1, outvn).expect("RulePushMulti: opSetOutput");
        // Move the unified op
        data.op_uninsert(op1);
        if res == 1 {
            let slot1 = data.obank().get(op1).expect("RulePushMulti: stale op1").get_slot(buf1[0]);
            let substitute =
                match RulePushMulti::find_substitute(data, buf1[0], buf2[0], bl, earliest) {
                    Some(s) => s,
                    None => {
                        let op_addr =
                            data.obank().get(op).expect("RulePushMulti: stale op").get_addr().clone();
                        let substitute = data.new_op(2, op_addr);
                        set_opcode_typed(data, substitute, OpCode::CPUI_MULTIEQUAL);
                        // Try to preserve the storage location if the input varnodes share it
                        // But don't propagate addrtied varnode (thru MULTIEQUAL)
                        let b1_addr =
                            data.vbank().get(buf1[0]).expect("RulePushMulti: stale buf1").get_addr().clone();
                        let b2_addr =
                            data.vbank().get(buf2[0]).expect("RulePushMulti: stale buf2").get_addr().clone();
                        let b1_size =
                            data.vbank().get(buf1[0]).expect("RulePushMulti: stale buf1").get_size();
                        let b1_addrtied =
                            data.vbank().get(buf1[0]).expect("RulePushMulti: stale buf1").is_addr_tied();
                        if b1_addr == b2_addr && !b1_addrtied {
                            data.new_varnode_out(b1_size, &b1_addr, substitute)
                                .expect("RulePushMulti: newVarnodeOut");
                        } else {
                            data.new_unique_out(b1_size, substitute)
                                .expect("RulePushMulti: newUniqueOut");
                        }
                        data.op_set_input(substitute, buf1[0], 0)
                            .expect("RulePushMulti: substitute in0");
                        data.op_set_input(substitute, buf2[0], 1)
                            .expect("RulePushMulti: substitute in1");
                        data.op_insert_begin(substitute, bl);
                        substitute
                    }
                };
            let subout = data
                .obank()
                .get(substitute)
                .expect("RulePushMulti: stale substitute")
                .get_out()
                .expect("RulePushMulti: substitute has no output");
            data.join_consume(buf1[0], subout);
            data.join_consume(buf2[0], subout);
            data.op_set_input(op1, subout, slot1).expect("RulePushMulti: op1 slot1 input");
            // Complete move of unified op into merge block
            data.op_insert_after(op1, substitute);
        } else {
            // Complete move of unified op into merge block
            data.op_insert_begin(op1, bl);
        }
        // Destroy the MULTIEQUAL
        data.op_destroy(op);
        // Remove the duplicate (in favor of the unified)
        data.op_destroy(op2);
        1
    }
}

// =============================================================================
// RuleNotDistribute (ruleaction.cc:1140-1184)
// =============================================================================

/// Distribute BOOL_NEGATE: `!(V && W) => !V || !W` (C++ `RuleNotDistribute`).
pub struct RuleNotDistribute {
    group: String,
}

impl RuleNotDistribute {
    /// Rule `RuleNotDistribute` (name "notdistribute").
    pub fn new(g: impl Into<String>) -> RuleNotDistribute {
        RuleNotDistribute { group: g.into() }
    }
}

impl Rule for RuleNotDistribute {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleNotDistribute::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_BOOL_NEGATE]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let in0 = data.obank().get(op).expect("RuleNotDistribute: stale op").get_in(0).expect(
            "RuleNotDistribute: NEGATE has no in0",
        );
        let compop = data.vbank().get(in0).expect("RuleNotDistribute: stale in0").get_def();
        let compop = match compop {
            None => return 0,
            Some(c) => c,
        };
        //   default: return 0; }
        let comp_code = data.obank().get(compop).expect("RuleNotDistribute: stale compop").code();
        let opc = match comp_code {
            OpCode::CPUI_BOOL_AND => OpCode::CPUI_BOOL_OR,
            OpCode::CPUI_BOOL_OR => OpCode::CPUI_BOOL_AND,
            _ => return 0,
        };

        let comp_in0 = data
            .obank()
            .get(compop)
            .expect("RuleNotDistribute: stale compop")
            .get_in(0)
            .expect("RuleNotDistribute: compop has no in0");
        let comp_in1 = data
            .obank()
            .get(compop)
            .expect("RuleNotDistribute: stale compop")
            .get_in(1)
            .expect("RuleNotDistribute: compop has no in1");
        let op_addr = data.obank().get(op).expect("RuleNotDistribute: stale op").get_addr().clone();

        let newneg1 = data.new_op(1, op_addr.clone());
        let newout1 = data.new_unique_out(1, newneg1).expect("RuleNotDistribute: newout1");
        set_opcode_typed(data, newneg1, OpCode::CPUI_BOOL_NEGATE);
        data.op_set_input(newneg1, comp_in0, 0).expect("RuleNotDistribute: newneg1 in0");
        data.op_insert_before(newneg1, op);

        let newneg2 = data.new_op(1, op_addr);
        let newout2 = data.new_unique_out(1, newneg2).expect("RuleNotDistribute: newout2");
        set_opcode_typed(data, newneg2, OpCode::CPUI_BOOL_NEGATE);
        data.op_set_input(newneg2, comp_in1, 0).expect("RuleNotDistribute: newneg2 in0");
        data.op_insert_before(newneg2, op);

        set_opcode_typed(data, op, opc);
        data.op_set_input(op, newout1, 0).expect("RuleNotDistribute: op in0");
        data.op_insert_input(op, newout2, 1).expect("RuleNotDistribute: op insert in1");
        1
    }
}

// =============================================================================
// RuleHighOrderAnd (ruleaction.cc:1186-1251)
// =============================================================================

/// Simplify INT_AND applied to aligned INT_ADD:
/// `(V + c) & 0xfff0 => V + (c & 0xfff0)` (C++ `RuleHighOrderAnd`).
pub struct RuleHighOrderAnd {
    group: String,
}

impl RuleHighOrderAnd {
    /// Rule `RuleHighOrderAnd` (name "highorderand").
    pub fn new(g: impl Into<String>) -> RuleHighOrderAnd {
        RuleHighOrderAnd { group: g.into() }
    }
}

impl Rule for RuleHighOrderAnd {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleHighOrderAnd::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_AND]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let cvn1 = data.obank().get(op).expect("RuleHighOrderAnd: stale op").get_in(1).expect(
            "RuleHighOrderAnd: INT_AND has no in1",
        );
        if !data.vbank().get(cvn1).expect("RuleHighOrderAnd: stale cvn1").is_constant() {
            return 0;
        }
        let op_in0 = data.obank().get(op).expect("RuleHighOrderAnd: stale op").get_in(0).expect(
            "RuleHighOrderAnd: INT_AND has no in0",
        );
        if !data.vbank().get(op_in0).expect("RuleHighOrderAnd: stale op_in0").is_written() {
            return 0;
        }
        let addop = data.vbank().get(op_in0).expect("RuleHighOrderAnd: stale op_in0").get_def().expect(
            "RuleHighOrderAnd: written in0 has no def",
        );
        if data.obank().get(addop).expect("RuleHighOrderAnd: stale addop").code()
            != OpCode::CPUI_INT_ADD
        {
            return 0;
        }

        let mut val = data.vbank().get(cvn1).expect("RuleHighOrderAnd: stale cvn1").get_offset();
        let size = data.vbank().get(cvn1).expect("RuleHighOrderAnd: stale cvn1").get_size();
        // Check that cvn1 is of the form    11110000
        if (val.wsub(1) | val) != calc_mask(size) {
            return 0;
        }

        let cvn2 = data.obank().get(addop).expect("RuleHighOrderAnd: stale addop").get_in(1).expect(
            "RuleHighOrderAnd: INT_ADD has no in1",
        );
        if data.vbank().get(cvn2).expect("RuleHighOrderAnd: stale cvn2").is_constant() {
            let xalign = data.obank().get(addop).expect("RuleHighOrderAnd: stale addop").get_in(0).expect(
                "RuleHighOrderAnd: INT_ADD has no in0",
            );
            if data.vbank().get(xalign).expect("RuleHighOrderAnd: stale xalign").is_free() {
                return 0;
            }
            let cvn2_off = data.vbank().get(cvn2).expect("RuleHighOrderAnd: stale cvn2").get_offset();
            // (kuna) A stack address rounds as kuna_framealign reads the frame.
            match kuna_framealign::fold_frame_and(data, xalign, cvn2_off, val, op, false) {
                kuna_framealign::FrameAnd::Fold(c) => val = c,
                kuna_framealign::FrameAnd::Keep => return 0,
                kuna_framealign::FrameAnd::NotFrame => {
                    let mask1 = data.vbank().get(xalign).expect("RuleHighOrderAnd: stale xalign").get_nz_mask();
                    // addop->Input(0) must be unaffected by the AND
                    if (mask1 & val) != mask1 {
                        return 0;
                    }
                    val &= cvn2_off;
                }
            }

            set_opcode_typed(data, op, OpCode::CPUI_INT_ADD);
            data.op_set_input(op, xalign, 0).expect("RuleHighOrderAnd: op_set_input xalign");
            let newc = data.new_constant(size, val);
            data.op_set_input(op, newc, 1).expect("RuleHighOrderAnd: op_set_input newc");
            1
        } else {
            let addop_out = data.obank().get(addop).expect("RuleHighOrderAnd: stale addop").get_out().expect(
                "RuleHighOrderAnd: INT_ADD has no output",
            );
            if data.lone_descend(addop_out) != Some(op) {
                return 0;
            }
            for i in 0..2 {
                let zerovn = data.obank().get(addop).expect("RuleHighOrderAnd: stale addop").get_in(i).expect(
                    "RuleHighOrderAnd: INT_ADD input null",
                );
                // zerovn must be unaffected by the AND operation
                if !kuna_framealign::kept_whole(data, zerovn, val, op) {
                    continue;
                }
                let nonzerovn = data.obank().get(addop).expect("RuleHighOrderAnd: stale addop").get_in(1 - i).expect(
                    "RuleHighOrderAnd: INT_ADD input null",
                );
                if !data.vbank().get(nonzerovn).expect("RuleHighOrderAnd: stale nonzerovn").is_written() {
                    continue;
                }
                let addop2 = data.vbank().get(nonzerovn).expect("RuleHighOrderAnd: stale nonzerovn").get_def()
                    .expect("RuleHighOrderAnd: written nonzerovn has no def");
                if data.obank().get(addop2).expect("RuleHighOrderAnd: stale addop2").code()
                    != OpCode::CPUI_INT_ADD
                {
                    continue;
                }
                if data.lone_descend(nonzerovn) != Some(addop) {
                    continue;
                }
                let cvn2_2 = data.obank().get(addop2).expect("RuleHighOrderAnd: stale addop2").get_in(1).expect(
                    "RuleHighOrderAnd: addop2 has no in1",
                );
                if !data.vbank().get(cvn2_2).expect("RuleHighOrderAnd: stale cvn2_2").is_constant() {
                    continue;
                }
                let xalign = data.obank().get(addop2).expect("RuleHighOrderAnd: stale addop2").get_in(0).expect(
                    "RuleHighOrderAnd: addop2 has no in0",
                );
                let cvn2_2_off = data.vbank().get(cvn2_2).expect("RuleHighOrderAnd: stale cvn2_2").get_offset();
                // (kuna) A stack address rounds as kuna_framealign reads the
                // frame; zerovn, kept whole, is a runtime size.
                match kuna_framealign::fold_frame_and(data, xalign, cvn2_2_off, val, op, true) {
                    kuna_framealign::FrameAnd::Fold(c) => val = c,
                    kuna_framealign::FrameAnd::Keep => continue,
                    kuna_framealign::FrameAnd::NotFrame => {
                        let mask2_x = data.vbank().get(xalign).expect("RuleHighOrderAnd: stale xalign").get_nz_mask();
                        if (mask2_x & val) != mask2_x {
                            continue;
                        }
                        val &= cvn2_2_off;
                    }
                }
                let newc = data.new_constant(size, val);
                data.op_set_input(addop2, newc, 1).expect("RuleHighOrderAnd: op_set_input addop2");
                // Convert the AND to a COPY
                data.op_remove_input(op, 1);
                set_opcode_typed(data, op, OpCode::CPUI_COPY);
                return 1;
            }
            0
        }
    }
}

// =============================================================================
// RuleAndDistribute (ruleaction.cc:1253-1315)
// =============================================================================

/// Distribute INT_AND through INT_OR if result is simpler (C++
/// `RuleAndDistribute`).
pub struct RuleAndDistribute {
    group: String,
}

impl RuleAndDistribute {
    /// Rule `RuleAndDistribute` (name "anddistribute").
    pub fn new(g: impl Into<String>) -> RuleAndDistribute {
        RuleAndDistribute { group: g.into() }
    }
}

impl Rule for RuleAndDistribute {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleAndDistribute::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_AND]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let outvn = data.obank().get(op).expect("RuleAndDistribute: stale op").get_out().expect(
            "RuleAndDistribute: INT_AND has no output",
        );
        let size = data.vbank().get(outvn).expect("RuleAndDistribute: stale outvn").get_size();
        // FIXME: uintb should be arbitrary precision
        if size > SIZEOF_UINTB {
            return 0;
        }
        let fullmask = calc_mask(size);
        let mut i = 0;
        while i < 2 {
            let othervn = data.obank().get(op).expect("RuleAndDistribute: stale op").get_in(1 - i).expect(
                "RuleAndDistribute: INT_AND input null",
            );
            if !data.vbank().get(othervn).expect("RuleAndDistribute: stale othervn").is_heritage_known() {
                i += 1;
                continue;
            }
            let orvn = data.obank().get(op).expect("RuleAndDistribute: stale op").get_in(i).expect(
                "RuleAndDistribute: INT_AND input null",
            );
            let orop = data.vbank().get(orvn).expect("RuleAndDistribute: stale orvn").get_def();
            let orop = match orop {
                None => {
                    i += 1;
                    continue;
                }
                Some(o) => o,
            };
            if data.obank().get(orop).expect("RuleAndDistribute: stale orop").code()
                != OpCode::CPUI_INT_OR
            {
                i += 1;
                continue;
            }
            let orop_in0 = data.obank().get(orop).expect("RuleAndDistribute: stale orop").get_in(0).expect(
                "RuleAndDistribute: INT_OR has no in0",
            );
            if !data.vbank().get(orop_in0).expect("RuleAndDistribute: stale orop_in0").is_heritage_known() {
                i += 1;
                continue;
            }
            let orop_in1 = data.obank().get(orop).expect("RuleAndDistribute: stale orop").get_in(1).expect(
                "RuleAndDistribute: INT_OR has no in1",
            );
            if !data.vbank().get(orop_in1).expect("RuleAndDistribute: stale orop_in1").is_heritage_known() {
                i += 1;
                continue;
            }
            let othermask = data.vbank().get(othervn).expect("RuleAndDistribute: stale othervn").get_nz_mask();
            // This case picked up by andmask
            if othermask == 0 {
                i += 1;
                continue;
            }
            // Nothing useful from distributing
            if othermask == fullmask {
                i += 1;
                continue;
            }
            let ormask1 = data.vbank().get(orop_in0).expect("RuleAndDistribute: stale orop_in0").get_nz_mask();
            // AND would cancel if distributed
            if (ormask1 & othermask) == 0 {
                break;
            }
            let ormask2 = data.vbank().get(orop_in1).expect("RuleAndDistribute: stale orop_in1").get_nz_mask();
            // AND would cancel if distributed
            if (ormask2 & othermask) == 0 {
                break;
            }
            if data.vbank().get(othervn).expect("RuleAndDistribute: stale othervn").is_constant() {
                // AND is trivial if distributed
                if (ormask1 & othermask) == ormask1 {
                    break;
                }
                if (ormask2 & othermask) == ormask2 {
                    break;
                }
            }
            i += 1;
        }
        if i == 2 {
            return 0;
        }
        // `i` selects the input carrying the INT_OR; `1 - i` is the shared AND
        // operand. Rewrite `(a | b) & c` as `(a & c) | (b & c)`: two new AND
        // ops feed the original op, which becomes the OR. The old OR is left in
        // place for any other reader and removed later if it becomes dead.
        let other_slot = 1 - i;
        let (or_vn, other_vn, op_addr) = {
            let opref = data.obank().get(op).expect("RuleAndDistribute: stale op");
            (
                opref.get_in(i).expect("RuleAndDistribute: missing OR input"),
                opref.get_in(other_slot).expect("RuleAndDistribute: missing other input"),
                opref.get_addr().clone(),
            )
        };
        let or_op = data
            .vbank()
            .get(or_vn)
            .expect("RuleAndDistribute: stale orvn")
            .get_def()
            .expect("RuleAndDistribute: orvn has no def");
        let or_in0 = data
            .obank()
            .get(or_op)
            .expect("RuleAndDistribute: stale orop")
            .get_in(0)
            .expect("RuleAndDistribute: orop in0");
        let or_in1 = data
            .obank()
            .get(or_op)
            .expect("RuleAndDistribute: stale orop")
            .get_in(1)
            .expect("RuleAndDistribute: orop in1");

        let andop1 = data.new_op(2, op_addr.clone());
        let out1 = data
            .new_unique_out(size, andop1)
            .expect("RuleAndDistribute: out1");
        set_opcode_typed(data, andop1, OpCode::CPUI_INT_AND);
        data.op_set_input(andop1, or_in0, 0).expect("RuleAndDistribute: andop1 in0");
        data.op_set_input(andop1, other_vn, 1).expect("RuleAndDistribute: andop1 in1");
        data.op_insert_before(andop1, op);

        let andop2 = data.new_op(2, op_addr);
        let out2 = data
            .new_unique_out(size, andop2)
            .expect("RuleAndDistribute: out2");
        set_opcode_typed(data, andop2, OpCode::CPUI_INT_AND);
        data.op_set_input(andop2, or_in1, 0).expect("RuleAndDistribute: andop2 in0");
        data.op_set_input(andop2, other_vn, 1).expect("RuleAndDistribute: andop2 in1");
        data.op_insert_before(andop2, op);

        data.op_set_input(op, out1, 0).expect("RuleAndDistribute: op in0");
        data.op_set_input(op, out2, 1).expect("RuleAndDistribute: op in1");
        set_opcode_typed(data, op, OpCode::CPUI_INT_OR);
        1
    }
}

// =============================================================================
// RuleLessOne (ruleaction.cc:1317-1340)
// =============================================================================

/// Transform INT_LESS of 0 or 1: `V < 1 => V == 0, V <= 0 => V == 0`
/// (C++ `RuleLessOne`).
pub struct RuleLessOne {
    group: String,
}

impl RuleLessOne {
    /// Rule `RuleLessOne` (name "lessone").
    pub fn new(g: impl Into<String>) -> RuleLessOne {
        RuleLessOne { group: g.into() }
    }
}

impl Rule for RuleLessOne {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleLessOne::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_INT_LESS, OpCode::CPUI_INT_LESSEQUAL]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let constvn = data.obank().get(op).expect("RuleLessOne: stale op").get_in(1).expect(
            "RuleLessOne: op has no in1",
        );
        if !data.vbank().get(constvn).expect("RuleLessOne: stale constvn").is_constant() {
            return 0;
        }
        let val = data.vbank().get(constvn).expect("RuleLessOne: stale constvn").get_offset();
        let op_code = data.obank().get(op).expect("RuleLessOne: stale op").code();
        if op_code == OpCode::CPUI_INT_LESS && val != 1 {
            return 0;
        }
        if op_code == OpCode::CPUI_INT_LESSEQUAL && val != 0 {
            return 0;
        }

        set_opcode_typed(data, op, OpCode::CPUI_INT_EQUAL);
        if val != 0 {
            let constvn_size = data.vbank().get(constvn).expect("RuleLessOne: stale constvn").get_size();
            let newc = data.new_constant(constvn_size, 0);
            data.op_set_input(op, newc, 1).expect("RuleLessOne: op_set_input");
        }
        1
    }
}

// =============================================================================
// RuleRangeMeld (ruleaction.cc:1342-1438)
// =============================================================================

/// Merge range conditions of the form `V s< c, c s< V, V == c, V != c` via
/// BOOL_AND / BOOL_OR (C++ `RuleRangeMeld`).
pub struct RuleRangeMeld {
    group: String,
}

impl RuleRangeMeld {
    /// Rule `RuleRangeMeld` (name "rangemeld").
    pub fn new(g: impl Into<String>) -> RuleRangeMeld {
        RuleRangeMeld { group: g.into() }
    }
}

impl Rule for RuleRangeMeld {
    fn clone_rule(&self, grouplist: &ActionGroupList) -> Option<Box<dyn Rule>> {
        if !grouplist.contains(&self.group) {
            return None;
        }
        Some(Box::new(RuleRangeMeld::new(self.group.clone())))
    }

    fn get_op_list(&self) -> Vec<OpCode> {
        vec![OpCode::CPUI_BOOL_OR, OpCode::CPUI_BOOL_AND]
    }

    fn apply_op(&mut self, op: OpId, data: &mut Funcdata) -> int4 {
        let vn1 = data.obank().get(op).expect("RuleRangeMeld: stale op").get_in(0).expect(
            "RuleRangeMeld: op has no in0",
        );
        if !data.vbank().get(vn1).expect("RuleRangeMeld: stale vn1").is_written() {
            return 0;
        }
        let vn2 = data.obank().get(op).expect("RuleRangeMeld: stale op").get_in(1).expect(
            "RuleRangeMeld: op has no in1",
        );
        if !data.vbank().get(vn2).expect("RuleRangeMeld: stale vn2").is_written() {
            return 0;
        }
        let sub1 = data.vbank().get(vn1).expect("RuleRangeMeld: stale vn1").get_def().expect(
            "RuleRangeMeld: written vn1 has no def",
        );
        if !data.obank().get(sub1).expect("RuleRangeMeld: stale sub1").is_bool_output() {
            return 0;
        }
        let sub2 = data.vbank().get(vn2).expect("RuleRangeMeld: stale vn2").get_def().expect(
            "RuleRangeMeld: written vn2 has no def",
        );
        if !data.obank().get(sub2).expect("RuleRangeMeld: stale sub2").is_bool_output() {
            return 0;
        }

        let mut range1 = crate::rangeutil::CircleRange::new_bool(true);
        let mut a1 = match crate::jumptable::circlerange_pull_back(data, &mut range1, sub1, false) {
            Some(v) => v,
            None => return 0,
        };
        let mut range2 = crate::rangeutil::CircleRange::new_bool(true);
        let mut a2 = match crate::jumptable::circlerange_pull_back(data, &mut range2, sub2, false) {
            Some(v) => v,
            None => return 0,
        };
        if data.obank().get(sub1).unwrap().code() == OpCode::CPUI_BOOL_NEGATE {
            if !data.vbank().get(a1).unwrap().is_written() {
                return 0;
            }
            let def = data.vbank().get(a1).unwrap().get_def().unwrap();
            a1 = match crate::jumptable::circlerange_pull_back(data, &mut range1, def, false) {
                Some(v) => v,
                None => return 0,
            };
        }
        if data.obank().get(sub2).unwrap().code() == OpCode::CPUI_BOOL_NEGATE {
            if !data.vbank().get(a2).unwrap().is_written() {
                return 0;
            }
            let def = data.vbank().get(a2).unwrap().get_def().unwrap();
            a2 = match crate::jumptable::circlerange_pull_back(data, &mut range2, def, false) {
                Some(v) => v,
                None => return 0,
            };
        }
        // pull-back on the side with the smaller varnode.
        if !crate::expression::functional_equality(a1, a2, data.vbank(), data.obank()) {
            let sz1 = data.vbank().get(a1).unwrap().get_size();
            let sz2 = data.vbank().get(a2).unwrap().get_size();
            if sz2 == sz1 {
                return 0;
            }
            if sz1 < sz2 && data.vbank().get(a2).unwrap().is_written() {
                let def = data.vbank().get(a2).unwrap().get_def().unwrap();
                a2 = match crate::jumptable::circlerange_pull_back(data, &mut range2, def, false) {
                    Some(v) => v,
                    None => return 0,
                };
            } else if data.vbank().get(a1).unwrap().is_written() {
                let def = data.vbank().get(a1).unwrap().get_def().unwrap();
                a1 = match crate::jumptable::circlerange_pull_back(data, &mut range1, def, false) {
                    Some(v) => v,
                    None => return 0,
                };
            }
            if a1 != a2 {
                return 0;
            }
        }
        if !data.vbank().get(a1).unwrap().is_heritage_known() {
            return 0;
        }

        let opc_in = data.obank().get(op).unwrap().code();
        // restype is reused by translate2Op below (C++ reassigns it in-place).
        let mut restype = if opc_in == OpCode::CPUI_BOOL_AND {
            range1.intersect(&range2)
        } else {
            range1.circle_union(&range2)
        };

        if restype == 0 {
            let mut opc = OpCode::CPUI_COPY;
            let mut resc: uintb = 0;
            let mut resslot: int4 = 0;
            restype = range1.translate2_op(&mut opc, &mut resc, &mut resslot);
            if restype == 0 {
                let a1_size = data.vbank().get(a1).unwrap().get_size();
                let new_const = data.new_constant(a1_size, resc);
                // (markup propagation is a W6 symbol nicety; dropped, matching the
                // jumptable pull-back's recorded markup loss.)
                set_opcode_typed(data, op, opc);
                let _ = data.op_set_input(op, a1, 1 - resslot);
                let _ = data.op_set_input(op, new_const, resslot);
                return 1;
            }
        }

        if restype == 2 {
            return 0; // Cannot represent
        }
        if restype == 1 {
            // Pieces cover everything, condition is always true.
            set_opcode_typed(data, op, OpCode::CPUI_COPY);
            data.op_remove_input(op, 1);
            let one = data.new_constant(1, 1);
            let _ = data.op_set_input(op, one, 0);
        } else if restype == 3 {
            // Nothing left in intersection, condition is always false.
            set_opcode_typed(data, op, OpCode::CPUI_COPY);
            data.op_remove_input(op, 1);
            let zero = data.new_constant(1, 0);
            let _ = data.op_set_input(op, zero, 0);
        }
        1
    }
}

// =============================================================================
// Registration (W8 universalAction assembly reads this)
// =============================================================================

/// The [`RuleSpec`] rows for every rule in this batch, in **C++ definition
/// order** (`RuleEarlyRemoval` .. `RuleRangeMeld`).  The W8 universal-action
/// builder pushes these into the appropriate pools.  Each ctor builds the rule
/// with the `"analysis"` group — the group most of these expression rules belong
/// to in `coreaction.cc`'s `universalAction`; W8 supplies the real group when it
/// assembles the registration, exactly like the worked example in the action.rs
/// module docs (`RuleSpec { group, ctor }`).
pub fn specs() -> Vec<RuleSpec> {
    vec![
        RuleSpec { group: "analysis", ctor: || Box::new(RuleEarlyRemoval::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleCollectTerms::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleSelectCse::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RulePiece2Zext::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RulePiece2Sext::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleBxor2NotEqual::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleOrMask::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleAndMask::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleOrConsume::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleOrCollapse::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleAndOrLump::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleNegateIdentity::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleShiftBitops::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleRightShiftAnd::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleIntLessEqual::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleEquality::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleTermOrder::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RulePullsubMulti::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RulePullsubIndirect::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RulePushMulti::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleNotDistribute::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleHighOrderAnd::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleAndDistribute::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleLessOne::new("analysis")) },
        RuleSpec { group: "analysis", ctor: || Box::new(RuleRangeMeld::new("analysis")) },
    ]
}

#[cfg(test)]
mod tests;
