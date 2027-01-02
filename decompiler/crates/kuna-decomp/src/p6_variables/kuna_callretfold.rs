//! (kuna) Call-return variable folding — inline a single-use call return into
//! its use site (port of angr's "call return variable folding"; test
//! `test_call_return_variable_folding`, S6).
//!
//! # The presentation gap
//!
//! Ghidra/kuna force **every** call output to be *explicit* in
//! [`ActionMarkExplicit::base_explicit`](crate::p6_variables::coreaction_cleanup)
//! (`coreaction.cc:3105`, the `if (op->isCall()) return -1;` arm), so a call
//! result always spills to its own named local:
//!
//! ```c
//! v5 = timespec_cmp(...);
//! if (v5 <= -1) { ... }
//! ```
//!
//! angr instead folds a call's return value into its single use, emitting the
//! call expression where it is consumed:
//!
//! ```c
//! if (timespec_cmp(...) <= -1) { ... }
//! ```
//!
//! Forcing call outputs explicit is conservative-by-design: marking a call
//! output *implied* makes the printer drop its standalone statement and emit the
//! call expression recursively at the point of use — which **moves the call's
//! evaluation** down to that use site.  If side-effecting statements sit between
//! the call and its use, that reorders observable behaviour.  angr performs the
//! same fold but only where it is order-safe.
//!
//! # What this does
//!
//! Gated by the `foldcallret` option (default-ON per DIV-14), [`call_output_foldable`]
//! relaxes the forced-explicit rule for call outputs that are provably order-safe
//! to fold.  `base_explicit` consults it inside the `is_call()` arm; when it
//! returns `true` the call output falls through to the normal descendant-count
//! path (so the existing implied-marking machinery inlines it).  When the option
//! is off the predicate is never consulted and output is byte-identical.
//!
//! # The order-safety predicate (decider-refined)
//!
//! A call output `vn` may be folded iff **all** hold:
//!
//!   1. `vn` has **exactly one** descendant op ([`Funcdata::lone_descend`]) and
//!      that use op is **not** an SSA marker (MULTIEQUAL/INDIRECT phi — a phi has
//!      no single textual eval point);
//!   2. the use op lives in the **same basic block** as the call op (a cross-block
//!      move would cross merge/branch edges and conditional execution), and is
//!      ordered **after** the call in that block;
//!   3. **no** op strictly between the call and its use (in block op order) is a
//!      barrier ([`op_is_barrier`]), and none **reads a value the call
//!      indirectly writes** — an input defined by a `CPUI_INDIRECT` whose effect
//!      op (the iop encoding in input 1) is this call.  Sinking the call past
//!      such a read (e.g. the out-parameter copy `Merge::snipReads` places right
//!      after the call, GH-181) would hand the read the *pre*-call value;
//!   4. nothing that **writes state the callee may read** sits between the call
//!      and the statement the folded expression is finally printed in, which is
//!      further than the use whenever the use op's own output is implied
//!      ([`fold_print_point_is_order_safe`], asked once the implied chain below
//!      the use is classified). A statement that reads memory or this call's
//!      INDIRECT effect after the call also keeps the call ahead of the read, the
//!      statement that the fold is printed in included. The ops
//!      that chain travels through are not
//!      barriers to it: each consumes the previous one's value, so the call is
//!      evaluated before them either way;
//!   5. the call's value does not reach the **right-hand operand** of a
//!      `BOOL_AND`/`BOOL_OR` anywhere along that chain
//!      ([`chain_reaches_short_circuit_rhs`]).  P-code evaluates both operands,
//!      but C prints them as `&&`/`||`, which skip the right-hand one, so a
//!      call folded there stops being made whenever the left-hand side decides
//!      (GH-684).  Input 0 is printed on the left and always evaluated, so a
//!      call reaching it still folds.
//!
//! (4) asks a different question than (3) ([`op_is_write_barrier`] against
//! [`op_is_barrier`]: no `LOAD`).  Up to the use a `LOAD` is something the call
//! is moved across.  Past the use, a read is printed inside the statement that
//! the fold lands in, and C evaluates the operands of `t + mark(&t)` in any
//! order: a compiler may read `t` before the call, where the binary reads it
//! after.  So (4) asks of each statement in the span whether it reads what the
//! call may write ([`statement_reads_effect_of`]); a read through the call's own
//! result is evaluated after it and is no hazard.  The C library's locators
//! (`__ctype_b_loc()`, `__errno_location()`) write nothing and still fold beside
//! the loads they stand next to.  `foldcallretphi` — the option that lets a fold
//! travel past a merge conflict at all — re-asks both questions in full over the
//! whole distance for its own folds.
//!
//! Keeping `LOAD` in (3)'s forbidden set is necessary, not redundant: the call
//! may `STORE` memory that an intervening `LOAD` reads, so sinking the call past
//! that `LOAD` would change the value the load observes (a read-after-write
//! hazard not covered by the `STORE`/`CALL` checks alone).  The predicate
//! strictly *tightens* the printer's pre-existing single-use inlining with a
//! same-block, side-effect-free guard, preferring false negatives (stay
//! explicit) over reordering bugs.
//!
//! An opcode set alone is not enough to say "nothing in between writes memory
//! the callee reads": heritage promotes a write to a fixed address into a plain
//! `CPUI_COPY`, so `v = f(); glob = 42; use(v)` used to fold and evaluate `f()`
//! after the write to `glob` (GH-657) — the same goes for a frame slot whose
//! address escaped into the call.  [`op_is_barrier`] therefore also stops at any
//! op whose output varnode is persistent or address-tied
//! ([`op_writes_tied_storage`]).
//!
//! The direct call output can still have one descendant while a derived
//! truncation or arithmetic result fans out later. If that derived expression
//! has multiple uses, [`expression_contains_foldable_call`] makes it explicit
//! before multiplier analysis can duplicate the implied call expression at
//! each sink.

