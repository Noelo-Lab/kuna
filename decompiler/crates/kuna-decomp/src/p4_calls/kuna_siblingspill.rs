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
//! * it is the first argument, or the callee cannot be variadic ([`may_be_variadic`]).
//!   For `log(ctx,"start"); log(ctx,"%d",x)` both lists are right, and nothing at the
//!   short call tells that `x` is not passed: it can still be in its register, and a
//!   compiler saves any local around a call the way it saves an argument. Every
//!   variadic function has a first argument, so one that is missing is taken. x86-64
//!   System V marks variadic calls; elsewhere every callee may be variadic.
//!
//! What stays undecidable is a pointer cast to functions of different arity.
//!
//! Two calls go through the same pointer when following copies, the guards calls
//! leave on a value, and merges leads both back to one value ([`source`]). Two
//! loads through one address do not qualify: the memory can hold a different
//! function each time. Neither does a pointer in read-only memory: a program
//! built with Control Flow Guard makes all its indirect calls through one, whose
//! function jumps to the real target in `rax`, so the calls share no prototype.

use std::collections::{HashMap, HashSet};

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_heldvalue::{saved_around, Held, Place, MAX_VALUES};
use crate::p4_calls::kuna_spillargtrial::LEVEL_SIBLING;
use crate::p4_calls::kuna_varargretreg::VarargFloats;

/// A register trial [`note`] marked.
struct Spilled {
    storage: (Address, int4),
    value: VarnodeId,
    saved_around: bool,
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
        let around = saved_around(data, op, vn);
        let trial = data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i);
        trial.set_spilled();
        if around {
            trial.set_saved_around();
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
                spilled.push(Spilled { storage: place, value, saved_around: t.is_saved_around() });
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

/// The calls through one pointer.
struct Siblings {
    /// The register list they agree on.
    list: Vec<(Address, int4)>,
    /// For each argument past the target, the values the calls with that whole list
    /// pass.
    given: Vec<HashSet<Place>>,
    variadic: bool,
}

impl Siblings {
    /// `None` when the calls `through` disagree. They agree on the longest list when
    /// every other call recovered the same one or is `pending` and recovered its
    /// leading run.
    fn new(data: &Funcdata, held: &Held, through: &[OpId], pending: &HashSet<OpId>) -> Option<Siblings> {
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
        let agree = lists.iter().all(|(op, l)| *l == longest || (longest.starts_with(l) && pending.contains(op)));
        if !agree || !longest.iter().all(|(a, _)| in_register(a)) {
            return None;
        }
        let mut given = vec![HashSet::new(); longest.len()];
        for o in lists.iter().filter(|(_, l)| *l == longest).filter_map(|(op, _)| data.obank().get(*op)) {
            for (k, places) in given.iter_mut().enumerate() {
                if let Some(v) = o.get_in(k as int4 + 1) {
                    let (head, source) = held.places(data, v);
                    places.extend(source.into_iter().chain([head]));
                }
            }
        }
        Some(Siblings { list: longest.to_vec(), given, variadic: may_be_variadic(data, through) })
    }
}

/// Can the pointer the calls `through` go through hold a variadic function? Only
/// x86-64 System V callers mark such a call, by setting `al`, so for every other
/// convention it can.
fn may_be_variadic(data: &Funcdata, through: &[OpId]) -> bool {
    data.get_arch().vararg_floats != VarargFloats::VectorCount
        || through.iter().any(|op| data.kuna_readarg_vararg_calls().contains(op))
}

/// Does the call with the inputs `inputs`, its target first, pass the marked trial
/// `s` as its next argument?
fn passed(data: &Funcdata, held: &Held, inputs: &[VarnodeId], s: &Spilled, siblings: &Siblings) -> bool {
    let argument = inputs.len() - 1;
    let (head, source) = held.places(data, s.value);
    head != held.head(data, inputs[0])
        && (argument == 0 || !siblings.variadic)
        && (s.saved_around || source.into_iter().chain([head]).any(|p| siblings.given[argument].contains(&p)))
}

/// Add the marked trials the other calls through the same pointer pass.
pub(crate) fn extend_pending(data: &mut Funcdata, pending: &[PendingSpill]) {
    if pending.is_empty() {
        return;
    }
    let mut target_of = HashMap::new();
    let mut through: HashMap<VarnodeId, Vec<OpId>> = HashMap::new();
    for op in (0..data.num_calls()).map(|j| data.get_call_specs(j).get_op()).filter(|&op| through_pointer(data, op)) {
        if let Some(target) = data.obank().get(op).and_then(|o| o.get_in(0)).and_then(|t| source(data, t)) {
            target_of.insert(op, target);
            through.entry(target).or_default().push(op);
        }
    }
    let spilled: HashSet<OpId> = pending.iter().map(|p| p.op).collect();
    let held = Held::new(data);
    let mut known: HashMap<VarnodeId, Option<Siblings>> = HashMap::new();
    for p in pending {
        let Some(target) = target_of.get(&p.op) else { continue };
        let siblings = known.entry(*target).or_insert_with(|| Siblings::new(data, &held, &through[target], &spilled));
        if let Some(siblings) = siblings {
            extend_one(data, &held, p, siblings);
        }
    }
}

fn extend_one(data: &mut Funcdata, held: &Held, p: &PendingSpill, siblings: &Siblings) -> Option<()> {
    let list = &siblings.list;
    let keep = p.recovered.len();
    let o = data.obank().get(p.op)?;
    if o.num_input() as usize != keep + 1 || list.len() <= keep || list[..keep] != p.recovered[..] {
        return None;
    }
    let missing = list[keep..]
        .iter()
        .map(|storage| p.spilled.iter().find(|s| s.storage == *storage && data.vbank().get(s.value).is_some()))
        .collect::<Option<Vec<_>>>()?;
    let mut inputs = (0..o.num_input()).map(|k| o.get_in(k)).collect::<Option<Vec<_>>>()?;
    for s in missing {
        if !passed(data, held, &inputs, s, siblings) {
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
