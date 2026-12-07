//! (kuna `importtestedarg`) Keep the arguments of a call to an undeclared import
//! that recovered none, when the caller also tests them.
//!
//! clang -O2 compiles `if (s->sec == r->sec && ...) return 0; return
//! elapsed(s->sec, r->sec) > 0.0;` to `mov (%rdi),%rdi; mov (%rsi),%rsi; cmp
//! %rsi,%rdi; jne L; ... L: call elapsed@plt`. `Funcdata::onlyOpUse`
//! (`funcdata_varnode.cc:1851`) refuses both trials because a `CBRANCH` reads
//! the values too, and nothing active stands behind them, so the call printed
//! `elapsed()`. A local callee gets the argument back from its own body
//! (`calleereadarg`, `calleearitybody`), but an import's PLT stub is one jump
//! through the GOT and reads nothing, and a callee with no declared prototype
//! has no other evidence.
//!
//! The caller's code is the only evidence here, and it is not proof, so the
//! option is off by default. A value the caller wrote into an argument
//! register that reaches nothing but this call's slot and the conditions of
//! branches is either passed or tested where the allocator happened to put
//! it, and compilers do both: GCC tests a global flag with `mov
//! flag(%rip),%edi; test %edi,%edi` right before `call g_io_error_quark@plt`
//! (Ubuntu 22.04 `/usr/bin/gio`), and clang compares a value it loaded over
//! its dead pointer register, `mov (%rdi),%rdi`, before `call rand@plt`. Both
//! callees take no argument. Turned on, at a direct `CALL` to an ELF import
//! with no declared prototype whose argument list came out empty, the leading
//! run of general-purpose register trials is kept when each:
//!
//! * was refused by the scoring, though the ancestor analysis accepted a value
//!   the caller wrote, and is not an earlier call's output left where that
//!   call put it (a result the caller moved there is a value it wrote);
//! * is, through the copies, extensions, truncations and merges it was made
//!   by, values the caller computed or loaded (not its own incoming register, a
//!   constant or a register a call left alone);
//! * reaches nothing but this call's slot and the conditions of branches,
//!   followed through the comparisons, flag arithmetic, extensions, copies and
//!   merges it feeds: no store, load, call, return or other argument slot reads
//!   it, it reaches no global, and no call settled earlier was offered it.
//!
//! The list must be empty. A loop bound the allocator left in `rdx` is tested
//! and dead at the call after it, and a call that already passes its first
//! arguments has no gap for it to fill: over decbench x86-64 O0/O2/O2-noinline
//! (all GCC 11) extending such lists gained 25 arguments and invented 16
//! (`signal(13,h,v2)` from `lea 0x80(%rsp),%rdx` bounding a fill loop), where
//! the empty lists gained 56 arguments at 52 calls and invented none. GCC 11
//! hides the clang pattern: over generated clang-12 and clang-14 -O2 callers
//! that test more loaded values than they pass, the empty lists invent
//! arguments at 36 to 43 of 132 calls (`imp0(v1)` for `long imp0(void)`).
//!
//! The rule serves x86-64 only ([`applies_to`]): AArch64 and ARM compilers
//! allocate a scratch value from `x0` and `r0` up, where it would invent more.
//!
//! An incoming register the caller forwards untouched proves nothing, every
//! call made before the register is reused carrying it, so it stays
//! `passthrough`'s. The rule runs once every other rule has settled the list
//! (`ActionActiveParam`'s pending extensions, before `passthrough`), so it
//! shortens no run of inactive slots the positional rules count.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class;
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_calleereadarg::{PendingReadArg, Slot};

/// The most values one test-only walk visits before it gives up.
const MAX_VALUES: usize = 64;

/// The most values followed up through copies, extensions, truncations and
/// merges to a value's roots.
const MAX_ROOT_STEPS: usize = 16;

/// A call that recovered no argument, captured with the trials it may take.
pub struct PendingImportArg(PendingReadArg);

/// Whether `archid` names an x86-64 language, the only target the rule
/// serves: AArch64 and ARM compilers allocate a scratch value from the first
/// argument register up.
pub fn applies_to(archid: &str) -> bool {
    archid.starts_with("x86:LE:64:")
}