use std::collections::BTreeSet;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::funcdata::Funcdata;
use crate::options::on_or_off;
use crate::context::{OpId, VarnodeId};

/// (kuna) Is the call output `vn` order-safe to fold into its single use?
///
/// Called from `base_explicit` only when `glb->fold_call_returns` is on and the
/// defining op of `vn` is a (non-`NEW`) call.  Read-only over the merged tree.
pub fn call_output_foldable(data: &Funcdata, vn: VarnodeId) -> bool {
    // (1) exactly one descendant, and it is not an SSA marker.
    let use_op = match data.lone_descend(vn) {
        Some(o) => o,
        None => return false, // zero or >1 uses: not a single-use fold
    };
    if op_is_marker(data, use_op) {
        return false; // a phi has no single textual evaluation point
    }

    // The call op defining vn.
    let def = match vn_def(data, vn) {
        Some(d) => d,
        None => return false,
    };
    let def_op = match data.obank().get(def) {
        Some(op) => op,
        None => return false,
    };
    if !def_op.is_call() || (def_op.code() == OpCode::CPUI_NEW && def_op.num_input() == 1) {
        return false;
    }
    if crate::p4_calls::kuna_callguards::is_behind_call(data, def) {
        return false;
    }

    // (2) same basic block, use ordered after the call.
    let def_blk = match op_parent(data, def) {
        Some(b) => b,
        None => return false,
    };
    let use_blk = match op_parent(data, use_op) {
        Some(b) => b,
        None => return false,
    };
    if def_blk != use_blk {
        return false; // cross-block move crosses edges / conditional execution
    }

    let mut current = data.bb_op_next(def);
    while let Some(mid) = current {
        if mid == use_op {
            return true;
        }
        if op_is_barrier(data, mid) || op_reads_indirect_output_of(data, mid, def) {
            return false;
        }
        current = data.bb_op_next(mid);
    }
    false
}

