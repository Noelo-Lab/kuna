//! (kuna `spillargtrial sibling`) A call through a pointer keeps the argument
//! its caller also spills, when another call through that pointer passes it.
//!
//! # The gap
//!
//! zlib's `inflateBack` calls its input callback at fifteen places,
//! `in(in_desc, &next)`. gcc -O2 keeps `&next` in `rsi` through three of the
//! loops, so it saves the register around the call there:
//!
//! ```text
//!   lea  rsi,[rsp+0x90]           ; &next
//! loop:
//!   mov  [rsp+0x88],rsi           ; saved, since the callee may clobber it
//!   mov  rdi,r12
//!   call rax                      ; in(in_desc, &next)
//!   mov  rsi,[rsp+0x88]           ; restored
//!   jmp  loop
//! ```
//!
//! `Funcdata::onlyOpUse` (`funcdata_varnode.cc:1851`) refuses a trial whose
//! value is also stored, so those three print `in(in_desc)`.
//!
//! The store alone cannot settle it. A value the callee does not take, kept in a
//! caller-saved register across the call, is saved and restored by the same
//! instructions, which is why `spillargtrial reload` is not the default. The other
//! calls through the same pointer add what is missing: a pointer mostly has one
//! prototype, so a register they pass is likely passed here.
//!
//! # The rule
//!
//! [`note`] marks a register trial of a `CALLIND` that upstream refuses and
//! that passes once stores of the value into the caller's frame no longer
//! count. [`capture`] keeps the marked trials of a call whose list came out
//! short. At the end of the pass, when every list is final, [`extend_pending`]
//! compares the calls through the same pointer. The longest list counts when
//! every other call recovered the same one, or recovered its leading run and has
//! a marked trial. A short call whose missing registers are all marked then takes
//! them one at a time, and stops at the first that has nothing to show it is passed
//! here ([`passed`]):
//!
//! * the register holds the value that a call with the full list passes in it, or
//!   the caller saves it before this call and loads it back after. A frame store
//!   somewhere else in the function is no evidence: clang -O0 stores every
//!   assignment to a local, and the register it did that in is left over;
//! * it does not hold the target of this call; and
//! * a variadic callee cannot be expecting fewer arguments ([`Variadic`]). For
//!   `log(ctx,"start"); log(ctx,"%d",x)` both lists are right, and `x` can still be
//!   in its register, or saved around the first call. A missing first argument
//!   needs only the two points above, since every variadic function has one. Past
//!   it, a pointer known to be variadic gains nothing. Where the convention does not
//!   say, the caller has to restore the value to the same register, as only a
//!   register allocator does, and no argument before it may be a constant: a format
//!   or a request code can ask for fewer.
//!
//! What stays undecidable is a pointer cast to functions of different arity, and,
//! where the convention does not mark a variadic call, a real save around a
//! variadic call whose earlier arguments are all computed.
//!
//! Two calls go through the same pointer when following copies, the guards calls
//! leave on a value, and merges leads both back to one value ([`source`]). Two
//! loads through one address do not qualify: the memory can hold a different
//! function each time. Neither does a pointer in read-only memory: a program
//! built with Control Flow Guard makes all its indirect calls through one, whose
//! function jumps to the real target in `rax`, so the calls share no prototype.

use std::collections::HashSet;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_heldvalue::{head, is_fixed, saved_around, Held, Save, MAX_VALUES};
use crate::p4_calls::kuna_spillargtrial::LEVEL_SIBLING;
use crate::p4_calls::kuna_varargretreg::VarargFloats;

/// A register trial [`note`] marked.
struct Spilled {
    storage: (Address, int4),
    value: VarnodeId,
    save: Option<Save>,
}

/// Can a pointer hold a variadic function?
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variadic {
    No,
    Yes,
    Unknown,
}

/// A call through a pointer that finalized without a trial [`note`] marked.
pub struct PendingSpill {
    op: OpId,
    recovered: Vec<(Address, int4)>,
    spilled: Vec<Spilled>,
}

