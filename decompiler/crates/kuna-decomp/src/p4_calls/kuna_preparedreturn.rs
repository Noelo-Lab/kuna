//! (kuna) A value prepared for the return is no argument of a callee that
//! takes none.
//!
//! # The symptom
//!
//! Where the first argument register is also the return register, a compiler
//! places the return value before a branch whose other arm calls. GCC's PPC32
//! stack-protector epilogue is the common case:
//!
//! ```text
//!   add   r3,r3,r9               ; the return value
//!   bne   fail                   ; the canary differs
//!   ...
//!   blr
//! fail:
//!   bl    __stack_chk_fail_local ; hidden, defined in the image
//! ```
//!
//! kuna printed `__stack_chk_fail_local(v3);`, and where the handler followed
//! the function it took the return value away from it: `void twice(..)` ending
//! in `__stack_chk_fail_local(v3 + v4); // tail-call`.
//!
//! # Why the call gets the argument
//!
//! `Funcdata::onlyOpUse` (`funcdata_varnode.cc:1851`) scores the register trial
//! from the caller's data flow. While return recovery is under way it steps
//! over the RETURN that also reads the value, so the value reaches the CALL and
//! nothing else, and the trial is active. On the caller's side that is all
//! there is to see: a value the function wrote, live in an argument register at
//! a call.
//!
//! # The evidence
//!
//! Both of these, and the upstream answer stands without either:
//!
//! 1. **The callee takes no general-purpose argument register** ([`seed`]). Its
//!    body is in the image and the bounded entry decode
//!    [`crate::p4_calls::kuna_calleedeadarg`] takes for every direct call shows
//!    no path reading one before writing it. A path that hands a register on
//!    unwritten to a direct call counts only where the target takes none
//!    either and nothing can come back in the register: the target is an
//!    external function declared without parameters, does not return, or
//!    writes the register on every path. Asking this of
//!    every argument register, not only the trial's, is what keeps the rule off
//!    a callee that ignores its first parameter and reads its second: scoring
//!    the first unused would end the positional list before the second. Only
//!    trials in those registers are decided: a floating-point register is its
//!    own return register too, and the callee was not asked about it.
//! 2. **The value is what the function returns on a path the call is not on**
//!    ([`returned_elsewhere`]). The function wrote it, and through copies,
//!    extensions and merges it is the data input of a normal RETURN whose block
//!    the call's block does not reach. A merge of such values counts too
//!    ([`prepared`]): several checks share one failing arm.
//!
//! A callee that leaves a register alone hands the caller's value back, so a
//! caller that reads the register after the call is using an identity function
//! ([`may_come_back`]). Nothing is decided at such a call, for any of its
//! registers.
//!
//! Always on: the argument it removes contradicts the callee's own body.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead;
use crate::p4_calls::kuna_exclusivearguse::reaches;

/// How many values [`returned_elsewhere`] follows from the trial's.
const MAX_LINKS: usize = 24;

/// How many merges [`prepared`] looks through, and how many values in all.
const MAX_MERGE_DEPTH: u32 = 3;
const MAX_MERGED: u32 = 16;

/// How many copies, joins and pieces [`unread`] follows a value through.
const MAX_UNREAD_DEPTH: u32 = 4;

/// Record, for every direct call of `data` to a body in the image, whether
/// that body's call tree takes no general-purpose argument register of the
/// call's convention.
pub fn seed(arch: &mut Architecture, data: &mut Funcdata) {
    let mut none: Vec<(int4, u64)> = Vec::new();
    let mut asked: Vec<(int4, u64)> = Vec::new();
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        let entry = fc.get_entry_address();
        if entry.is_invalid() || fc.plt_stub().is_some() || fc.proto().has_effect_override() || fc.proto().is_input_locked() {
            continue;
        }
        let Some(key) = entry.get_space().map(|sp| (sp.get_index(), entry.get_offset())) else { continue };
        if asked.contains(&key) {
            continue;
        }
        asked.push(key);
        let regs = argument_registers(data, fc);
        if regs.is_empty() || !data.kuna_callee_entry_dead(entry).is_some_and(|own| own.answers()) {
            continue;
        }
        let entry = entry.clone();
        let idx = regs[0].0.get_space().map_or(-1, |sp| sp.get_index());
        let mut image = Image { arch: &mut *arch, idx };
        if regs.iter().all(|(a, size)| tree_takes_none(&mut image, &entry, a, *size, 0, &mut Vec::new())) {
            none.push(key);
        }
    }
    for key in none {
        data.kuna_set_callee_takes_none(key);
    }
}

