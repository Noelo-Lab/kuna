//! `ActionStackPtrFlow` — stack-pointer flow analysis (C++ `coreaction.cc:40-512`).
//!
//! This is the realized body of [`ActionStackPtrFlow`](crate::coreaction_render)
//! (its `apply` previously a `// STUB(W8-funcdata)` stub).  It is the third link
//! of the stack-variable promotion chain: after `Funcdata::spacebase` marks the
//! stack-pointer Varnodes (link 1) and `RuleLoad/StoreVarnode` rewrites
//! stack-relative LOAD/STORE into spacebase accesses (link 2), this pass repairs
//! the two remaining stack-pointer flow anomalies the spacebase fold can leave:
//!
//!   * **clogs** (`checkClog`/`repair`/`adjustLoad`/`isStackRelative`,
//!     `coreaction.cc:303-495`) — an `INT_ADD` of a value that was itself
//!     `LOAD`ed from a stack-relative pointer (`RSP = RSP + *(RSP+k)`).  When the
//!     matching `STORE` of a constant is found, the `LOAD` is turned into a
//!     `COPY` so the stack pointer stays a tractable affine expression.
//!   * **extra-pop** (`StackSolver` + `analyzeExtraPop`, `coreaction.cc:40-340`)
//!     — a full linear solve over every stack-pointer reference to recover the
//!     net stack adjustment across sub-function calls, then rewrite the
//!     unresolved `INDIRECT` (and spurious `INT_ADD`) producers to the solved
//!     `INT_ADD` constant.
//!
//! Faithfulness: every numeric is `u64`/`int4` per the C++ widths, wrapping ops
//! match the unsigned C++ arithmetic, and the magic constants (the `4` extra-pop
//! guess, the `-1` multiply test) are the verbatim C++ literals.  One deliberate
//! departure: the C++ marks an unsolved variable with the value `65535`, which a
//! 16-bit stack pointer reaches (`DEC SP` adds `0xffff`); a variable solved to it
//! read back as unsolved and was re-pushed without end.  `soln` is an `Option`.
//! The two surfaces the merged tree does not yet build — the per-call `FuncCallSpecs` (`getCallSpecs`/`setEffectiveExtraPop`, a W6/W7 boundary,
//! `numCalls()==0` here) and the IOP-space `getOpFromConst` decode (W3-varnode
//! boundary) — are reached exactly where the C++ reaches them: with no call specs
//! the INDIRECT companion takes the C++ `fc==0` *guess* branch (`rhs=4`), and the
//! `setEffectiveExtraPop` write lands on an absent call spec (a no-op).  The
//! solver's INT_ADD rewrite of the solution runs regardless, so the in-scope
//! repair is real; only the cross-call extra-pop *propagation into call specs*
//! is gated behind the proto-recovery boundary (tracked as a loss).
//!
//! The `lower_bound(vnlist, othervn, comparePointers)` index search is replaced
//! by a linear `position()` over the loc-ordered `vnlist`: in the C++ it is a
//! binary search used only to find the index of a member Varnode (every
//! `othervn` here is guaranteed to be in `vnlist` — it carries the spacebase
//! address), so the index recovered is identical regardless of the ordering key.

use std::rc::Rc;

use kuna_base::address::{calc_mask, Address};
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, uintb};

use kuna_num::opcodes::OpCode;

use crate::funcdata::Funcdata;
use crate::context::{OpId, VarnodeId};

#[cfg(test)]
mod tests;

/// One equation `var1 - var2 = rhs` (C++ `struct StackEqn`, `coreaction.cc:40`).
#[derive(Clone, Copy)]
struct StackEqn {
    /// Variable with `+1` coefficient.
    var1: int4,
    /// Variable with `-1` coefficient.
    var2: int4,
    /// Right-hand side.
    rhs: int4,
}

/// Solve for stack-pointer changes across unknown sub-functions (C++
/// `class StackSolver`, `coreaction.cc:48`).
struct StackSolver {
    /// Known equations (C++ `vector<StackEqn> eqs`).
    eqs: Vec<StackEqn>,
    /// Guessed equations for underdetermined systems (C++ `guess`).
    guess: Vec<StackEqn>,
    /// (kuna) The pops a host front-end stated and no callee code confirmed,
    /// tried before every other guess ([`crate::p4_calls::kuna_hostpop`]).
    host_guess: Vec<StackEqn>,
    /// The indexed set of variables — one per spacebase reference (C++ `vnlist`).
    vnlist: Vec<VarnodeId>,
    /// Index of the companion input for an INDIRECT-produced variable (C++
    /// `companion`), and (kuna) how far the input is from it.
    companion: Vec<(int4, int4)>,
    /// Collected solutions, parallel to `vnlist` (C++ `soln`, whose `65535`
    /// "unsolved" sentinel is a reachable 16-bit stack offset; `None` is not).
    soln: Vec<Option<int4>>,
    /// Number of variables missing an equation (C++ `missedvariables`).
    missedvariables: int4,
    /// (kuna) The pops settled so far, by INDIRECT output.
    settled: crate::kuna_calleepopslot::SettledPops,
    /// (kuna) Variables whose value depends on a runtime amount: the stack
    /// pointer moved by a non-constant (`sub sp,ax`), and every merge such a
    /// value reaches. They have no constant solution, so no equation may
    /// assign one through a merge, and they are never rewritten.
    dynamic: Vec<bool>,
}