/// Is `op` a live call through a pointer?
fn through_pointer(data: &Funcdata, op: OpId) -> bool {
    data.obank().get(op).is_some_and(|o| !o.is_dead() && o.code() == OpCode::CPUI_CALLIND)
}

/// Mark the refused register trial `i` of call spec `idx` when only a store of
/// its value into the caller's frame refused it, and whether the caller saves it
/// around this call.
pub(crate) fn note(data: &mut Funcdata, idx: int4, i: int4, vn: VarnodeId, maxlevel: int4) {
    let op = data.get_call_specs(idx).get_op();
    if data.get_arch().spill_arg_trial < LEVEL_SIBLING || !through_pointer(data, op) {
        return;
    }
    let mut trial = data.get_call_specs(idx).active_input().get_trial(i).clone();
    data.kuna_set_spill_scoring(true);
    let only = data.ancestor_op_use(maxlevel, vn, op, &mut trial, 0, 0);
    data.kuna_set_spill_scoring(false);
    if only {
        let save = saved_around(data, op, vn);
        let trial = data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i);
        trial.set_spilled();
        if save.is_some() {
            trial.set_saved_around();
        }
        if save == Some(Save::Restored) {
            trial.set_restored();
        }
    }
}

/// Keep the marked trials of a call about to be written without them.
pub(crate) fn capture(fc: &FuncCallSpecs, data: &Funcdata) -> Option<PendingSpill> {
    let op = fc.get_op();
    if fc.is_input_locked() || !through_pointer(data, op) {
        return None;
    }
    let active = fc.active_input();
    let (mut recovered, mut spilled) = (Vec::new(), Vec::new());
    for i in 0..active.get_num_trials() {
        let t = active.get_trial(i);
        let place = (t.get_address().clone(), t.get_size());
        if t.is_used() {
            recovered.push(place);
        } else if t.is_spilled() && !t.is_definitely_not_used() {
            let value = data.obank().get(op).and_then(|o| o.get_in(t.get_slot()))?;
            if data.vbank().get(value).map(|v| v.get_size()) == Some(place.1) {
                let kind = if t.is_restored() { Save::Restored } else { Save::Reloaded };
                spilled.push(Spilled { storage: place, value, save: t.is_saved_around().then_some(kind) });
            }
        }
    }
    (!spilled.is_empty()).then_some(PendingSpill { op, recovered, spilled })
}

/// The one value `vn` holds once copies, call guards and merges are followed
/// back, or `None` when it can hold two or is in read-only memory.
fn source(data: &Funcdata, vn: VarnodeId) -> Option<VarnodeId> {
    let mut found = None;
    let mut seen = HashSet::from([vn]);
    let mut open = vec![vn];
    while let Some(vn) = open.pop() {
        let def = data.vbank().get(vn)?.get_def().and_then(|d| data.obank().get(d));
        let inputs = match def.map(|o| (o, o.code())) {
            Some((_, OpCode::CPUI_COPY)) => 1,
            Some((o, OpCode::CPUI_INDIRECT)) if !o.is_indirect_creation() => 1,
            Some((o, OpCode::CPUI_MULTIEQUAL)) => o.num_input(),
            _ => {
                if found.is_some_and(|f| f != vn) || data.vbank().get(vn)?.is_read_only() {
                    return None;
                }
                found = Some(vn);
                continue;
            }
        };
        for k in 0..inputs {
            let input = def?.get_in(k)?;
            if seen.insert(input) {
                open.push(input);
            }
        }
        if seen.len() > MAX_VALUES {
            return None;
        }
    }
    found
}

/// The register list the calls `through` one pointer agree on: the longest one,
/// when every other call recovered the same list or is one of `pending` and
/// recovered its leading run.
fn agreed_list(data: &Funcdata, through: &[OpId], pending: &[PendingSpill]) -> Option<Vec<(Address, int4)>> {
    let mut lists = Vec::new();
    for &op in through {
        let fc = data.get_call_specs(data.get_call_specs_index(op)?);
        if fc.is_input_active() {
            return None;
        }
        lists.push((op, fc.final_input_storage()));
    }
    let longest = lists.iter().map(|(_, l)| *l).max_by_key(|l| l.len())?;
    let in_register = |a: &Address| a.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR);
    let agree = lists
        .iter()
        .all(|(op, l)| *l == longest || (longest.starts_with(l) && pending.iter().any(|p| p.op == *op)));
    (agree && longest.iter().all(|(a, _)| in_register(a))).then(|| longest.to_vec())
}