/// What [`tree_takes_none`] learns of one direct-call target.
enum Node {
    /// A source declaration gives it no parameter, and nothing of its
    /// caller's comes back from it: it has no body to read, its body only
    /// jumps on as an import's stub does, or it is known not to return.
    External,
    /// Its body, as the bounded entry decode read it.
    Body(Rc<CalleeEntryDead>),
    /// Neither.
    Unknown,
}

/// Where [`tree_takes_none`] reads its targets from.
trait Targets {
    fn node(&mut self, entry: &Address) -> Node;
    /// Is the function at `entry` known not to return?
    fn no_return(&mut self, entry: &Address) -> bool;
}

/// The image's bodies through the cached probe, its declarations and its
/// no-return facts.
struct Image<'a> {
    arch: &'a mut Architecture,
    idx: int4,
}

impl Targets for Image<'_> {
    fn node(&mut self, entry: &Address) -> Node {
        let probe = crate::p4_calls::kuna_calleedeadarg::probe_cached(self.arch, entry, self.idx);
        let declared = declares_no_parameter(self.arch, entry);
        classify(probe, declared, || self.no_return(entry))
    }

    fn no_return(&mut self, entry: &Address) -> bool {
        crate::p4_calls::kuna_calleenoreturn::is_no_return(self.arch, entry)
    }
}

/// What the probe of a target, its declaration and its no-return fact make of
/// it. A declaration without parameters answers only for a target nothing of
/// the caller's comes back from: one with no body, a stub, or one that does not
/// return. A declared body the walk could not finish is unknown, since what
/// follows a call to it may read a register it left alone.
fn classify(probe: Option<Rc<CalleeEntryDead>>, declared: bool, no_return: impl FnOnce() -> bool) -> Node {
    let stub = probe.as_ref().map_or(true, |d| d.answers() && d.only_jumps());
    match probe {
        _ if declared && (stub || no_return()) => Node::External,
        Some(dead) if dead.answers() => Node::Body(dead),
        _ => Node::Unknown,
    }
}

/// Does the body at `entry` never take the register `[reg, reg+size)`: no path
/// reads it before writing it or leaves with it unwritten for code the walk
/// does not read? A body that only returns takes nothing.
///
/// The walk ends each path at the body's first call, so a register handed to
/// that call unwritten may still be read after it: with `-fipa-ra` GCC keeps a
/// value in an argument register across a call to a local function it knows
/// leaves the register alone (`bl z0; ...; str r0,[r3]`). Such a path counts
/// only where nothing can come back in the register ([`settles`]) and the
/// target takes none of it in turn. Bounded as
/// [`crate::p4_calls::kuna_callkeep`]'s trees are; a body already on the way
/// answers no.
fn tree_takes_none(
    targets: &mut dyn Targets,
    entry: &Address,
    reg: &Address,
    size: int4,
    depth: u32,
    seen: &mut Vec<(int4, u64)>,
) -> bool {
    let Some(key) = entry.get_space().map(|sp| (sp.get_index(), entry.get_offset())) else { return false };
    let dead = match targets.node(entry) {
        Node::External => return true,
        Node::Body(dead) => dead,
        Node::Unknown => return false,
    };
    if seen.contains(&key) || seen.len() >= crate::p4_calls::kuna_callkeep::MAX_TREE_BODIES {
        return false;
    }
    seen.push(key);
    if dead.returns_untouched(reg, size) {
        return true;
    }
    let Some(handed) = dead.never_takes_but_handed(reg, size) else { return false };
    if !handed.is_empty() && depth >= crate::p4_calls::kuna_callkeep::MAX_TREE_DEPTH {
        return false;
    }
    handed.iter().all(|t| settles(targets, t, reg, size) && tree_takes_none(targets, t, reg, size, depth + 1, seen))
}