/// Does a derived value's printable implied expression contain a foldable call?
///
/// Explicit inputs stop the walk because they already provide one textual
/// evaluation point. A match means `root` must become that evaluation point.
pub fn expression_contains_foldable_call(data: &Funcdata, root: VarnodeId) -> bool {
    // Most duplicated expressions fit inline. A deep or shared expression
    // needs constant-time membership and must not consume the native stack.
    let mut todo = smallvec::SmallVec::<[VarnodeId; 8]>::new();
    let mut short = smallvec::SmallVec::<[VarnodeId; 16]>::new();
    let mut seen = crate::kuna_fasthash::FxHashSet::default();
    todo.push(root);
    while let Some(vn) = todo.pop() {
        if seen.is_empty() {
            if short.contains(&vn) {
                continue;
            }
            short.push(vn);
            if short.len() == short.capacity() {
                seen.extend(short.iter().copied());
            }
        } else if !seen.insert(vn) {
            continue;
        }
        let Some(varnode) = data.vbank().get(vn) else {
            continue;
        };
        if vn != root && varnode.is_explicit() {
            continue;
        }
        let Some(op) = varnode.get_def().and_then(|def| data.obank().get(def)) else {
            continue;
        };
        if op.is_call() {
            if call_output_foldable(data, vn) {
                return true;
            }
            continue;
        }

        let (slot, slotback) = match op.code() {
            OpCode::CPUI_LOAD => (1, 2),
            OpCode::CPUI_PTRADD => (0, 1),
            OpCode::CPUI_SEGMENTOP => (2, 3),
            _ => (0, op.num_input()),
        };
        // Reverse the push order to keep the left-to-right short circuit.
        todo.extend((slot..slotback).rev().filter_map(|s| op.get_in(s)));
    }
    false
}

/// Does `op` read a varnode defined by a `CPUI_INDIRECT` attached to `call`
/// (its input 1 iop-encodes `call`)?  Such a read observes the call's indirect
/// effect, so the call expression must not be sunk past it (GH-181).  Marker
/// ops (a later call's own INDIRECTs chain the earlier call's versions as
/// inputs) have no textual evaluation point and are skipped.
pub(crate) fn op_reads_indirect_output_of(data: &Funcdata, op: OpId, call: OpId) -> bool {
    let o = match data.obank().get(op) {
        Some(o) => o,
        None => return true, // stale: be conservative
    };
    if o.is_marker() {
        return false;
    }
    for slot in 0..o.num_input() {
        let def = o
            .get_in(slot)
            .and_then(|vn| data.vbank().get(vn))
            .filter(|v| !v.is_annotation())
            .and_then(|v| v.get_def());
        let ind = match def {
            Some(d) => d,
            None => continue,
        };
        let indop = match data.obank().get(ind) {
            Some(io) => io,
            None => continue,
        };
        if indop.code() != OpCode::CPUI_INDIRECT {
            continue;
        }
        let effect = indop
            .get_in(1)
            .and_then(|iv| data.vbank().get(iv))
            .map(|iv| crate::funcdata_varnode::op_iop_decode(iv.get_addr().get_offset()));
        if effect == Some(call) {
            return true;
        }
    }
    false
}

/// (kuna) foldcallret: does the fold of call output `vn` survive all the way to
/// the statement it is actually printed in?
///
/// [`call_output_foldable`] clears the span from the call to its single use, but
/// that use is the call's textual home only when the use op is itself a
/// statement.  If the use op's own output is *implied*, the expression keeps
/// travelling and is evaluated wherever that value is finally consumed, which
/// can be several statements later — past a write the callee reads (GH-657) or
/// in another block.  Called from
/// [`check_implied_cover`](crate::p6_variables::coreaction_cleanup), where
/// `ActionMarkImplied`'s descendants-first walk has already classified the
/// downstream values, so the landing statement is derivable.
pub fn fold_print_point_is_order_safe(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(def) = vn_def(data, vn) else {
        return false;
    };
    let Some(use_op) = data.lone_descend(vn) else {
        return false;
    };
    print_point_is_order_safe(data, def, use_op)
}

/// The C library's functions that only read memory.
const READERS: &[&str] = &[
    "strlen", "strnlen", "strcmp", "strncmp", "strcasecmp", "strncasecmp", "memcmp", "strchr", "strrchr", "strstr",
    "memchr",
];

/// The C library's functions that write through their first argument and keep no pointer. They return it.
const FILLERS: &[&str] =
    &["memcpy", "memmove", "memset", "strcpy", "strncpy", "strcat", "__memcpy_chk", "__memset_chk", "__strcpy_chk"];

/// Longest implied chain [`print_chain`] will chase before giving up.
const MAX_IMPLIED_CHAIN: usize = 8;