impl StackSolver {
    fn new() -> StackSolver {
        StackSolver {
            eqs: Vec::new(),
            guess: Vec::new(),
            host_guess: Vec::new(),
            vnlist: Vec::new(),
            companion: Vec::new(),
            soln: Vec::new(),
            missedvariables: 0,
            settled: crate::kuna_calleepopslot::SettledPops::new(),
            dynamic: Vec::new(),
        }
    }

    /// C++ `StackEqn::compare`: order by `var1` (used as the `lower_bound` key).
    fn compare(a: &StackEqn, b: &StackEqn) -> std::cmp::Ordering {
        a.var1.cmp(&b.var1)
    }

    /// C++ `StackSolver::propagate` (`coreaction.cc:82`): given a solution for
    /// one variable, walk the (sorted) equations propagating new solutions.
    /// Each variable is solved, and so pushed, at most once.
    fn propagate(&mut self, varnum: int4, val: int4) {
        if self.soln[varnum as usize].is_some() {
            return;
        }
        self.soln[varnum as usize] = Some(val);

        let mut workstack: Vec<int4> = Vec::with_capacity(self.soln.len());
        workstack.push(varnum);

        while let Some(cur) = workstack.pop() {
            // lower_bound(eqs, {var1=cur}, compare) — first eqn with var1>=cur.
            let mut top = self
                .eqs
                .partition_point(|e| e.var1 < cur);
            while top < self.eqs.len() && self.eqs[top].var1 == cur {
                let var2 = self.eqs[top].var2;
                let rhs = self.eqs[top].rhs;
                if self.soln[var2 as usize].is_none() {
                    self.soln[var2 as usize] = self.soln[cur as usize].map(|s| s.wrapping_sub(rhs));
                    workstack.push(var2);
                }
                top += 1;
            }
        }
    }

    /// C++ `StackSolver::duplicate` (`coreaction.cc:111`): mirror every equation
    /// (swap vars, negate rhs) and stable-sort by `var1`.
    fn duplicate(&mut self) {
        let size = self.eqs.len();
        for i in 0..size {
            let e = self.eqs[i];
            self.eqs.push(StackEqn { var1: e.var2, var2: e.var1, rhs: e.rhs.wrapping_neg() });
        }
        self.eqs.sort_by(Self::compare); // stable_sort
    }

    /// C++ `StackSolver::solve` (`coreaction.cc:127`).
    fn solve(&mut self) {
        self.soln.clear();
        self.soln.resize(self.vnlist.len(), None);
        self.duplicate();

        self.propagate(0, 0); // We know one variable (the input)
        if !self.host_guess.is_empty() {
            self.solve_host_first();
            return;
        }
        let size = self.guess.len();
        let mut lastcount = size as int4 + 2;
        loop {
            let mut count: int4 = 0;
            for i in 0..size {
                let var1 = self.guess[i].var1;
                let var2 = self.guess[i].var2;
                let rhs = self.guess[i].rhs;
                match (self.soln[var1 as usize], self.soln[var2 as usize]) {
                    (Some(s1), None) => self.propagate(var2, s1.wrapping_sub(rhs)),
                    (None, Some(s2)) => self.propagate(var1, s2.wrapping_add(rhs)),
                    (None, None) => count += 1,
                    (Some(_), Some(_)) => {}
                }
            }
            if count == lastcount {
                break;
            }
            lastcount = count;
            if count <= 0 {
                break;
            }
        }
    }

    /// (kuna) Apply a guess whose one side is solved; whether it was.
    fn apply_guess(&mut self, e: StackEqn) -> bool {
        match (self.soln[e.var1 as usize], self.soln[e.var2 as usize]) {
            (Some(s1), None) => self.propagate(e.var2, s1.wrapping_sub(e.rhs)),
            (None, Some(s2)) => self.propagate(e.var1, s2.wrapping_add(e.rhs)),
            _ => return false,
        }
        true
    }

    /// (kuna) The guessing half of [`Self::solve`] when a host front-end
    /// stated pops: those go first, and again after each other guess, so a
    /// guess read off the caller's pushes never decides a call the host
    /// answered for. An exact equation still overrules either.
    fn solve_host_first(&mut self) {
        loop {
            while (0..self.host_guess.len()).fold(false, |any, i| self.apply_guess(self.host_guess[i]) || any) {}
            if !(0..self.guess.len()).any(|i| self.apply_guess(self.guess[i])) {
                break;
            }
        }
    }

    /// Find the index of `othervn` within `vnlist` (C++
    /// `lower_bound(vnlist,othervn,comparePointers)`).  Linear member search —
    /// see the module note.
    fn index_of(&self, othervn: VarnodeId) -> Option<int4> {
        self.vnlist.iter().position(|&v| v == othervn).map(|i| i as int4)
    }

    /// The variable `vn` is, or (kuna) the one it is a constant above. Term
    /// collection computes `sp + c` in a temporary while a later amount is still a
    /// load, and once that amount is 0 the temporary is the stack pointer: a frame of
    /// no locals set up by `_EH_prolog3`.
    fn variable(&self, data: &Funcdata, vn: Option<VarnodeId>, spacebase: &Address) -> Option<(int4, int4)> {
        if Self::addr_is(data, vn, spacebase) {
            return Some((self.index_of(vn?)?, 0));
        }
        let add = data.obank().get(data.vbank().get(vn?)?.get_def()?)?;
        let (base, offset) = (add.get_in(0), add.get_in(1));
        let moved = add.code() == OpCode::CPUI_INT_ADD && Self::addr_is(data, base, spacebase) && Self::is_const(data, offset);
        moved.then(|| Some((self.index_of(base?)?, Self::const_off(data, offset) as int4)))?
    }