/// Can the caller of the target at `entry` not read its own incoming
/// `[reg, reg+size)` after the call? An external function may clobber every
/// argument register, so the compiler cannot keep a value there; a function
/// that does not return leaves nothing to run; a body that writes the register
/// on every path hands back its own value.
fn settles(targets: &mut dyn Targets, entry: &Address, reg: &Address, size: int4) -> bool {
    match targets.node(entry) {
        Node::External => true,
        Node::Body(dead) => dead.proves_dead(reg, size) || targets.no_return(entry),
        Node::Unknown => false,
    }
}

/// Does a source declaration give the function at `entry` no parameter at
/// all? A variadic one says nothing about the registers past its named
/// parameters, and a recovered list is parked as variadic.
fn declares_no_parameter(arch: &Architecture, entry: &Address) -> bool {
    arch.symboltab
        .function_proto_pieces_across_scopes(entry)
        .is_some_and(|p| p.first_var_arg_slot < 0 && p.intypes.is_empty())
}

/// Is the register trial `[addr, addr+size)` at input `slot` of the call
/// `call_idx` a value prepared for this function's return, at a callee that
/// takes no argument register?
///
/// Nothing is decided at a call some register trial of which may come back to
/// the caller ([`may_come_back`]): the caller's own scoring of that register can
/// rest on the trials around it, and taking one of those away would take the
/// identity function's argument with it.
pub fn trial_is_prepared_return(data: &Funcdata, call_idx: int4, slot: int4, addr: &Address, size: int4) -> bool {
    let fc = data.get_call_specs(call_idx);
    let entry = fc.get_entry_address();
    let Some(key) = entry.get_space().map(|e| (e.get_index(), entry.get_offset())) else { return false };
    if entry.is_invalid() || !data.kuna_callee_takes_none(&key) {
        return false;
    }
    let asked = argument_registers(data, fc);
    if !held_by(&asked, addr, size) {
        return false;
    }
    let call = fc.get_op();
    let Some(vn) = data.obank().get(call).and_then(|o| o.get_in(slot)) else { return false };
    if !data.vbank().get(vn).is_some_and(|v| v.is_written()) || !prepared(data, vn, call, 0, &mut 0) {
        return false;
    }
    let active = fc.active_input();
    !(0..active.get_num_trials()).any(|i| {
        let t = active.get_trial(i);
        held_by(&asked, t.get_address(), t.get_size())
            && may_come_back(data, entry, call, t.get_slot(), t.get_address(), t.get_size())
    })
}

/// The general-purpose argument registers of the convention the call `fc` is
/// read under: the ones [`seed`] asked the callee about.
fn argument_registers(data: &Funcdata, fc: &crate::fspec::FuncCallSpecs) -> Vec<(Address, int4)> {
    crate::kuna_rustabi::call_model(fc.proto())
        .or_else(|| data.get_arch().eval_fp_current().map(|m| m.as_ref()))
        .map(crate::p4_calls::kuna_passthrough::general_arg_registers)
        .unwrap_or_default()
}

/// Does `[addr, addr+size)` lie inside one of `regs`? A floating-point or
/// vector register is none of them, and the callee was not asked about it.
fn held_by(regs: &[(Address, int4)], addr: &Address, size: int4) -> bool {
    let Some(space) = addr.get_space() else { return false };
    // In the space's own arithmetic: a constant's range holds no byte, and one
    // at the top of a 64-bit space does not pass `u64::MAX`.
    regs.iter().any(|(r, rsize)| {
        r.get_space().is_some_and(|s| s.get_index() == space.get_index())
            && space.range_contains(r.get_offset(), (*rsize).max(0) as u64, addr.get_offset(), size.max(0) as u64)
    })
}

/// May the caller read, after the call `call`, the value it wrote to the
/// register trial `[addr, addr+size)` at input `slot`? Not where the callee
/// writes the register on every path, and not where nothing reads it after the
/// call ([`result_unused`]).
fn may_come_back(data: &Funcdata, entry: &Address, call: OpId, slot: int4, addr: &Address, size: int4) -> bool {
    if data.kuna_callee_entry_dead(entry).is_some_and(|d| d.proves_dead(addr, size)) {
        return false;
    }
    let Some(vn) = data.obank().get(call).and_then(|o| o.get_in(slot)) else { return true };
    data.vbank().get(vn).is_some_and(|v| v.is_written()) && !result_unused(data, vn, call, addr, size)
}