/// (kuna) The ops the folded expression travels through, ending at the one whose
/// statement it is printed in.
///
/// An op is its own statement when it has no output (STORE, CBRANCH, a void
/// call, RETURN) or when its output is explicit.  Otherwise the output is
/// implied and the expression migrates into that value's own consumer, so the
/// walk follows the implied chain.  `None` means there is no provable single
/// print point: a marker, a fan-out, or a value not classified yet.
pub(crate) fn print_chain(data: &Funcdata, use_op: OpId) -> Option<Vec<OpId>> {
    let mut chain = Vec::with_capacity(MAX_IMPLIED_CHAIN);
    let mut op = use_op;
    for _ in 0..MAX_IMPLIED_CHAIN {
        if op_is_marker(data, op) {
            return None;
        }
        chain.push(op);
        let Some(out) = data.obank().get(op)?.get_out() else {
            return Some(chain);
        };
        let v = data.vbank().get(out)?;
        if v.is_explicit() {
            return Some(chain);
        }
        if !v.is_implied() {
            return None;
        }
        op = data.lone_descend(out)?;
    }
    None
}

/// (kuna) Does the call survive the move all the way to its print point?
///
/// Runs [`op_is_write_barrier`] over the span from the call to the statement the
/// folded expression lands in, which is where it is evaluated at run time.  The
/// ops the expression travels *through* are exempt: each consumes the previous
/// one's value, so the call is still evaluated before them in the folded text
/// exactly as it is in the binary — a `LOAD` of the pointer a call just returned
/// is not a load the call was moved past.
///
/// Ordinary calls also fence reads of what they may write, those in the fold's own statement too: C
/// evaluates the operands of `t + mark(&t)` in any order ([`statement_reads_effect_of`]).
/// Recognized system calls fence all reads through the final statement:
/// a later buffer read must not evaluate before a folded kernel call. A chain
/// that carries the call into the right-hand operand of `&&`/`||` declines first.
fn print_point_is_order_safe(data: &Funcdata, call: OpId, use_op: OpId) -> bool {
    let Some(chain) = print_chain(data, use_op) else {
        return false;
    };
    if chain_reaches_short_circuit_rhs(data, call, &chain) {
        return false;
    }
    let point = *chain.last().expect("print_chain: non-empty");
    let Some(blk) = op_parent(data, call) else {
        return false;
    };
    if op_parent(data, point) != Some(blk) {
        return false;
    }
    // Such a call writes nothing, so no read has to stay behind it.
    let writes_nothing = crate::kuna_looptest::locator_call(data, call)
        || crate::kuna_looptest::calls_one_of(data, call, READERS);
    let syscall = crate::kuna_x64syscall::is_memory_call(data, call)
        || crate::kuna_syscallregs::is_memory_call(data, call);
    let mut current = data.bb_op_next(call);
    while let Some(mid) = current {
        let barrier = if syscall {
            op_reads_indirect_output_of(data, mid, call)
                || (!chain.contains(&mid) && op_is_barrier(data, mid))
        } else {
            let is_statement = mid == point || !chain.contains(&mid) && op_is_statement(data, mid);
            (!chain.contains(&mid) && op_is_write_barrier(data, mid))
                || (is_statement && !writes_nothing && statement_reads_effect_of(data, mid, call, &chain))
        };
        if barrier {
            return false;
        }
        if mid == point {
            return true;
        }
        current = data.bb_op_next(mid);
    }
    false
}