    /// C++ `StackSolver::build` (`coreaction.cc:162`): collect spacebase
    /// references as variables and derive the equations from their defs.
    fn build(&mut self, data: &Funcdata, id: &Rc<AddrSpace>, spcbase: int4) -> Result<(), ()> {
        let point = id.get_spacebase(spcbase).map_err(|_| ())?;
        let point_space = point.space.clone().ok_or(())?;
        let spacebase = Address::new(point_space, point.offset);
        let point_size = point.size as int4;

        let refs: Vec<VarnodeId> =
            data.vbank().iter_loc_size_addr(point_size, &spacebase).collect();
        for vn in refs {
            // C++ breaks at the first free spacebase reference.
            if data.vbank().get(vn).map(|v| v.is_free()).unwrap_or(true) {
                break;
            }
            self.vnlist.push(vn);
            self.companion.push((-1, 0));
        }
        self.missedvariables = 0;
        self.dynamic = vec![false; self.vnlist.len()];
        if self.vnlist.is_empty() {
            return Ok(());
        }
        if !data.vbank().get(self.vnlist[0]).map(|v| v.is_input()).unwrap_or(false) {
            // C++ throw LowlevelError("Input value of stackpointer is not used")
            return Err(());
        }

        let mut seeds: Vec<(usize, Option<int4>)> = Vec::new();
        for i in 1..self.vnlist.len() {
            let vn = self.vnlist[i];
            let op = match data.vbank().get(vn).and_then(|v| v.get_def()) {
                Some(o) => o,
                None => {
                    self.missedvariables += 1;
                    continue;
                }
            };
            let opc = match data.obank().get(op) {
                Some(o) => o.code(),
                None => {
                    self.missedvariables += 1;
                    continue;
                }
            };
            // (kuna) Arithmetic moving the stack pointer by a non-constant
            // amount: a runtime reservation.
            if matches!(opc, OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_AND
                | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB)
                && data.obank().get(op).is_some_and(|o| {
                    // PTRADD's third input is its element size, not an amount.
                    let amounts = if opc == OpCode::CPUI_PTRADD { 2 } else { o.num_input() };
                    (0..o.num_input()).any(|j| Self::addr_is(data, o.get_in(j), &spacebase))
                        && (0..amounts).any(|j| !Self::addr_is(data, o.get_in(j), &spacebase) && !Self::is_const(data, o.get_in(j)))
                })
            {
                self.dynamic[i] = true;
                seeds.push((i, data.obank().get(op).and_then(|o| (0..o.num_input())
                    .find_map(|j| o.get_in(j).filter(|&v| Self::addr_is(data, Some(v), &spacebase)))
                    .and_then(|v| self.index_of(v)))));
            }
            match opc {
                OpCode::CPUI_INT_ADD => {
                    let mut othervn = data.obank().get(op).and_then(|o| o.get_in(0));
                    let mut constvn = data.obank().get(op).and_then(|o| o.get_in(1));
                    if Self::is_const(data, othervn) {
                        constvn = othervn;
                        othervn = data.obank().get(op).and_then(|o| o.get_in(1));
                    }
                    if !Self::is_const(data, constvn) {
                        self.missedvariables += 1;
                        continue;
                    }
                    if !Self::addr_is(data, othervn, &spacebase) {
                        self.missedvariables += 1;
                        continue;
                    }
                    let idx = match othervn.and_then(|o| self.index_of(o)) {
                        Some(x) => x,
                        None => {
                            self.missedvariables += 1;
                            continue;
                        }
                    };
                    let rhs = Self::const_off(data, constvn) as int4;
                    self.eqs.push(StackEqn { var1: i as int4, var2: idx, rhs });
                }
                // (kuna) `sub sp,c` is `add sp,-c`: give it its equation, so a
                // constant reservation on one path of a merge is solved, not
                // equated with the other path.
                OpCode::CPUI_INT_SUB
                    if Self::is_const(data, data.obank().get(op).and_then(|o| o.get_in(1)))
                        && Self::addr_is(data, data.obank().get(op).and_then(|o| o.get_in(0)), &spacebase) =>
                {
                    let othervn = data.obank().get(op).and_then(|o| o.get_in(0));
                    let Some(idx) = othervn.and_then(|o| self.index_of(o)) else {
                        self.missedvariables += 1;
                        continue;
                    };
                    let rhs = (Self::const_off(data, data.obank().get(op).and_then(|o| o.get_in(1))) as int4).wrapping_neg();
                    self.eqs.push(StackEqn { var1: i as int4, var2: idx, rhs });
                }
                OpCode::CPUI_COPY => {
                    let othervn = data.obank().get(op).and_then(|o| o.get_in(0));
                    let Some((idx, rhs)) = self.variable(data, othervn, &spacebase) else {
                        self.missedvariables += 1;
                        continue;
                    };
                    self.eqs.push(StackEqn { var1: i as int4, var2: idx, rhs });
                }
                OpCode::CPUI_INDIRECT => {
                    let othervn = data.obank().get(op).and_then(|o| o.get_in(0));
                    let Some((idx, below)) = self.variable(data, othervn, &spacebase) else {
                        self.missedvariables += 1;
                        continue;
                    };
                    self.companion[i] = (idx, below);
                    // C++ coreaction.cc:221-235 — if the INDIRECT is due to a call
                    // (its in[1] is an IOP-space annotation) AND the call spec has a
                    // KNOWN extrapop (set by L0/L1's setEffectiveExtraPop in the
                    // de-indirect process), push the EXACT equation (rhs = extrapop)
                    // instead of the rhs=4 guess.  In the merged tree numCalls()==0
                    // so this falls through to the guess; in the `jumptable` clone
                    // the call specs ARE present, so this builds the exact INDIRECT
                    // equation for the switch index (the L1 net-safety coupling).
                    use crate::fspec::EXTRAPOP_UNKNOWN;
                    let iopvn = data.obank().get(op).and_then(|o| o.get_in(1));
                    let is_iop = iopvn
                        .and_then(|v| data.vbank().get(v))
                        .and_then(|v| v.get_addr().get_space())
                        .map(|s| s.get_type() == kuna_base::space::spacetype::IPTR_IOP)
                        .unwrap_or(false);
                    let mut callee: Option<int4> = None;
                    if is_iop {
                        let off = iopvn
                            .and_then(|v| data.vbank().get(v))
                            .map(|v| v.get_addr().get_offset());
                        if let Some(off) = off {
                            let iop = crate::funcdata_varnode::op_iop_decode(off);
                            if let Some(fc_idx) = data.get_call_specs_index(iop) {
                                callee = Some(fc_idx);
                                // (kuna) See `kuna_hostpop`: a caller that re-reserves
                                // the bytes the callee popped states the pop itself.
                                if let Some(host) = crate::p4_calls::kuna_hostpop::guess(data.get_call_specs(fc_idx)) {
                                    let call = data.get_call_specs(fc_idx).get_op();
                                    let out = data.obank().get(op).and_then(|o| o.get_out());
                                    let pop = othervn
                                        .zip(out)
                                        .and_then(|(sp, out)| {
                                            crate::kuna_calleepopframe::guess_extra_pop(data, &spacebase, call, sp, out)
                                        })
                                        .unwrap_or(host);
                                    self.settled.insert(vn, pop);
                                    self.host_guess.push(StackEqn { var1: i as int4, var2: idx, rhs: pop + below });
                                    continue;
                                }
                                let extrapop = data.get_call_specs(fc_idx).get_extra_pop();
                                if extrapop != EXTRAPOP_UNKNOWN {
                                    self.settled.insert(vn, extrapop);
                                    self.eqs.push(StackEqn {
                                        var1: i as int4,
                                        var2: idx,
                                        rhs: extrapop + below,
                                    });
                                    continue;
                                }
                            }
                        }
                    }
                    // Otherwise make a guess.  (kuna) upstream's constant 4
                    // assumes the callee pops nothing, which is wrong for the
                    // majority of calls under a spec whose default model is
                    // `__stdcall extrapop="unknown"`, and is the x86-32
                    // return-address size: the call's own pushes are the measure.
                    use crate::kuna_calleepop::RETURN_ADDRESS_ONLY;
                    let ret_bytes = callee
                        .and_then(|fc_idx| {
                            let call = data.get_call_specs(fc_idx).get_op();
                            data.obank().get(call).map(|c| c.get_addr().clone()).and_then(|at| {
                                crate::kuna_calleepop::return_address_bytes(data, id, &at)
                            })
                        })
                        .unwrap_or(RETURN_ADDRESS_ONLY);
                    let mut rhs = RETURN_ADDRESS_ONLY;
                    let out = data.obank().get(op).and_then(|o| o.get_out());
                    if let (Some(sp), Some(out), Some(fc_idx)) = (othervn, out, callee) {
                        let entry = data.get_call_specs(fc_idx).get_entry_address().clone();
                        let call = data.get_call_specs(fc_idx).get_op();
                        if let Some(guess) =
                            crate::kuna_calleepopframe::guess_extra_pop(data, &spacebase, call, sp, out)
                        {
                            rhs = guess;
                        } else {
                            let (guess, settles) = crate::kuna_calleepopslot::guess_extra_pop(
                                data, &spacebase, &entry, sp, out, &self.settled,
                            );
                            rhs = guess;
                            if settles {
                                self.settled.insert(out, guess);
                            }
                        }
                    }
                    rhs += ret_bytes - RETURN_ADDRESS_ONLY + below;
                    self.guess.push(StackEqn { var1: i as int4, var2: idx, rhs });
                }
                OpCode::CPUI_MULTIEQUAL => {
                    let n = data.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
                    // (kuna) The merge at the head of a loop of pushes has the last round's value.
                    let round = crate::p4_calls::kuna_delphiregister::last_push_round(data, op);
                    for j in 0..n {
                        if round.is_some_and(|(before, _)| j != before) {
                            continue;
                        }
                        let othervn = data.obank().get(op).and_then(|o| o.get_in(j));
                        let Some((idx, rhs)) = self.variable(data, othervn, &spacebase) else {
                            self.missedvariables += 1;
                            continue;
                        };
                        let rhs = rhs + round.map_or(0, |(_, pushed)| pushed);
                        self.eqs.push(StackEqn { var1: i as int4, var2: idx, rhs });
                    }
                }
                OpCode::CPUI_INT_AND => {
                    // Stack-pointer alignment — treat as a copy.
                    let mut othervn = data.obank().get(op).and_then(|o| o.get_in(0));
                    let mut constvn = data.obank().get(op).and_then(|o| o.get_in(1));
                    if Self::is_const(data, othervn) {
                        constvn = othervn;
                        othervn = data.obank().get(op).and_then(|o| o.get_in(1));
                    }
                    if !Self::is_const(data, constvn) {
                        self.missedvariables += 1;
                        continue;
                    }
                    if !Self::addr_is(data, othervn, &spacebase) {
                        self.missedvariables += 1;
                        continue;
                    }
                    let idx = match othervn.and_then(|o| self.index_of(o)) {
                        Some(x) => x,
                        None => {
                            self.missedvariables += 1;
                            continue;
                        }
                    };
                    self.eqs.push(StackEqn { var1: i as int4, var2: idx, rhs: 0 });
                }
                _ => {
                    self.missedvariables += 1;
                }
            }
        }
        self.confirm_dynamic(&seeds);
        self.spread_dynamic(data);
        Ok(())
    }

