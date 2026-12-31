//! (kuna) Read what an undeclared callee pops off the balance of its caller's stack.
//!
//! Under a model whose extrapop is unknown (`x86win.cspec`'s `__stdcall`), a call whose callee has no declaration and
//! no readable return leaves only a guess: `StackSolver` takes the callee to pop nothing, or for a call through an
//! import's own slot the bytes the caller wrote in front of it. The first is wrong for a `__stdcall` import called
//! through its thunk (`jmp [slot]`), the second for a `__cdecl` import called from a GCC frame, which stores the
//! arguments and removes nothing afterwards. Both move every stack address the function computes after the call.
//!
//! The caller often proves the answer. A `ret` finds the return address only when the stack pointer is back where it
//! was on entry, and two paths that meet hold the same stack pointer. So the walk follows the stack pointer from the
//! entry over the raw p-code, as a constant plus one unknown for each callee that states no pop, and each `ret` and
//! each join gives an equation. Each is read alone ([`solve`]). Unknowns of one sign that add up to nothing are each
//! nothing, because no callee pops less than its return address. A single unknown at a `ret` is a division, taken only
//! where every path to the `ret` calls that callee: a path past a call that never returns also seems to reach it, and
//! there the bytes pushed for that call, or left for the caller to remove, would become a pop. For the same reason a
//! single unknown at a join is not taken.
//!
//! `push x; call f; ret` is read in two ways: `f` pops `x`, or it takes nothing and the `ret` jumps to `x`. The stack
//! pointer alone does not tell which, so the function keeps its guesses ([`Depths::may_jump`]). They are told apart
//! where the `ret` could only read a slot nobody wrote or a saved register, and where a callee-saved register is loaded
//! back: it comes from its own slot only with the right pop. A slot written through another register than the stack
//! pointer is not seen.
//!
//! The answers count only where they fit the whole function: every equation holds, and the stack pointer never stands
//! above the return address, which a `ret` to a pushed register needs (`push eax; ret`). A callee takes off all bytes
//! passed to it or none ([`takes_all`]). Otherwise the whole function keeps its guesses, because those agree
//! with each other and not with one true pop among them.
//!
//! The proof rests on the pops taken as known. Two false facts need not contradict each other: an import whose name
//! has a declaration that is not its own can move its error to a neighbour's pop.
//!
//! A `ret` that jumps to a constant the function pushed is already a jump here, with or without known targets
//! ([`crate::kuna_pushedjump`]). A tail call or a halt gives no equation, nor does a `ret` after the stack pointer was
//! loaded from a frame pointer (`mov esp,ebp`). In such a function the joins alone can still prove that callees pop
//! nothing.
//!
//! Three shapes can prove a false pop. Code from the middle of a function, listed as a function, does not start with
//! the return address on top of the stack. A path past a call that never returns can join another where a callee on it
//! pops arguments and nothing lowers the stack again, which compilers do: that callee then seems to pop nothing. And a
//! callee-saved register stored after the function gave it another value passes for a save.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId};
use crate::fspec::{effect_type, FuncProto, EXTRAPOP_UNKNOWN};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_calleeprotostack::known_pop;
use crate::p4_calls::kuna_calleepurge::PopEvidence;
use crate::p4_calls::kuna_slotargs::{
    backing, def_in_instruction, stack_slot, stored_before, stored_register, Backing,
};
use crate::p6_variables::kuna_calleepop::{at_address, const_signed, is_imported, MAX_ARG_BYTES, RETURN_ADDRESS_ONLY};

/// Callees without a stated pop in one function, at most: every depth can name each of them, and `depths` keeps a bit
/// for each.
const MAX_UNKNOWN: usize = 64;

/// How far the stack pointer is above its value on entry: a constant, plus the argument bytes each unknown callee
/// pops, times the calls of it on the way. A callee is named by the first call spec that calls it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Depth {
    fixed: i64,
    unknown: BTreeMap<int4, i64>,
}

impl Depth {
    /// Count `times` more calls of `callee`.
    fn call(&mut self, callee: int4, times: i64) {
        let count = self.unknown.entry(callee).or_insert(0);
        *count += times;
        if *count == 0 {
            self.unknown.remove(&callee);
        }
    }

    /// What `self` has above `other`.
    fn minus(&self, other: &Depth) -> Depth {
        let mut rest = self.clone();
        rest.fixed -= other.fixed;
        for (&callee, &times) in &other.unknown {
            rest.call(callee, -times);
        }
        rest
    }