/// Is `vn` stored in memory: a global, or a frame slot heritage tracks?
fn in_memory(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).and_then(|v| v.get_addr().get_space()).is_some_and(|s| match s.get_type() {
        spacetype::IPTR_SPACEBASE => true,
        spacetype::IPTR_PROCESSOR => s.get_name() != "register",
        _ => false,
    })
}

/// The values `vn` was copied, extended, truncated or merged from, when each
/// is one the caller computed: not an input register, a constant or a call's
/// side effect. A copy out of memory is a load the caller made, whatever the
/// memory held.
fn computed_roots(data: &Funcdata, vn: VarnodeId) -> Option<Vec<VarnodeId>> {
    let mut roots = Vec::new();
    let mut seen = vec![vn];
    let mut i = 0;
    while i < seen.len() {
        let v = seen[i];
        i += 1;
        let def = data.vbank().get(v)?.get_def()?;
        let o = data.obank().get(def)?;
        let from: Vec<VarnodeId> = match o.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_SUBPIECE => {
                let from = o.get_in(0)?;
                if in_memory(data, from) {
                    roots.push(v);
                    continue;
                }
                vec![from]
            }
            OpCode::CPUI_MULTIEQUAL => (0..o.num_input()).map(|k| o.get_in(k)).collect::<Option<_>>()?,
            OpCode::CPUI_INDIRECT => return None,
            _ => {
                roots.push(v);
                continue;
            }
        };
        for f in from {
            if !seen.contains(&f) {
                if seen.len() >= MAX_ROOT_STEPS {
                    return None;
                }
                seen.push(f);
            }
        }
    }
    Some(roots)
}

/// Is `vn` an earlier call's output left where the call put it?
fn defined_by_call(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank()
        .get(vn)
        .and_then(|v| v.get_def())
        .and_then(|d| data.obank().get(d))
        .is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
}

/// Do `roots` reach `call` only through `vn` in input `slot`, and otherwise
/// only branch conditions, at least one of them?
pub(crate) fn tested_only(data: &Funcdata, roots: Vec<VarnodeId>, vn: VarnodeId, call: OpId, slot: int4) -> bool {
    let mut seen: Vec<VarnodeId> = roots;
    let mut tested = false;
    let mut i = 0;
    while i < seen.len() {
        let v = seen[i];
        i += 1;
        if data.kuna_offered_elsewhere(v, call) {
            return false;
        }
        let Some(var) = data.vbank().get(v) else { return false };
        for d in var.descend_iter() {
            let Some(o) = data.obank().get(d) else { return false };
            if d == call {
                if v != vn || (0..o.num_input()).any(|k| o.get_in(k) == Some(v) && k != slot) {
                    return false;
                }
                continue;
            }
            match o.code() {
                OpCode::CPUI_CBRANCH => {
                    if o.get_in(1) != Some(v) {
                        return false;
                    }
                    tested = true;
                    continue;
                }
                OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESSEQUAL
                | OpCode::CPUI_INT_CARRY
                | OpCode::CPUI_INT_SCARRY
                | OpCode::CPUI_INT_SBORROW
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_INT_AND
                | OpCode::CPUI_INT_OR
                | OpCode::CPUI_INT_XOR
                | OpCode::CPUI_INT_NEGATE
                | OpCode::CPUI_INT_2COMP
                | OpCode::CPUI_INT_LEFT
                | OpCode::CPUI_INT_RIGHT
                | OpCode::CPUI_INT_SRIGHT
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_SUBPIECE
                | OpCode::CPUI_POPCOUNT
                | OpCode::CPUI_BOOL_NEGATE
                | OpCode::CPUI_BOOL_AND
                | OpCode::CPUI_BOOL_OR
                | OpCode::CPUI_BOOL_XOR
                | OpCode::CPUI_COPY
                | OpCode::CPUI_MULTIEQUAL => {}
                _ => return false,
            }
            let Some(out) = o.get_out() else { return false };
            let Some(ov) = data.vbank().get(out) else { return false };
            if ov.is_persist() || ov.is_addr_tied() {
                return false;
            }
            if !seen.contains(&out) {
                if seen.len() >= MAX_VALUES {
                    return false;
                }
                seen.push(out);
            }
        }
    }
    tested
}