/// Is `vn` a value prepared for the return ([`returned_elsewhere`]), or a merge
/// of such values? Compilers share one failing arm between several checks, each
/// reached with its own return value in the register.
fn prepared(data: &Funcdata, vn: VarnodeId, call: OpId, depth: u32, seen: &mut u32) -> bool {
    *seen += 1;
    if *seen > MAX_MERGED {
        return false;
    }
    if returned_elsewhere(data, vn, call) {
        return true;
    }
    let Some(def) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else { return false };
    depth < MAX_MERGE_DEPTH
        && def.code() == OpCode::CPUI_MULTIEQUAL
        && (0..def.num_input()).all(|k| def.get_in(k).is_some_and(|i| prepared(data, i, call, depth + 1, seen)))
}

/// Is `vn`, read by the call `call`, also the data input of a normal RETURN on
/// a path the call is not on? The value, and the one it copies, extends or is
/// the low piece of ([`passed_from`]), is followed through copies, extensions,
/// low pieces, joins it is the low part of and merges. It has left the call's
/// paths where the RETURN's block, or the predecessor a merge takes it from, is
/// not the call's block and is not reached from it; the merge itself must not
/// lead to the call. A copy from another register on the way back from `vn`
/// must run on the returning path too: one made on the calling arm placed the
/// value for the call.
fn returned_elsewhere(data: &Funcdata, vn: VarnodeId, call: OpId) -> bool {
    let Some(cb) = data.obank().get(call).and_then(|o| o.get_parent()) else { return false };
    let off_path = |b| b != cb && !reaches(data, cb, b);
    let mut copied_in: Vec<BlockId> = Vec::new();
    let mut work: Vec<(VarnodeId, bool, usize)> = vec![(vn, false, 0)];
    let mut src = vn;
    while let Some((from, at)) = passed_from(data, src).filter(|(w, _)| work.len() < MAX_LINKS && !work.iter().any(|(x, ..)| x == w)) {
        copied_in.extend(at);
        work.push((from, false, copied_in.len()));
        src = from;
    }
    let runs_before = |need: usize, b| copied_in[..need].iter().all(|&c| c == b || reaches(data, c, b));
    let mut i = 0;
    while i < work.len() && work.len() <= MAX_LINKS {
        let (v, split, need) = work[i];
        i += 1;
        let readers: Vec<OpId> = data.vbank().get(v).map(|x| x.descend_iter().collect()).unwrap_or_default();
        for r in readers {
            let Some(o) = data.obank().get(r) else { continue };
            let Some(bl) = o.get_parent() else { continue };
            let next = match o.code() {
                OpCode::CPUI_RETURN => {
                    if o.get_slot(v) > 0 && o.get_halt_type() == 0 && (split || (off_path(bl) && runs_before(need, bl))) {
                        return true;
                    }
                    continue;
                }
                OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => split,
                OpCode::CPUI_SUBPIECE
                    if o.get_in(1).and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant() && c.get_offset() == 0) =>
                {
                    split
                }
                OpCode::CPUI_PIECE if o.get_in(1) == Some(v) => split,
                OpCode::CPUI_MULTIEQUAL => {
                    let b = data.bblocks_ref().block(bl);
                    let ahead = bl == cb || reaches(data, bl, cb);
                    let taken = !ahead
                        && (0..o.num_input()).any(|k| {
                            o.get_in(k) == Some(v) && k < b.size_in() && off_path(b.get_in(k)) && runs_before(need, b.get_in(k))
                        });
                    if !split && !taken {
                        continue;
                    }
                    true
                }
                _ => continue,
            };
            if let Some(out) = o.get_out().filter(|out| !work.iter().any(|(w, ..)| w == out)) {
                work.push((out, next, need));
            }
        }
    }
    false
}