    /// The depth in bytes when each callee pops what `found` gives; `None` when it lacks one.
    fn with(&self, found: &BTreeMap<int4, i64>) -> Option<i64> {
        self.unknown.iter().try_fold(self.fixed, |sum, (callee, times)| Some(sum + times * found.get(callee)?))
    }
}

/// What the code of a function says about the depths it reaches.
#[derive(Default)]
struct Depths {
    /// The stack pointer at each `ret`: zero. True where every path to the `ret` calls all callees it names.
    returns: BTreeSet<(Depth, bool)>,
    /// The difference of two paths where they meet: zero.
    joins: BTreeSet<Depth>,
    /// The stack pointer before each op that lowers it: not above zero.
    lowered: BTreeSet<Depth>,
    /// Those of `returns` whose block last loads a callee-saved register from as far off its save slot as they are off
    /// zero. A function gives the register back, so both are at zero.
    restored: BTreeSet<Depth>,
    /// The slots below the return address, by the constant part of their depth, that hold anything but a save of a
    /// callee-saved register: a `ret` that reads one jumps to a value the function wrote.
    written: BTreeSet<i64>,
}

impl Depths {
    /// Can a `ret` at `depth` be a jump to a value the function wrote, to a callee that pops less than the balance
    /// says? Not where a register comes back from its own slot, or where no slot in reach was written.
    fn may_jump(&self, depth: &Depth) -> bool {
        !self.restored.contains(depth) && self.written.iter().any(|slot| (depth.fixed..0).contains(slot))
    }
}

/// The argument bytes each callee pops, by the module's rules; `None` when `depths` leaves one open or shows an answer
/// false.
fn solve(depths: &Depths) -> Option<BTreeMap<int4, i64>> {
    let mut found: BTreeMap<int4, i64> = BTreeMap::new();
    let joins = depths.joins.iter().map(|depth| (depth, false));
    let equations: Vec<_> = depths.returns.iter().map(|(depth, called)| (depth, *called)).chain(joins).collect();
    for &(depth @ Depth { fixed, unknown }, called) in &equations {
        let one_sign = unknown.values().all(|&n| n > 0) || unknown.values().all(|&n| n < 0);
        if *fixed == 0 && one_sign {
            found.extend(unknown.keys().map(|&callee| (callee, 0)));
        } else if let (true, 1, Some((&callee, times))) = (called, unknown.len(), unknown.first_key_value()) {
            if depths.may_jump(depth) {
                return None;
            }
            found.insert(callee, -fixed / times);
        }
    }
    let possible = found.values().all(|pop| pop % 4 == 0 && (0..=i64::from(MAX_ARG_BYTES)).contains(pop));
    let holds = equations.iter().all(|(depth, _)| depth.with(&found) == Some(0))
        && depths.lowered.iter().all(|depth| depth.with(&found).is_some_and(|at| at <= 0));
    (possible && holds).then_some(found)
}

/// What a call does to the stack pointer, its return address included.
enum Effect {
    Pops(int4),
    /// Unknown, the same for every call of this callee.
    Unknown(int4),
    /// The callee moves its caller's stack (`_chkstk`).
    Moves,
}

/// The function call spec `i` calls, when its address is known: a direct callee, or the import whose slot the call
/// reads.
fn callee(data: &Funcdata, i: int4) -> Option<Address> {
    let fc = data.get_call_specs(i);
    if !fc.get_entry_address().is_invalid() {
        return Some(fc.get_entry_address().clone());
    }
    match super::coreaction_protos::indirect_target_slot(data, fc.get_op())? {
        (slot, _, true) if is_imported(data, &slot) => Some(slot),
        _ => None,
    }
}

/// The [`Effect`] of every call, by call spec.
fn effects(data: &Funcdata) -> Vec<Effect> {
    let mut first: BTreeMap<Address, int4> = BTreeMap::new();
    (0..data.num_calls())
        .map(|i| {
            if data.get_call_specs(i).callee_moves_stack() {
                return Effect::Moves;
            }
            match (known_pop(data, i), callee(data, i)) {
                (Some(pop), _) => Effect::Pops(pop),
                (None, Some(at)) => Effect::Unknown(*first.entry(at).or_insert(i)),
                (None, None) => Effect::Unknown(i),
            }
        })
        .collect()
}