    /// (kuna) A non-constant SP adjustment is often a constant the solver has
    /// not yet seen (`add sp,si` with `si == 2` on that path, popping a pushed
    /// argument): there the upstream solve implies a nonzero move, a real
    /// adjustment. Only an adjustment whose solved move is zero, i.e. one the
    /// merge equation erased, or that stays unsolved, is runtime-sized. This is
    /// evidence, not proof: a runtime amount the merge equates with another
    /// path's nonzero constant (`alloca(c ? n : 8)`) keeps upstream's answer,
    /// as before this change.
    fn confirm_dynamic(&mut self, seeds: &[(usize, Option<int4>)]) {
        if seeds.is_empty() {
            return;
        }
        let (eqs, guess, host_guess) = (self.eqs.clone(), self.guess.clone(), self.host_guess.clone());
        self.solve();
        let soln = std::mem::take(&mut self.soln);
        (self.eqs, self.guess, self.host_guess) = (eqs, guess, host_guess);
        for &(i, input) in seeds {
            let moved = input.and_then(|j| soln[j as usize]).zip(soln[i]).is_some_and(|(before, after)| before != after);
            if moved {
                self.dynamic[i] = false;
            }
        }
    }

    /// (kuna) A value computed from a dynamic one is dynamic, transitively;
    /// then drop every equation equating a dynamic variable with a fixed one. Upstream's merge equation
    /// would otherwise equate `sp - n` on one path with the constant frame of
    /// another and rewrite the runtime reservation away.
    fn spread_dynamic(&mut self, data: &Funcdata) {
        if !self.dynamic.iter().any(|&d| d) {
            return;
        }
        loop {
            let mut changed = false;
            for i in 1..self.vnlist.len() {
                if self.dynamic[i] {
                    continue;
                }
                let Some(op) = data.vbank().get(self.vnlist[i]).and_then(|v| v.get_def()).and_then(|o| data.obank().get(o)) else { continue };
                // The value follows its input forward: merges, copies,
                // constant adjustments and call effects all carry the amount.
                let forwarded = match op.code() {
                    OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_AND
                        | OpCode::CPUI_PTRSUB => op.num_input(),
                    OpCode::CPUI_PTRADD => 2,
                    OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => 1,
                    _ => continue,
                };
                if (0..forwarded).any(|j| op.get_in(j).and_then(|v| self.index_of(v)).is_some_and(|x| self.dynamic[x as usize])) {
                    self.dynamic[i] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Only an equation joining a dynamic value to a fixed one is false;
        // relations among dynamic values stay, unanchored to entry SP.
        let dynamic = &self.dynamic;
        self.eqs.retain(|e| dynamic[e.var1 as usize] == dynamic[e.var2 as usize]);
        self.guess.retain(|e| dynamic[e.var1 as usize] == dynamic[e.var2 as usize]);
        self.host_guess.retain(|e| dynamic[e.var1 as usize] == dynamic[e.var2 as usize]);
    }

    /// (kuna) A literal, or a value that evaluates to one (`mov ax,8;
    /// sub sp,ax`): the adjustment then has its exact equation.
    fn is_const(data: &Funcdata, vn: Option<VarnodeId>) -> bool {
        vn.and_then(|v| crate::kuna_bejoin::literal_value(data, v, 8)).is_some()
    }

    fn const_off(data: &Funcdata, vn: Option<VarnodeId>) -> uintb {
        vn.and_then(|v| crate::kuna_bejoin::literal_value(data, v, 8)).unwrap_or(0) as uintb
    }

    fn addr_is(data: &Funcdata, vn: Option<VarnodeId>, addr: &Address) -> bool {
        vn.and_then(|v| data.vbank().get(v).map(|x| addr_eq(x.get_addr(), addr)))
            .unwrap_or(false)
    }
}

/// Order-by-value address comparison (C++ `getAddr() != spacebase`).
pub(crate) fn addr_eq(a: &Address, b: &Address) -> bool {
    let sa = a.get_space().map(|s| s.get_index());
    let sb = b.get_space().map(|s| s.get_index());
    sa == sb && a.get_offset() == b.get_offset()
}

/// C++ `ActionStackPtrFlow::isStackRelative` (`coreaction.cc:344`): is `vn`
/// defined as `spcbasein + const` (or `== spcbasein`)?  Returns the constant.
fn is_stack_relative(
    data: &Funcdata,
    spcbasein: VarnodeId,
    vn: VarnodeId,
) -> Option<uintb> {
    if spcbasein == vn {
        return Some(0);
    }
    let v = data.vbank().get(vn)?;
    if !v.is_written() {
        return None;
    }
    let addop = v.get_def()?;
    let o = data.obank().get(addop)?;
    if o.code() != OpCode::CPUI_INT_ADD {
        return None;
    }
    if o.get_in(0) != Some(spcbasein) {
        return None;
    }
    let constvn = o.get_in(1)?;
    let cv = data.vbank().get(constvn)?;
    if !cv.is_constant() {
        return None;
    }
    Some(cv.get_offset())
}

/// C++ `ActionStackPtrFlow::adjustLoad` (`coreaction.cc:368`): convert the
/// matched `LOAD` into a `COPY` of the `STORE`d value.
fn adjust_load(data: &mut Funcdata, loadop: OpId, storeop: OpId) -> bool {
    let storedvn = match data.obank().get(storeop).and_then(|o| o.get_in(2)) {
        Some(v) => v,
        None => return false,
    };
    // The stored value: a constant makes a fresh const; a free varnode bails.
    let vn = {
        let sv = match data.vbank().get(storedvn) {
            Some(v) => v,
            None => return false,
        };
        if sv.is_constant() {
            let sz = sv.get_size();
            let off = sv.get_offset();
            data.new_constant(sz, off)
        } else if sv.is_free() {
            return false;
        } else {
            storedvn
        }
    };
    data.op_remove_input(loadop, 1);
    data.op_set_opcode_code(loadop, OpCode::CPUI_COPY);
    if data.op_set_input(loadop, vn, 0).is_err() {
        return false;
    }
    true
}

/// C++ `ActionStackPtrFlow::repair` (`coreaction.cc:393`): trace back from a
/// stack-relative `LOAD` to a matching constant `STORE`; on a match convert the
/// `LOAD` to a `COPY`.  Returns 1 on a successful repair, else 0.
fn repair(
    data: &mut Funcdata,
    id: &Rc<AddrSpace>,
    spcbasein: VarnodeId,
    loadop: OpId,
    constz: uintb,
) -> int4 {
    let loadsize = match data.obank().get(loadop).and_then(|o| o.get_out()) {
        Some(ov) => data.vbank().get(ov).map(|v| v.get_size()).unwrap_or(0),
        None => return 0,
    };
    let mut curblock = match data.obank().get(loadop).and_then(|o| o.get_parent()) {
        Some(b) => b,
        None => return 0,
    };
    // Walk the basic-block op list backwards starting from loadop.
    let mut iter = loadop;
    loop {
        // C++: if (iter == begiter) { cross single-pred edge or stop }
        let begiter = data.bb_op_head(curblock);
        let at_begin = begiter == Some(iter);
        if at_begin {
            if data.bblocks_ref().block(curblock).size_in() != 1 {
                return 0; // can only trace back through a unique predecessor
            }
            curblock = data.bblocks_ref().block(curblock).get_in(0);
            iter = match data.bb_op_tail(curblock) {
                Some(t) => t,
                None => {
                    // Empty predecessor — its head==None; C++ would set iter to
                    // endOp() and immediately --, but with no ops we cannot
                    // proceed; treat as unsolvable.
                    return 0;
                }
            };
            // After crossing, `iter` points at the predecessor's LAST op; the
            // C++ sets begiter=beginOp() and iter=endOp() then loops to --iter.
            // We are already at the last op, so fall through to inspect it.
        } else {
            // --iter (previous op in the same block)
            iter = match data.obank().get(iter).and_then(|o| o.basic_neighbours().0) {
                Some(p) => p,
                None => return 0,
            };
        }
        let curop = iter;
        let (is_call, code) = match data.obank().get(curop) {
            Some(o) => (o.is_call(), o.code()),
            None => return 0,
        };
        if is_call {
            return 0; // don't trace aliasing through a call
        }
        if code == OpCode::CPUI_STORE {
            let ptrvn = match data.obank().get(curop).and_then(|o| o.get_in(1)) {
                Some(v) => v,
                None => return 0,
            };
            let datavn = match data.obank().get(curop).and_then(|o| o.get_in(2)) {
                Some(v) => v,
                None => return 0,
            };
            match is_stack_relative(data, spcbasein, ptrvn) {
                Some(constnew) => {
                    let datasize =
                        data.vbank().get(datavn).map(|v| v.get_size()).unwrap_or(0);
                    if constnew == constz && loadsize == datasize {
                        // matching store
                        if adjust_load(data, loadop, curop) {
                            return 1;
                        }
                        return 0;
                    } else if constnew <= constz.wrapping_add((loadsize - 1) as uintb)
                        && constnew.wrapping_add((datasize - 1) as uintb) >= constz
                    {
                        return 0; // overlapping store, can't resolve aliasing
                    }
                    // else: disjoint stack store — keep tracing.
                }
                None => return 0, // any other STORE: can't solve aliasing
            }
        } else {
            // If some op writes into the stack space, the stack is already
            // traced past here — too late.
            if let Some(outvn) = data.obank().get(curop).and_then(|o| o.get_out()) {
                let in_stack = data
                    .vbank()
                    .get(outvn)
                    .and_then(|v| v.get_addr().get_space().map(|s| s.get_index()))
                    == Some(id.get_index());
                if in_stack {
                    return 0;
                }
            }
        }
    }
}

/// C++ `ActionStackPtrFlow::checkClog` (`coreaction.cc:447`): find stack-pointer
/// clogs (an `INT_ADD` whose addend was `LOAD`ed off the stack) and repair them.
/// Returns the number of clogs repaired.
pub(crate) fn check_clog(data: &mut Funcdata, id: &Rc<AddrSpace>, spcbase: int4) -> int4 {
    let point = match id.get_spacebase(spcbase) {
        Ok(p) => p,
        Err(_) => return 0,
    };
    let point_space = match point.space.clone() {
        Some(s) => s,
        None => return 0,
    };
    let spacebase = Address::new(point_space, point.offset);
    let point_size = point.size as int4;
    let mut clogcount: int4 = 0;

    let refs: Vec<VarnodeId> =
        data.vbank().iter_loc_size_addr(point_size, &spacebase).collect();
    if refs.is_empty() {
        return 0;
    }
    let spcbasein = refs[0];
    if !data.vbank().get(spcbasein).map(|v| v.is_input()).unwrap_or(false) {
        return 0;
    }
    for &outvn in &refs[1..] {
        let addop = match data.vbank().get(outvn) {
            Some(v) if v.is_written() => match v.get_def() {
                Some(o) => o,
                None => continue,
            },
            _ => continue,
        };
        if data.obank().get(addop).map(|o| o.code()) != Some(OpCode::CPUI_INT_ADD) {
            continue;
        }
        let mut y = match data.obank().get(addop).and_then(|o| o.get_in(1)) {
            Some(v) => v,
            None => continue,
        };
        // y must be written (C++ `if (!y->isWritten()) continue;` — a constant
        // is not written; so is an input, and the C++ skips both here).
        if !data.vbank().get(y).map(|v| v.is_written()).unwrap_or(false) {
            continue;
        }
        let mut x = match data.obank().get(addop).and_then(|o| o.get_in(0)) {
            Some(v) => v,
            None => continue,
        };
        // If x is not stack relative, swap x and y and retry.
        if is_stack_relative(data, spcbasein, x).is_none() {
            x = y;
            y = match data.obank().get(addop).and_then(|o| o.get_in(0)) {
                Some(v) => v,
                None => continue,
            };
            if is_stack_relative(data, spcbasein, x).is_none() {
                continue;
            }
        }
        let mut loadop = match data.vbank().get(y).and_then(|v| v.get_def()) {
            Some(o) => o,
            None => continue,
        };
        if data.obank().get(loadop).map(|o| o.code()) == Some(OpCode::CPUI_INT_MULT) {
            // multiply-by-(-1) unwrap.
            let constvn = match data.obank().get(loadop).and_then(|o| o.get_in(1)) {
                Some(v) => v,
                None => continue,
            };
            let cv = match data.vbank().get(constvn) {
                Some(v) if v.is_constant() => v,
                _ => continue,
            };
            let csz = cv.get_size();
            if cv.get_offset() != calc_mask(csz) {
                continue; // must multiply by -1
            }
            y = match data.obank().get(loadop).and_then(|o| o.get_in(0)) {
                Some(v) => v,
                None => continue,
            };
            if !data.vbank().get(y).map(|v| v.is_written()).unwrap_or(false) {
                continue;
            }
            loadop = match data.vbank().get(y).and_then(|v| v.get_def()) {
                Some(o) => o,
                None => continue,
            };
        }
        if data.obank().get(loadop).map(|o| o.code()) != Some(OpCode::CPUI_LOAD) {
            continue;
        }
        let ptrvn = match data.obank().get(loadop).and_then(|o| o.get_in(1)) {
            Some(v) => v,
            None => continue,
        };
        let constz = match is_stack_relative(data, spcbasein, ptrvn) {
            Some(c) => c,
            None => continue,
        };
        clogcount += repair(data, id, spcbasein, loadop, constz);
    }
    clogcount
}

/// (kuna) Whether the stack pointer still moves by a value loaded from memory.
/// [`check_clog`] traces such a load from the entry stack pointer, so it cannot
/// repair one behind a call whose pop is not settled yet: an x86 entry point
/// calls `__security_init_cookie` and then falls into an `_SEH_prolog4` frame.
/// Once [`analyze_extra_pop`] settles the call, a second look can.
pub(crate) fn clog_remains(data: &Funcdata, id: &Rc<AddrSpace>, spcbase: int4) -> bool {
    let Ok(point) = id.get_spacebase(spcbase) else { return false };
    let Some(space) = point.space.clone() else { return false };
    let spacebase = Address::new(space, point.offset);
    let defined_by = |vn: VarnodeId, code: OpCode| {
        let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
        (op.code() == code).then_some(op)
    };
    let mut refs = data.vbank().iter_loc_size_addr(point.size as int4, &spacebase);
    refs.any(|vn| {
        defined_by(vn, OpCode::CPUI_INT_ADD).is_some_and(|add| {
            (0..2).filter_map(|slot| add.get_in(slot)).any(|amount| {
                let amount = defined_by(amount, OpCode::CPUI_INT_MULT).and_then(|mult| mult.get_in(0)).unwrap_or(amount);
                defined_by(amount, OpCode::CPUI_LOAD).is_some()
            })
        })
    })
}

/// C++ `ActionStackPtrFlow::analyzeExtraPop` (`coreaction.cc:276`): full linear
/// solve to recover stack-pointer change across undetermined sub-functions, then
/// rewrite the solved producers to `INT_ADD const`.  Returns the number of
/// producers rewritten (so the caller can signal `count`).
pub(crate) fn analyze_extra_pop(
    data: &mut Funcdata,
    stackspace: &Rc<AddrSpace>,
    spcbase: int4,
) -> int4 {
    use crate::fspec::EXTRAPOP_UNKNOWN;

    // C++ `ActionStackPtrFlow::analyzeExtraPop` (coreaction.cc:279-282).
    // The `evalfp_called ?: defaultfp` fallback is load-bearing: when no
    // evaluation model is set, the C++ reads `defaultfp`'s extrapop, so a known
    // default extrapop suppresses the solve (matching the byte oracle).
    let myfp_extrapop = data
        .get_arch()
        .eval_fp_called()
        .or_else(|| data.get_arch().default_fp())
        .map(|m| m.get_extra_pop());
    if let Some(ep) = myfp_extrapop {
        if ep != EXTRAPOP_UNKNOWN {
            return 0;
        }
    }

    let mut solver = StackSolver::new();
    // C++ wraps build() in try/catch and warns (`warningHeader`) on a malformed
    // stack frame; an Err here mirrors that LowlevelError -> early return.  The
    // cosmetic warning text is routed through the action context elsewhere and is
    // not load-bearing for the analysis result, so it is omitted here.
    if solver.build(data, stackspace, spcbase).is_err() || solver.vnlist.is_empty() {
        return write_unplaced(data, stackspace, spcbase);
    }
    solver.solve();

    let invn = solver.vnlist[0];
    let mut changed: int4 = 0;
    for i in 1..solver.vnlist.len() {
        let vn = solver.vnlist[i];
        if solver.dynamic[i] {
            continue;
        }
        let Some(soln) = solver.soln[i] else {
            // C++ warns "Unable to track spacebase fully" once here; omitted
            // (cosmetic, see above) — the variable is simply left unsolved.
            continue;
        };
        let op = match data.vbank().get(vn).and_then(|v| v.get_def()) {
            Some(o) => o,
            None => continue,
        };
        // L1 (RSP keystone) — transcription of coreaction.cc:303-320.  When the
        // solved producer is the per-call INDIRECT (the spacebase op L0 inserts at
        // an `extrapop_unknown` call), propagate the recovered net stack change
        // (soln - companionSoln) back onto the call spec via setEffectiveExtraPop.
        // This is THE switchind gate (LOSS-148): the `jumptable` ActionDatabase
        // group runs ActionStackPtrFlow over the partial clone (which DOES carry
        // call specs), and StackSolver::build's INDIRECT-companion equation
        // (coreaction.cc:226-228) reads getExtraPop() to build the exact equation
        // for the switch index — so L0's INT_ADD/INDIRECT is cleanly solved
        // instead of leaking stack-relative residue into the switch index.
        let mut native_call_pop = None;
        if data.obank().get(op).map(|o| o.code()) == Some(OpCode::CPUI_INDIRECT) {
            let iopvn = data.obank().get(op).and_then(|o| o.get_in(1));
            let is_iop = iopvn
                .and_then(|v| data.vbank().get(v))
                .and_then(|v| v.get_addr().get_space())
                .map(|s| s.get_type() == kuna_base::space::spacetype::IPTR_IOP)
                .unwrap_or(false);
            if is_iop {
                let iop_off = iopvn
                    .and_then(|v| data.vbank().get(v))
                    .map(|v| v.get_addr().get_offset());
                if let Some(off) = iop_off {
                    let iop = crate::funcdata_varnode::op_iop_decode(off);
                    if let Some(fc_idx) = data.get_call_specs_index(iop) {
                        let (comp, below) = solver.companion[i];
                        let soln2 = if comp >= 0 { solver.soln[comp as usize].map(|s| s.wrapping_add(below)) } else { Some(0) };
                        if let Some(soln2) = soln2 {
                            let pop = soln.wrapping_sub(soln2);
                            data.get_call_specs_mut(fc_idx).set_effective_extra_pop(pop);
                            native_call_pop = data.obank().get(op)
                                .and_then(|op| op.get_in(0)).map(|input| (input, pop));
                        }
                    }
                }
            }
        }

        // Allocation recovery still needs these native definitions, including
        // loop-carried SP and the decrements reserving saved-frame words.
        // Keep call-pop facts relative to their native input, never to the
        // solver's constant-frame approximation.
        if data.stack_alloc_on() && data.vbank().get(vn).is_some_and(|node| node.is_auto_live_hold()) {
            if let Some((input, pop)) = native_call_pop {
                let size = data.vbank().get(vn).unwrap().get_size();
                let offset = data.new_constant(size, (pop as uintb) & calc_mask(size));
                data.op_set_opcode_code(op, OpCode::CPUI_INT_ADD);
                if data.op_set_all_input(op, &[input, offset]).is_ok() {
                    changed += 1;
                }
            }
            continue;
        }

        let sz = data.vbank().get(invn).map(|v| v.get_size()).unwrap_or(0);
        let cmask = calc_mask(sz);
        let cval = (soln as uintb) & cmask;
        let constvn = data.new_constant(sz, cval);
        data.op_set_opcode_code(op, OpCode::CPUI_INT_ADD);
        if data.op_set_all_input(op, &[invn, constvn]).is_ok() {
            changed += 1;
        }
    }
    changed + write_unplaced(data, stackspace, spcbase)
}

/// (kuna) A stated pop the solve could not place; see
/// [`crate::p4_calls::kuna_declaredpop::write_unplaced`].
fn write_unplaced(data: &mut Funcdata, stackspace: &Rc<AddrSpace>, spcbase: int4) -> int4 {
    let Ok(point) = stackspace.get_spacebase(spcbase) else { return 0 };
    let Some(space) = point.space.clone() else { return 0 };
    crate::p4_calls::kuna_declaredpop::write_unplaced(data, &Address::new(space, point.offset))
}