/// Does nothing read the value `vn`? A copy, an extension, a piece or a join
/// of it passes it on and is no read while nothing reads that in turn: on a
/// target whose registers are wider than its words, heritage joins the word a
/// call leaves with the half above it whether or not anything uses the whole.
fn unread(data: &Funcdata, vn: &crate::varnode::Varnode, depth: u32) -> bool {
    vn.descend_iter().all(|r| {
        let Some(o) = data.obank().get(r) else { return false };
        let passes = matches!(
            o.code(),
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_PIECE | OpCode::CPUI_SUBPIECE
        );
        passes && depth < MAX_UNREAD_DEPTH && o.get_out().and_then(|v| data.vbank().get(v)).is_some_and(|v| unread(data, v, depth + 1))
    })
}

/// The value `vn` copies, extends or is the low piece of, and the block of a
/// copy or extension that moved it from other storage. A copy within one
/// register is bookkeeping, and a truncation is how a target whose registers
/// are wider than its words hands a word to a call; neither places a value.
fn passed_from(data: &Funcdata, vn: VarnodeId) -> Option<(VarnodeId, Option<BlockId>)> {
    let out = data.vbank().get(vn)?;
    let def = data.obank().get(out.get_def()?)?;
    let low = |c: VarnodeId| data.vbank().get(c).is_some_and(|c| c.is_constant() && c.get_offset() == 0);
    match def.code() {
        OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT => {
            let from = def.get_in(0)?;
            let moved = data.vbank().get(from).is_some_and(|f| !f.intersects_range(out.get_addr(), out.get_size()));
            Some((from, moved.then(|| def.get_parent()).flatten()))
        }
        OpCode::CPUI_SUBPIECE if def.get_in(1).is_some_and(low) => Some((def.get_in(0)?, None)),
        _ => None,
    }
}

/// Does nothing read `[addr, addr+size)` after the call `call`, which `vn`
/// reached it in? Where the call's INDIRECT ops stand for what it leaves there,
/// none may be read ([`unread`]). Where the call is modelled as leaving the register
/// alone, `vn` itself goes on, and every other reader of it must be off the
/// call's paths or ahead of the call in its block.
fn result_unused(data: &Funcdata, vn: VarnodeId, call: OpId, addr: &Address, size: int4) -> bool {
    let Some((at, cb)) = data.obank().get(call).and_then(|c| Some((c.get_addr().clone(), c.get_parent()?))) else { return false };
    let mut covered = false;
    if let Some(out) = data.obank().get(call).and_then(|c| c.get_out()).and_then(|v| data.vbank().get(v)).filter(|v| v.intersects_range(addr, size)) {
        if !unread(data, out, 0) {
            return false;
        }
        covered = true;
    }
    for (_, id) in data.obank().iter_at(&at) {
        let Some(o) = data.obank().get(id).filter(|o| o.code() == OpCode::CPUI_INDIRECT) else { continue };
        let guards = o
            .get_in(1)
            .and_then(|i| data.vbank().get(i))
            .filter(|i| i.get_space().get_type() == spacetype::IPTR_IOP)
            .is_some_and(|i| OpId::from(slotmap::KeyData::from_ffi(i.get_offset())) == call);
        let Some(out) = o.get_out().and_then(|v| data.vbank().get(v)).filter(|v| guards && v.intersects_range(addr, size)) else {
            continue;
        };
        if !unread(data, out, 0) {
            return false;
        }
        covered = true;
    }
    if covered {
        return true;
    }
    let off_path = |b| b != cb && !reaches(data, cb, b);
    let Some(at_call) = data.obank().get(call).map(|c| c.get_seq_num().get_order()) else { return false };
    let looped = reaches(data, cb, cb);
    let readers: Vec<OpId> = data.vbank().get(vn).map(|x| x.descend_iter().collect()).unwrap_or_default();
    readers.into_iter().filter(|&r| r != call).all(|r| {
        let Some((o, bl)) = data.obank().get(r).and_then(|o| Some((o, o.get_parent()?))) else { return false };
        if o.code() != OpCode::CPUI_MULTIEQUAL {
            return off_path(bl) || (bl == cb && !looped && o.get_seq_num().get_order() < at_call);
        }
        let b = data.bblocks_ref().block(bl);
        (0..o.num_input()).all(|k| o.get_in(k) != Some(vn) || (k < b.size_in() && off_path(b.get_in(k))))
    })
}

#[cfg(test)]
#[path = "kuna_preparedreturn/tests.rs"]
mod tests;