/// Where the op `id` leaves the stack pointer that it finds at `depth`; `None` when that is no known distance from its
/// value on entry (a frame pointer's value, a run-time amount).
fn after(data: &Funcdata, spacebase: &Address, effects: &[Effect], id: OpId, mut depth: Depth) -> Option<Depth> {
    let op = data.obank().get(id)?;
    if let Some(i) = op.is_call().then(|| data.get_call_specs_index(id)).flatten() {
        match effects[i as usize] {
            Effect::Pops(pop) => depth.fixed += i64::from(pop),
            Effect::Unknown(callee) => {
                depth.fixed += i64::from(RETURN_ADDRESS_ONLY);
                depth.call(callee, 1);
            }
            Effect::Moves => return None,
        }
        return Some(depth);
    }
    if !at_address(data, op.get_out(), spacebase) {
        return Some(depth);
    }
    let from_sp = |slot| at_address(data, op.get_in(slot), spacebase);
    depth.fixed += match op.code() {
        OpCode::CPUI_INT_ADD if from_sp(0) => i64::from(const_signed(data, op.get_in(1))?),
        OpCode::CPUI_INT_ADD if from_sp(1) => i64::from(const_signed(data, op.get_in(0))?),
        OpCode::CPUI_INT_SUB if from_sp(0) => -i64::from(const_signed(data, op.get_in(1))?),
        _ => return None,
    };
    Some(depth)
}

/// The callee-saved register the op `id` writes with a value its instruction loads through the stack pointer, and
/// where from ([`stack_slot`]).
fn restored(data: &Funcdata, spacebase: &Address, id: OpId) -> Option<(Address, i64)> {
    let op = data.obank().get(id)?;
    let load = if op.code() == OpCode::CPUI_COPY { def_in_instruction(data, id, op.get_in(0)?)? } else { id };
    let out = data.vbank().get(op.get_out()?)?;
    let loads = data.obank().get(load)?.code() == OpCode::CPUI_LOAD && is_saved(data, out.get_addr(), out.get_size());
    Some((out.get_addr().clone(), stack_slot(data, spacebase, load)?)).filter(|_| loads)
}

/// Must a function give the register at `at` back to its caller as it was? The default model says so, because `data`
/// may not have its own yet.
fn is_saved(data: &Funcdata, at: &Address, size: int4) -> bool {
    data.get_arch().default_fp().is_some_and(|model| model.has_effect(at, size) == effect_type::UNAFFECTED)
}

/// Walk the function once, each block with the depth of the first path into it. `None` where that depth is known on one
/// path into a block and not on another: then no equation says that the two agree.
fn depths(data: &Funcdata, effects: &[Effect]) -> Option<Depths> {
    let stack = data.get_arch().manage().get_stack_space()?;
    let sp = stack.get_spacebase(0).ok()?;
    let spacebase = Address::new(sp.space.clone()?, sp.offset);
    let graph = data.bblocks_ref();
    let start = graph.get_start_block(data.bblocks_root_pub()).ok()?;
    let unknown = effects.iter().zip(0..).filter(|(effect, i)| matches!(effect, Effect::Unknown(first) if first == i));
    let bits: BTreeMap<int4, u64> = unknown.zip(0..MAX_UNKNOWN).map(|((_, callee), bit)| (callee, 1 << bit)).collect();
    // The unknown callees that every path to the end of a block calls. The walk passes a block's dominators before it.
    let mut called: HashMap<BlockId, u64> = HashMap::new();
    let mut entered: HashMap<BlockId, Option<Depth>> = HashMap::from([(start, Some(Depth::default()))]);
    let mut work = vec![start];
    let mut depths = Depths::default();
    // Where each callee-saved register was stored first: its save, unless the function wrote it before.
    let mut saves: BTreeMap<Address, Depth> = BTreeMap::new();
    while let Some(block) = work.pop() {
        let mut depth = entered[&block].clone();
        let mut calls = graph.block(block).get_immed_dom().and_then(|dom| called.get(&dom).copied()).unwrap_or(0);
        // The instruction the ops belong to, and the constant part of the depth it starts at.
        let mut insn: Option<(&Address, i64)> = None;
        // How far off its save slot each callee-saved register was loaded from last.
        let mut loaded: BTreeMap<Address, Depth> = BTreeMap::new();
        for id in data.bb_ops(block) {
            if crate::decompile_drive::budget_probe() {
                return None;
            }
            let (Some(op), Some(here)) = (data.obank().get(id), depth.take()) else { break };
            let begun = match insn {
                Some((at, begun)) if at == op.get_addr() => begun,
                _ => here.fixed,
            };
            insn = Some((op.get_addr(), begun));
            // A `ret` pops its return address first; the RETURN of a tail call or of a halt reads a constant.
            let target = op.get_in(0).and_then(|v| data.vbank().get(v));
            if op.code() == OpCode::CPUI_RETURN && here.fixed != begun && target.is_some_and(|v| !v.is_constant()) {
                let all = here.unknown.keys().all(|callee| calls & bits[callee] != 0);
                let at = Depth { fixed: begun, unknown: here.unknown.clone() };
                depths.restored.extend(loaded.values().find(|&off| *off == at).cloned());
                depths.returns.insert((at, all));
            }
            if let (OpCode::CPUI_STORE, Some(slot)) = (op.code(), stack_slot(data, &spacebase, id)) {
                let at = Depth { fixed: here.fixed + slot, unknown: here.unknown.clone() };
                let register = op.get_in(2).and_then(|value| stored_register(data, id, value));
                match register.filter(|(reg, size)| is_saved(data, reg, *size) && !saves.contains_key(reg)) {
                    Some((reg, _)) => _ = saves.insert(reg, at),
                    None => _ = depths.written.insert(at.fixed),
                }
            } else if let Some((reg, slot)) = restored(data, &spacebase, id) {
                let at = Depth { fixed: begun + slot, unknown: here.unknown.clone() };
                loaded.extend(saves.get(&reg).map(|save| (reg, at.minus(save))));
            }
            let call = op.is_call().then(|| data.get_call_specs_index(id)).flatten();
            if let Some(Effect::Unknown(callee)) = call.map(|i| &effects[i as usize]) {
                calls |= bits[callee];
            }
            depth = after(data, &spacebase, effects, id, here.clone());
            if depth.as_ref().is_some_and(|next| next.fixed < here.fixed) {
                depths.lowered.insert(here);
            }
        }
        called.insert(block, calls);
        for next in (0..graph.block(block).size_out()).map(|i| graph.block(block).get_out(i)) {
            let Some(seen) = entered.get(&next) else {
                entered.insert(next, depth.clone());
                work.push(next);
                continue;
            };
            match (seen, &depth) {
                (Some(seen), Some(here)) if seen != here => _ = depths.joins.insert(here.minus(seen)),
                (Some(_), None) | (None, Some(_)) => return None,
                _ => {}
            }
        }
    }
    Some(depths)
}