/// Does `statement` read what `call` can write: a variable that is [open to calls](is_open_to_calls), or
/// memory through a LOAD that runs after it? The ops of `chain` take the call's own result, so C evaluates
/// them after the call. A value read before it is not asked about: the old value of a local that the call
/// changes can still print beside the call. A direct read of read-only memory is safe. Follows only
/// expressions evaluated inside the statement, and says yes on exhaustion.
fn statement_reads_effect_of(data: &Funcdata, statement: OpId, call: OpId, chain: &[OpId]) -> bool {
    fn reads(data: &Funcdata, op: OpId, call: OpId, chain: &[OpId], budget: &mut usize) -> bool {
        let Some(left) = budget.checked_sub(1) else {
            return true;
        };
        *budget = left;
        let Some(o) = data.obank().get(op) else {
            return true;
        };
        if o.code() == OpCode::CPUI_INDIRECT {
            return o.get_in(1)
                .and_then(|input| data.vbank().get(input))
                .map(|input| crate::funcdata_varnode::op_iop_decode(input.get_offset()))
                == Some(call);
        }
        if !runs_after(data, op, call) {
            return false;
        }
        if o.code() == OpCode::CPUI_LOAD && !chain.contains(&op) {
            return true;
        }
        (0..o.num_input()).any(|slot| {
            let Some(value) = o.get_in(slot).and_then(|input| data.vbank().get(input)) else {
                return true;
            };
            let Some(def) = value.get_def().filter(|_| !value.is_annotation() && !value.is_read_only()) else {
                return false;
            };
            let follows = match data.obank().get(def).map(|d| d.code()) {
                Some(OpCode::CPUI_INDIRECT) => is_open_to_calls(data, value),
                _ => !value.is_explicit() && !op_is_marker(data, def),
            };
            follows && reads(data, def, call, chain, budget)
        })
    }
    reads(data, statement, call, chain, &mut 64)
}

/// Can a call change the C variable that holds `value`: a global, or a local whose address something else can get?
fn is_open_to_calls(data: &Funcdata, value: &crate::varnode::Varnode) -> bool {
    let space = value.get_space();
    if space.get_type() != spacetype::IPTR_SPACEBASE {
        return value.is_persist();
    }
    let local = data.get_scope_local().and_then(|scope| {
        scope.query_container_for_link_width(value.get_addr(), value.get_size(), &Address::new_invalid())
    });
    // A slot that no symbol holds yet, such as a stack parameter's, stands for its own bytes.
    let own = (value.get_offset(), value.get_size());
    let (start, size) = local.map_or(own, |local| (local.entry_addr.get_offset(), local.entry_size));
    let Some(base) = data.find_spacebase_input(space).and_then(|base| data.vbank().get(base)) else { return false };
    let is_inside = |at: u64| space.wrap_offset(at.wrapping_sub(start)) < size as u64;
    base.descend_iter().any(|op| {
        let Some(op) = data.obank().get(op) else { return false };
        let offset = op.get_in(1).and_then(|offset| data.vbank().get(offset));
        offset.is_some_and(|offset| offset.is_constant() && is_inside(offset.get_offset()))
            && op.get_out().is_some_and(|address| is_handed_on(data, address))
    })
}

/// Can something else than the function's own loads, stores and comparisons, and than a [call that keeps no
/// pointer](keeps_no_pointer), get the frame address `address`, or one that a step or a choice makes of it?
fn is_handed_on(data: &Funcdata, address: VarnodeId) -> bool {
    let (mut todo, mut seen) = (vec![address], BTreeSet::new());
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(value) = data.vbank().get(id) else { return true };
        // A callee can read a global, and a slot whose own address it may have.
        let is_slot = value.get_space().get_type() == spacetype::IPTR_SPACEBASE;
        if value.is_persist() || is_slot && !value.has_no_local_alias() {
            return true;
        }
        for (user, op) in value.descend_iter().filter_map(|user| Some((user, data.obank().get(user)?))) {
            match op.code() {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLOTHER if keeps_no_pointer(data, user) => todo.extend(op.get_out()),
                OpCode::CPUI_LOAD | OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL | OpCode::CPUI_INT_LESS => {}
                OpCode::CPUI_STORE if op.get_in(2) != Some(id) => {}
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => todo.extend(op.get_out()),
                OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => todo.extend(op.get_out()),
                _ => return true,
            }
        }
    }
    false
}

/// Is `op` a call of a C library function that only reads and writes what its arguments point to, by name or as
/// one of the engine's own operations?
fn keeps_no_pointer(data: &Funcdata, op: OpId) -> bool {
    use crate::userop::{BUILTIN_MEMCMP, BUILTIN_MEMCPY, BUILTIN_MEMSET, BUILTIN_STRLEN, BUILTIN_STRNCPY};
    [READERS, FILLERS].iter().any(|names| crate::kuna_looptest::calls_one_of(data, op, names))
        || crate::kuna_strmerge::builtin(data, op).is_some_and(|id| {
            matches!(id, BUILTIN_MEMCMP | BUILTIN_MEMCPY | BUILTIN_MEMSET | BUILTIN_STRLEN | BUILTIN_STRNCPY)
        })
}