/// Record the general-purpose register trials of a call to an undeclared ELF
/// import about to be finalized with no argument, when a refused one carries a
/// value the caller only tests and passes.
///
/// Called from `build_input_from_trials` beside `calleereadarg`'s capture,
/// while the trials and the CALL's pre-rewrite inputs are both intact.
pub fn capture(fc: &FuncCallSpecs, data: &Funcdata) -> Option<PendingImportArg> {
    if !data.get_arch().import_tested_arg || fc.is_input_locked() || fc.is_dotdotdot() || !fc.proto().has_model() {
        return None;
    }
    let entry = fc.get_entry_address();
    if entry.is_invalid() || !data.get_arch().loader_call_imports.contains(entry) {
        return None;
    }
    let op = fc.get_op();
    let o = data.obank().get(op)?;
    if o.is_dead() || o.code() != OpCode::CPUI_CALL {
        return None;
    }
    let active = fc.active_input();
    if (0..active.get_num_trials()).any(|i| active.get_trial(i).is_used()) {
        return None;
    }
    let mut row: Vec<Option<Slot>> = Vec::new();
    for e in fc.proto().model().input().get_entry().iter().filter(|e| {
        e.get_type() == type_class::TYPECLASS_GENERAL && e.get_space().get_name() == "register"
    }) {
        let found = (0..active.get_num_trials()).find(|&i| {
            let t = active.get_trial(i);
            t.get_address().get_space().is_some_and(|s| s.get_name() == "register")
                && e.justified_contain(t.get_address(), t.get_size()) >= 0
        });
        let Some(i) = found else { break };
        let t = active.get_trial(i);
        let (addr, size) = (t.get_address().clone(), t.get_size());
        let refused = !t.is_active()
            && !t.is_definitely_not_used()
            && !t.is_unref()
            && t.get_slot() >= 1
            && (t.has_ancestor_realistic() || t.has_ancestor_solid());
        let vn = o.get_in(t.get_slot()).filter(|&v| {
            refused
                && data.vbank().get(v).is_some_and(|x| x.get_size() >= size && x.is_written())
                && !defined_by_call(data, v)
                && computed_roots(data, v).is_some_and(|roots| tested_only(data, roots, v, op, t.get_slot()))
        });
        if vn.is_none() {
            break;
        }
        row.push(Some(Slot { index: i, addr, size, width: size, vn, reads: true }));
    }
    if row.is_empty() {
        return None;
    }
    let order: Vec<(Address, int4)> =
        (0..active.get_num_trials()).map(|i| (active.get_trial(i).get_address().clone(), i)).collect();
    Some(PendingImportArg(PendingReadArg::new(op, row, order, 0)))
}

/// Record every value `op` was offered in a trial slot, before
/// `build_input_from_trials` drops the ones it does not keep.
pub fn note_offered(data: &mut Funcdata, op: OpId) {
    if !data.get_arch().import_tested_arg {
        return;
    }
    let Some(o) = data.obank().get(op) else { return };
    let vns: Vec<VarnodeId> = (1..o.num_input()).filter_map(|k| o.get_in(k)).collect();
    data.kuna_note_offered_args(op, vns);
}

/// Give each captured call the arguments it was captured with, when every
/// other rule left its list empty. Returns how many calls gained arguments.
pub fn extend_pending(data: &mut Funcdata, pending: &[PendingImportArg]) -> int4 {
    pending
        .iter()
        .filter(|p| {
            data.get_call_specs_index(p.0.op()).is_some_and(|i| data.get_call_specs(i).final_input_storage().is_empty())
                && crate::p4_calls::kuna_calleereadarg::extend_one(data, &p.0)
        })
        .count() as int4
}

#[cfg(test)]
#[path = "kuna_importtestedarg/tests.rs"]
mod tests;