/// The extrapop the caller's balance proves for the calls without a [`known_pop`], by call spec; `None` where the rule
/// does not apply, or the balance leaves a pop open or shows a known one false. One that pops arguments is listed only
/// for a callee with a known address.
fn proven_pops(data: &Funcdata) -> Option<BTreeMap<int4, int4>> {
    if !applies(data) {
        return None;
    }
    let effects = effects(data);
    let unknown = effects.iter().zip(0..).filter(|(e, i)| matches!(e, Effect::Unknown(first) if first == i)).count();
    if unknown > MAX_UNKNOWN {
        return None;
    }
    let found = solve(&depths(data, &effects)?)?;
    let proven = effects.iter().zip(0..).filter_map(|(effect, i)| {
        let Effect::Unknown(first) = effect else { return None };
        let pop = *found.get(first)?;
        (pop == 0 || callee(data, i).is_some()).then_some((i, RETURN_ADDRESS_ONLY + pop as int4))
    });
    Some(proven.collect())
}

/// The bytes above its return address that the caller wrote for call spec `i`, without a gap: the pushed ones where the
/// first was pushed, since what lies above a push run belongs to the frame. And whether they were pushed. `None` where
/// the walk back cannot follow the stack pointer. It stops at the first block with two ways in, as a `cmov` makes one,
/// so more can be stored before that ([`stored_before`]).
fn passed(data: &Funcdata, i: int4) -> Option<(int4, bool)> {
    let fc = data.get_call_specs(i);
    let Backing::Walked { written, pushed, .. } = backing(data, fc.get_op(), fc.proto()) else { return None };
    let by_push = pushed.first() == Some(&true);
    let run = written.iter().zip(&pushed).take_while(|&(&written, &pushed)| written && (pushed || !by_push));
    Some((run.count() as int4, by_push))
}