/// Does `op` stand behind `call` in the call's block?
fn runs_after(data: &Funcdata, op: OpId, call: OpId) -> bool {
    let order = |op| data.obank().get(op).map(|o| o.get_seq_num().get_order());
    op_parent(data, op) == op_parent(data, call) && order(op) > order(call)
}

fn op_is_statement(data: &Funcdata, op: OpId) -> bool {
    let Some(op) = data.obank().get(op) else {
        return true;
    };
    if op.is_dead() || op.is_marker() || op.not_printed() {
        return false;
    }
    if op.code() == OpCode::CPUI_COPY {
        let source = op.get_in(0).and_then(|input| data.vbank().get(input)).and_then(|value| value.get_high());
        let output = op.get_out().and_then(|output| data.vbank().get(output)).and_then(|value| value.get_high());
        if source.is_some() && source == output {
            return false;
        }
    }
    op.get_out().is_none_or(|output| {
        data.vbank().get(output).is_none_or(|value| !value.is_implied())
    })
}

/// (kuna GH-684) Does the folded call's value reach the right-hand operand of an
/// `&&` or `||` on its way to the print point?
///
/// P-code's `BOOL_AND`/`BOOL_OR` evaluate both operands, and C's `&&`/`||` skip
/// the right-hand one when the left one decides.  A call folded there could
/// stop being made, so it keeps its own statement.  The left-hand operand is
/// always evaluated, and the printer emits input 0 on the left.  Both fold
/// predicates, this module's and `foldcallretphi`'s, ask it over the same chain.
pub(crate) fn chain_reaches_short_circuit_rhs(data: &Funcdata, call: OpId, chain: &[OpId]) -> bool {
    let Some(mut val) = data.obank().get(call).and_then(|o| o.get_out()) else {
        return true;
    };
    for &op in chain {
        let Some(o) = data.obank().get(op) else {
            return true;
        };
        if matches!(o.code(), OpCode::CPUI_BOOL_AND | OpCode::CPUI_BOOL_OR)
            && (1..o.num_input()).any(|slot| o.get_in(slot) == Some(val))
        {
            return true;
        }
        match o.get_out() {
            Some(out) => val = out,
            None => break,
        }
    }
    false
}

/// Is `op` a `CPUI_COPY` back into the storage its input already occupies?
///
/// `RuleIndirectCollapse` rewrites the INDIRECT a call attaches to a global it
/// turns out not to write as `glob = COPY glob`, and the same shape survives at
/// a `return`.  Such an op writes the value that is already there and reads only
/// to do so, so no callee can observe it on either side of the move; counting it
/// as a write would decline folds over a write that is not one.  A volatile
/// location is excluded: there the access itself is the effect.
///
/// The test compares storage — same space, offset and size — and not the SSA
/// version, which is what makes "the value already there" true: heritage links a
/// read of an address-tied location to the definition reaching that point, so
/// input 0 of the copy *is* the current value of the output's address.  A copy
/// that restored an older version would have to read it from somewhere else, and
/// that read is a different address.
fn op_is_self_copy(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else {
        return false;
    };
    if o.code() != OpCode::CPUI_COPY {
        return false;
    }
    let (Some(out), Some(inp)) = (o.get_out(), o.get_in(0)) else {
        return false;
    };
    let (Some(ov), Some(iv)) = (data.vbank().get(out), data.vbank().get(inp)) else {
        return false;
    };
    !ov.is_volatile()
        && !iv.is_volatile()
        && ov.get_size() == iv.get_size()
        && ov.get_offset() == iv.get_offset()
        && Rc::ptr_eq(ov.get_space(), iv.get_space())
}

/// An op whose relative order with the moved call is observable: any call, a
/// memory-touching op (LOAD/STORE/CALLOTHER), or a write to storage the callee
/// may read ([`op_writes_observable_storage`]).
///
/// This is the set for the span from the call to its single use.  `foldcallretphi`
/// composes it too, over the wider span it clears for its own folds.
pub(crate) fn op_is_barrier(data: &Funcdata, op: OpId) -> bool {
    let o = match data.obank().get(op) {
        Some(o) => o,
        None => return true, // stale: be conservative
    };
    if o.is_call() {
        return true;
    }
    if matches!(
        o.code(),
        OpCode::CPUI_LOAD | OpCode::CPUI_STORE | OpCode::CPUI_CALLOTHER
    ) {
        return true;
    }
    op_writes_observable_storage(data, op)
}