/// Can the pointer the calls `through` go through hold a variadic function?
/// x86-64 System V callers set `al` for one. No other convention marks the call.
fn variadic(data: &Funcdata, through: &[OpId]) -> Variadic {
    if data.get_arch().vararg_floats != VarargFloats::VectorCount {
        Variadic::Unknown
    } else if through.iter().any(|op| data.kuna_readarg_vararg_calls().contains(op)) {
        Variadic::Yes
    } else {
        Variadic::No
    }
}

/// Does the call with the inputs `inputs`, its target first, pass the marked trial
/// `s` as its next argument? The calls `full` pass one there.
fn passed(data: &Funcdata, held: &Held, inputs: &[VarnodeId], s: &Spilled, full: &[OpId], callee: Variadic) -> bool {
    if head(data, inputs[0]) == head(data, s.value) {
        return false;
    }
    let given = |f: &OpId| data.obank().get(*f).and_then(|o| o.get_in(inputs.len() as int4));
    let tied = || s.save.is_some() || full.iter().filter_map(given).any(|v| held.same(data, v, s.value));
    match callee {
        _ if inputs.len() == 1 => tied(),
        Variadic::No => tied(),
        Variadic::Yes => false,
        Variadic::Unknown => {
            s.save == Some(Save::Restored) && !inputs[1..].iter().any(|&v| is_fixed(data, v))
        }
    }
}

/// Add the marked trials the other calls through the same pointer pass.
pub(crate) fn extend_pending(data: &mut Funcdata, pending: &[PendingSpill]) {
    if pending.is_empty() {
        return;
    }
    let targets: Vec<(OpId, Option<VarnodeId>)> = (0..data.num_calls())
        .map(|j| data.get_call_specs(j).get_op())
        .filter(|&op| through_pointer(data, op))
        .map(|op| (op, data.obank().get(op).and_then(|o| o.get_in(0)).and_then(|t| source(data, t))))
        .collect();
    for p in pending {
        extend_one(data, p, pending, &targets);
    }
}

fn extend_one(
    data: &mut Funcdata,
    p: &PendingSpill,
    pending: &[PendingSpill],
    targets: &[(OpId, Option<VarnodeId>)],
) -> Option<()> {
    let target = targets.iter().find(|(op, _)| *op == p.op)?.1?;
    let through: Vec<OpId> = targets.iter().filter(|(_, t)| *t == Some(target)).map(|(op, _)| *op).collect();
    let list = agreed_list(data, &through, pending)?;
    let keep = p.recovered.len();
    let o = data.obank().get(p.op)?;
    if o.num_input() as usize != keep + 1 || list.len() <= keep || list[..keep] != p.recovered[..] {
        return None;
    }
    let missing = list[keep..]
        .iter()
        .map(|storage| p.spilled.iter().find(|s| s.storage == *storage && data.vbank().get(s.value).is_some()))
        .collect::<Option<Vec<_>>>()?;
    let full: Vec<OpId> = through
        .iter()
        .copied()
        .filter(|&f| {
            data.get_call_specs_index(f).is_some_and(|i| data.get_call_specs(i).final_input_storage() == &list[..])
        })
        .collect();
    let held = Held::new(data);
    let callee = variadic(data, &through);
    let mut inputs = (0..o.num_input()).map(|k| o.get_in(k)).collect::<Option<Vec<_>>>()?;
    for s in missing {
        if !passed(data, &held, &inputs, s, &full, callee) {
            break;
        }
        inputs.push(s.value);
    }
    let taken = inputs.len() - 1;
    if taken == keep {
        return None;
    }
    let idx = data.get_call_specs_index(p.op)?;
    data.op_set_all_input(p.op, &inputs).ok()?;
    data.get_call_specs_mut(idx).set_final_input_storage(list[..taken].to_vec());
    Some(())
}