/// Does the undeclared callee of call spec `i`, with every pop stated, take off all that was passed to it, or nothing?
/// One that pops only some of its arguments (a hidden result pointer, a nested Delphi routine) would lose the others:
/// a stated pop bounds what the call is given. So its pop must be what the caller wrote for it, and no less than its
/// code reads or its caller removes afterwards.
fn takes_all(data: &Funcdata, i: int4) -> bool {
    let fc = data.get_call_specs(i);
    let bytes = fc.get_extra_pop() - RETURN_ADDRESS_ONLY;
    fc.proto().is_input_locked()
        || fc.proto().is_no_return()
        || bytes == 0
        || (fc.caller_cleanup() == 0
            && fc.callee_stack_arg_bytes().is_none_or(|args| args.bound as int4 <= bytes)
            && passed(data, i).is_some_and(|(passed, by_push)| {
                passed == bytes && (by_push || stored_before(data, fc.get_op(), i64::from(bytes)) == Some(false))
            }))
}

/// Would the solver's guess for call spec `i` miss its proven `pop`? It takes a direct callee to pop nothing, and an
/// import called through its own slot to pop what the caller wrote for it. That guess is right about a callee that pops
/// nothing only where the caller then removes just those bytes: `add esp` of more can be the end of its frame.
fn guessed_wrong(data: &Funcdata, i: int4, pop: int4) -> bool {
    match callee(data, i) {
        Some(at) if is_imported(data, &at) => {
            let removed = data.get_call_specs(i).callind_cleanup() as int4;
            pop == RETURN_ADDRESS_ONLY && passed(data, i).is_some_and(|(bytes, _)| bytes >= 4 && bytes != removed)
        }
        Some(_) => pop > RETURN_ADDRESS_ONLY,
        None => false,
    }
}

/// State `proven` and what the callees' own code says on the calls without a stated pop, where that leaves no pop in
/// the function open, none false, and no callee without an argument passed to it ([`takes_all`]); whether it did.
fn state(data: &mut Funcdata, proven: &BTreeMap<int4, int4>) -> bool {
    let mut stated = Vec::new();
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        if fc.proto().is_no_return() {
            continue;
        }
        let Some(pop) = known_pop(data, i).or_else(|| proven.get(&i).copied()) else { return false };
        match fc.get_extra_pop() {
            EXTRAPOP_UNKNOWN => stated.push((i, pop)),
            ep if ep != pop => return false,
            _ => {}
        }
    }
    for &(i, pop) in &stated {
        data.get_call_specs_mut(i).proto_mut().set_extra_pop(pop);
    }
    // Only now can the walk back from a call pass the calls before it.
    let whole = (0..data.num_calls()).all(|i| takes_all(data, i));
    if !whole {
        for (i, _) in stated {
            data.get_call_specs_mut(i).proto_mut().set_extra_pop(EXTRAPOP_UNKNOWN);
        }
    }
    whole
}

/// Is `data` an x86-32 function whose default model leaves a call's pop unknown, without a declared callee that takes
/// a stack parameter of more than 4 bytes? A `double` covers two of the slots an undeclared callee's arguments are read
/// from one by one, so with every pop right that callee loses an argument the guesses keep.
fn applies(data: &Funcdata) -> bool {
    let arch = data.get_arch();
    let wide = |fp: &FuncProto| {
        (0..fp.num_params()).filter_map(|i| fp.get_param(i)).any(|p| {
            let space = p.get_address().get_space().map(|s| s.get_type());
            space == Some(spacetype::IPTR_SPACEBASE) && p.get_size() > 4
        })
    };
    arch.x86_32_slots
        && arch.default_fp().map(|m| m.get_extra_pop()) == Some(EXTRAPOP_UNKNOWN)
        && !(0..data.num_calls()).map(|i| data.get_call_specs(i).proto()).any(|fp| fp.is_input_locked() && wide(fp))
}

/// State every pop in the function that its prototypes leave unknown, when the callees' code and the caller's balance
/// prove them all; whether they did.
pub fn state_every_pop(data: &mut Funcdata) -> bool {
    proven_pops(data).is_some_and(|proven| state(data, &proven))
}

/// [`state_every_pop`], only in a function with a proven pop where the solver would guess one wrong. It takes a pop that
/// the callee's own code states only in a function where nothing is left open, so that one is a guess here too.
pub fn correct_guesses(data: &mut Funcdata) {
    let Some(proven) = proven_pops(data).filter(|proven| !proven.is_empty()) else { return };
    let guessed = |i: int4| {
        let fc = data.get_call_specs(i);
        let own = || PopEvidence::of_call(fc).extra_pop().filter(|_| fc.get_extra_pop() == EXTRAPOP_UNKNOWN);
        proven.get(&i).copied().or_else(own)
    };
    if (0..data.num_calls()).any(|i| guessed(i).is_some_and(|pop| guessed_wrong(data, i, pop))) {
        state(data, &proven);
    }
}

#[cfg(test)]
mod tests;