/// The same question past the single use, where only writes are left to ask
/// about: any call, a `STORE` or `CALLOTHER`, or a write to storage the callee
/// may read.  `LOAD` is not in the set — see the module header.
fn op_is_write_barrier(data: &Funcdata, op: OpId) -> bool {
    let o = match data.obank().get(op) {
        Some(o) => o,
        None => return true, // stale: be conservative
    };
    if o.is_call() {
        return true;
    }
    if matches!(o.code(), OpCode::CPUI_STORE | OpCode::CPUI_CALLOTHER) {
        return true;
    }
    op_writes_observable_storage(data, op)
}

/// (kuna) Does `op` write storage the callee could read — memory, not a register?
///
/// Heritage promotes a write to a fixed address into a plain `CPUI_COPY` (or any
/// arithmetic op) whose output varnode is address-tied: a global is persistent,
/// a frame slot is tied to its stack address.  Neither is an opcode, so an
/// opcode-only barrier test waves both through, and folding the call past one
/// hands the callee the new value (GH-657).  For a global the callee needs
/// nothing but the address; for a frame slot it needs a pointer into the frame,
/// which it has whenever the frame address escaped, and an escaped slot is *not*
/// kept as a `CPUI_STORE` — heritage promotes it like any other.  So both are
/// barriers.  The cost is the false positives: a frame slot the callee cannot
/// reach also declines.
///
/// Marker ops are skipped: an INDIRECT/MULTIEQUAL performs no write of its own,
/// it records one its effect op performs, and that op is either the call being
/// folded or a barrier in its own right.
///
/// This is the storage test alone; [`op_writes_observable_storage`] is the one
/// the fold predicates use.  `foldcallretphi` composes this one, unsoftened, in
/// the span guard it shipped with.
pub(crate) fn op_writes_tied_storage(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else {
        return true; // stale: be conservative
    };
    if o.is_marker() {
        return false;
    }
    let Some(out) = o.get_out() else {
        return false;
    };
    data.vbank()
        .get(out)
        .map(|v| v.is_persist() || v.is_addr_tied())
        .unwrap_or(true)
}

/// [`op_writes_tied_storage`] minus the copies that store the value already
/// there ([`op_is_self_copy`]), which no callee can observe on either side of
/// the move.
fn op_writes_observable_storage(data: &Funcdata, op: OpId) -> bool {
    op_writes_tied_storage(data, op) && !op_is_self_copy(data, op)
}

pub(crate) fn op_is_marker(data: &Funcdata, op: OpId) -> bool {
    data.obank().get(op).map(|o| o.is_marker()).unwrap_or(true)
}

pub(crate) fn op_parent(data: &Funcdata, op: OpId) -> Option<crate::context::BlockId> {
    data.obank().get(op).and_then(|o| o.get_parent())
}

fn vn_def(data: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    data.vbank().get(vn).and_then(|v| v.get_def())
}

//===========================================================================
// Option gate
//===========================================================================

/// (kuna) Toggle call-return variable folding: `foldcallret on|off`.
///
/// Ships default-**OFF** (opt-in): it changes call-output rendering broadly, so
/// it is not byte-identical to upstream.  "on" lets order-safe single-use call
/// outputs inline into their use site.
pub struct OptionFoldCallRet;

impl OptionFoldCallRet {
    /// The option name.
    pub const NAME: &'static str = "foldcallret";

    /// Parse `on|off` and return the resolved flag + confirmation message.  The
    /// caller writes the flag into `Architecture::fold_call_returns`.
    pub fn apply(&self, p1: &str) -> KunaResult<(bool, String)> {
        let val = on_or_off(p1)?;
        let prop = if val { "on" } else { "off" };
        Ok((val, format!("Call-return variable folding turned {prop}")))
    }
}

#[cfg(test)]
#[path = "kuna_callretfold/tests.rs"]
mod tests;
