//! (kuna) The declaration a call through an import slot takes before heritage.
//!
//! x86's `call [slot]` reads its target into a temporary its own instruction
//! fills from the slot, so `ActionDefaultParams` finds the slot through that
//! instruction's load and gives the call the pieces a library table parked
//! there (`win32sigs`, the libc tables). Two limits keep that declaration to
//! what the caller's own code shows.
//!
//! * Only the parameters are locked ([`input_only`]). The result stays the one
//!   the caller's use recovers, as it was before the declaration reached the
//!   call: a locked result would make a function that returns `al` beside an
//!   import's pointer in the rest of `rax` return all of `rax`, and a 4-byte one
//!   would leave the upper half of a returned `rax` an unwritten register. A
//!   declared pointer result is still the type of a recovered result of its
//!   width ([`declared_result_type`]), as a vote, so `LoadLibraryW(a0)` needs
//!   no cast to the `void *` its uses give the handle. An ELF code import's
//!   GOT slot takes the whole declaration, as a call to its PLT stub does.
//! * Every declared stack parameter has to be a slot the caller wrote for this
//!   call ([`backed`]). The walk runs back from the call over the raw p-code,
//!   through blocks entered from one predecessor, tracking the stack pointer:
//!   a push or a store through the stack pointer writes a slot, a call whose
//!   pop is stated (or a direct callee whose own returns pop nothing, which is
//!   also the solver's guess for it) moves the pointer by that pop and owns the
//!   slots it pops, a cleanup owns the slots it frees, and a call whose pop is
//!   a guess, any other write of the stack pointer or a join ends it. A walk
//!   that reaches the function's entry knows the slots from the return address
//!   up are the caller's, and that a callee-saved register pushed there before
//!   anything wrote it is a saved register, not an argument. A call
//!   pushing two of `VirtualAlloc`'s four arguments keeps the two it pushes, and
//!   `CompareStringW(LocaleNameToLCID(...), ...)`, whose inner callee's pop is
//!   only guessed, keeps its recovered arguments rather than reading the inner
//!   call's pushes as its own. A jump to the slot passes the function's own
//!   arguments and is not walked.

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use std::collections::BTreeSet;
use std::rc::Rc;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::fspec::{FuncCallSpecs, FuncProto, PrototypePieces, EXTRAPOP_UNKNOWN};
use crate::funcdata::Funcdata;
use crate::p6_variables::kuna_calleepop::{at_address, const_signed};

const MAX_OPS: usize = 2048;
const MAX_BLOCKS: usize = 32;
const MAX_SLOT_BYTES: i64 = 512;

/// `pieces` with the result left to recovery.
pub fn input_only(mut pieces: PrototypePieces) -> PrototypePieces {
    pieces.outtype = None;
    pieces.output_storage = None;
    pieces
}

/// The pointer a library-table declaration says the call `op` returns, when
/// the call took only that declaration's parameters and recovered a register
/// result of the pointer's width.
pub fn declared_result_type(data: &Funcdata, op: OpId, fc: &FuncCallSpecs, size: int4) -> Option<Rc<Datatype>> {
    let proto = fc.proto();
    if !proto.is_input_locked() || proto.is_output_locked() {
        return None;
    }
    let o = data.obank().get(op)?;
    let out = data.vbank().get(o.get_out()?)?;
    if o.code() != OpCode::CPUI_CALL || out.get_size() != size || out.get_space().get_type() != spacetype::IPTR_PROCESSOR {
        return None;
    }
    let arch = data.get_arch();
    let entry = fc.get_entry_address();
    arch.callee_library_names(entry)?;
    let ct = arch.callee_proto_pieces(entry)?.outtype?;
    (ct.get_metatype() == type_metatype::TYPE_PTR && ct.get_size() == size).then_some(ct)
}

struct Walk {
    sp_space: int4,
    sp_offset: u64,
    sp_size: int4,
    written: Vec<bool>,
    owned: Vec<bool>,
    pushed: Vec<bool>,
    saves: Vec<(i64, int4, Address, int4)>,
}

impl Walk {
    fn is_sp(&self, data: &Funcdata, vn: VarnodeId) -> bool {
        data.vbank().get(vn).is_some_and(|v| {
            v.get_space().get_index() == self.sp_space && v.get_offset() == self.sp_offset && v.get_size() == self.sp_size
        })
    }

    fn mark(&mut self, at: i64, size: int4, write: bool) -> bool {
        let mut fresh = false;
        for b in at.max(0)..(at + size as i64).min(self.written.len() as i64) {
            let b = b as usize;
            if !self.written[b] && !self.owned[b] {
                fresh = true;
                if write {
                    self.written[b] = true;
                } else {
                    self.owned[b] = true;
                }
            }
        }
        fresh
    }
}

fn overlaps(a: &Address, asize: int4, b: &Address, bsize: int4) -> bool {
    a.get_space().map(|s| s.get_index()) == b.get_space().map(|s| s.get_index())
        && a.get_offset() < b.get_offset() + bsize as u64
        && b.get_offset() < a.get_offset() + asize as u64
}

fn signed(space: &AddrSpace, value: u64) -> i64 {
    let bits = (space.get_addr_size() as u32 * 8).min(64);
    if bits >= 64 {
        return value as i64;
    }
    let sign = 1u64 << (bits - 1);
    let mask = (1u64 << bits) - 1;
    let v = value & mask;
    if v & sign != 0 { (v | !mask) as i64 } else { v as i64 }
}

/// The constant `c` of `sp <op> c` when `base` is the stack pointer.
fn sp_offset(data: &Funcdata, walk: &Walk, stack: &AddrSpace, base: VarnodeId, c: VarnodeId) -> Option<i64> {
    if !walk.is_sp(data, base) {
        return None;
    }
    let c = data.vbank().get(c)?;
    c.is_constant().then(|| signed(stack, c.get_offset()))
}

/// The op that writes the temporary `vn` reads, within `op`'s instruction.
pub(super) fn def_in_instruction(data: &Funcdata, op: OpId, vn: VarnodeId) -> Option<OpId> {
    let at = data.obank().get(op)?.get_addr().clone();
    let target = data.vbank().get(vn)?;
    let (addr, size) = (target.get_addr().clone(), target.get_size());
    let mut cur = op;
    loop {
        if data.obank().get(cur)?.is_instruction_start() {
            return None;
        }
        cur = data.obank().get(cur)?.basic_neighbours().0?;
        let prev = data.obank().get(cur)?;
        if prev.get_addr() != &at {
            return None;
        }
        let writes = prev.get_out().and_then(|o| data.vbank().get(o)).is_some_and(|o| o.get_addr() == &addr && o.get_size() == size);
        if writes {
            return Some(cur);
        }
    }
}

/// The register a stored value is a plain copy of, within the instruction.
pub(super) fn stored_register(data: &Funcdata, op: OpId, value: VarnodeId) -> Option<(Address, int4)> {
    let v = data.vbank().get(value)?;
    let src = match v.get_space().get_type() {
        spacetype::IPTR_PROCESSOR => v,
        spacetype::IPTR_INTERNAL => {
            let def = data.obank().get(def_in_instruction(data, op, value)?)?;
            if def.code() != OpCode::CPUI_COPY {
                return None;
            }
            data.vbank().get(def.get_in(0)?)?
        }
        _ => return None,
    };
    (src.get_space().get_type() == spacetype::IPTR_PROCESSOR).then(|| (src.get_addr().clone(), src.get_size()))
}

/// Where the LOAD or STORE `op` reaches relative to the stack pointer `spacebase` at that op, when it goes through it.
pub(super) fn stack_slot(data: &Funcdata, spacebase: &Address, op: OpId) -> Option<i64> {
    let ptr = data.obank().get(op)?.get_in(1)?;
    if at_address(data, Some(ptr), spacebase) {
        return Some(0);
    }
    if data.vbank().get(ptr)?.get_space().get_type() != spacetype::IPTR_INTERNAL {
        return None;
    }
    let def = data.obank().get(def_in_instruction(data, op, ptr)?)?;
    let plus = |base, c| const_signed(data, def.get_in(c)).filter(|_| at_address(data, def.get_in(base), spacebase));
    match def.code() {
        OpCode::CPUI_COPY => at_address(data, def.get_in(0), spacebase).then_some(0),
        OpCode::CPUI_INT_ADD => plus(0, 1).or_else(|| plus(1, 0)).map(i64::from),
        _ => None,
    }
}

/// The stack parameters of `proto`, as signed stack offsets and sizes.
pub fn stack_params(stack: &AddrSpace, proto: &FuncProto) -> Vec<(i64, int4)> {
    let mut need: Vec<(i64, int4)> = Vec::new();
    for j in 0..proto.num_params() {
        let Some(param) = proto.get_param(j) else { continue };
        let addr = param.get_address();
        if addr.get_space().map(|s| s.get_index()) != Some(stack.get_index()) {
            continue;
        }
        need.push((signed(stack, addr.get_offset()), param.get_size()));
    }
    need
}

/// Whether every stack parameter of `proto`, placed at the call `call_op`, is a
/// slot the caller writes for this call.
pub fn backed(data: &Funcdata, call_op: OpId, proto: &FuncProto) -> bool {
    slots_hold(data, call_op, proto, |stack, need, top, ret| {
        let (written, _) = written(data, call_op, proto, stack, top, ret, false)?;
        Some(need.iter().all(|&at| written[at]))
    })
}

/// Whether the caller sets every stack parameter of `proto` for this call and no
/// earlier one. [`backed`] also counts a slot an earlier call was given its own
/// argument in: `printf("%d %d",a,b); main();` leaves three of those. Here a
/// slot written ahead of an earlier call has to be a push (the arguments before
/// a nested call's), and one at least is written after the last call.
pub fn set_for_call(data: &Funcdata, call_op: OpId, proto: &FuncProto) -> bool {
    slots_hold(data, call_op, proto, |stack, need, top, ret| {
        let (since, _) = written(data, call_op, proto, stack, top, ret, true)?;
        let (_, pushed) = written(data, call_op, proto, stack, top, ret, false)?;
        Some(need.iter().any(|&at| since[at]) && need.iter().all(|&at| since[at] || pushed[at]))
    })
}

/// `judge` the bytes the stack parameters of `proto` take above the return
/// address of the call `call_op`. Nothing is held against a call whose stack
/// cannot be followed (`judge` answers `None`), or one with no such parameter.
fn slots_hold(
    data: &Funcdata,
    call_op: OpId,
    proto: &FuncProto,
    judge: impl FnOnce(&AddrSpace, &[usize], i64, int4) -> Option<bool>,
) -> bool {
    let Some(stack) = data.get_arch().manage().get_stack_space().cloned() else { return true };
    let Some(call) = data.obank().get(call_op) else { return false };
    let call_addr: Address = call.get_addr().clone();
    let need = stack_params(&stack, proto);
    if need.is_empty() {
        return true;
    }
    let Some(ret) = crate::p6_variables::kuna_calleepop::return_address_bytes(data, &stack, &call_addr) else {
        return true;
    };
    let need: Vec<(i64, int4)> = need.into_iter().map(|(off, size)| (off - ret as i64, size)).collect();
    let top = need.iter().map(|&(off, size)| off + size as i64).max().unwrap_or(0);
    if need.iter().any(|&(off, _)| off < 0) || top > MAX_SLOT_BYTES {
        return false;
    }
    let bytes: Vec<usize> = need.iter().flat_map(|&(off, size)| off as usize..off as usize + size as usize).collect();
    judge(&stack, &bytes, top, ret).unwrap_or(true)
}

/// The slots above the return address of a call that its caller writes for
/// it, read off the raw p-code before heritage.
#[derive(Debug, Clone)]
pub enum Backing {
    /// The stack pointer cannot be followed, so no slot is ruled out.
    Any,
    /// The return address's size, the bytes above it the walk found written,
    /// and which of those a push wrote.
    Walked { ret: int4, written: Vec<bool>, pushed: Vec<bool> },
}

impl Backing {
    /// Whether every stack parameter of `proto` is a written slot, as
    /// [`backed`] judges it.
    pub fn backs(&self, stack: &AddrSpace, proto: &FuncProto) -> bool {
        let Backing::Walked { ret, written, .. } = self else { return true };
        stack_params(stack, proto).iter().all(|&(off, size)| {
            let at = off - *ret as i64;
            at >= 0 && at + size as i64 <= written.len() as i64 && (at..at + size as i64).all(|b| written[b as usize])
        })
    }

    /// Whether the caller pushed any stack parameter of `proto`.
    pub fn pushes(&self, stack: &AddrSpace, proto: &FuncProto) -> bool {
        let Backing::Walked { ret, pushed, .. } = self else { return false };
        stack_params(stack, proto).iter().any(|&(off, size)| {
            let at = off - *ret as i64;
            (at.max(0)..(at + size as i64).min(pushed.len() as i64)).any(|b| pushed[b as usize])
        })
    }
}

/// The [`Backing`] of the call `call_op`, judged as [`backed`] judges a
/// declaration's slots.
pub fn backing(data: &Funcdata, call_op: OpId, proto: &FuncProto) -> Backing {
    let Some(stack) = data.get_arch().manage().get_stack_space().cloned() else { return Backing::Any };
    let Some(call) = data.obank().get(call_op) else {
        return Backing::Walked { ret: 0, written: Vec::new(), pushed: Vec::new() };
    };
    let call_addr: Address = call.get_addr().clone();
    let Some(ret) = crate::p6_variables::kuna_calleepop::return_address_bytes(data, &stack, &call_addr) else {
        return Backing::Any;
    };
    match written(data, call_op, proto, &stack, MAX_SLOT_BYTES, ret, false) {
        Some((written, pushed)) => Backing::Walked { ret, written, pushed },
        None => Backing::Any,
    }
}

/// The bytes from the `ret`-byte return address up to `top` that the caller
/// writes for the call `call_op`, and those of them it pushes, or `None` when
/// the stack pointer cannot be tracked. With `since_call` the walk ends at the
/// call before this one.
fn written(
    data: &Funcdata,
    call_op: OpId,
    proto: &FuncProto,
    stack: &AddrSpace,
    top: i64,
    ret: int4,
    since_call: bool,
) -> Option<(Vec<bool>, Vec<bool>)> {
    let call = data.obank().get(call_op)?;
    let call_addr: Address = call.get_addr().clone();
    let Ok(sp) = stack.get_spacebase(0) else { return None };
    let sp_space = sp.space.as_ref()?;
    let spacebase = Address::new(sp_space.clone(), sp.offset);
    let mut walk = Walk {
        sp_space: sp_space.get_index(),
        sp_offset: sp.offset,
        sp_size: sp.size as int4,
        written: vec![false; top as usize],
        owned: vec![false; top as usize],
        pushed: vec![false; top as usize],
        saves: Vec::new(),
    };

    let mut first = call_op;
    while let Some(prev) = data.obank().get(first).and_then(|o| o.basic_neighbours().0) {
        if data.obank().get(prev).map(|o| o.get_addr()) != Some(&call_addr) {
            break;
        }
        first = prev;
    }
    let mut block = call.get_parent();
    let mut cur = data.obank().get(first).and_then(|o| o.basic_neighbours().0);
    let mut p: i64 = 0;
    let mut entry: Option<i64> = None;
    let (mut ops, mut blocks) = (0usize, 0usize);
    loop {
        let Some(op_id) = cur else {
            let Some(bl) = block else { break };
            let graph = data.bblocks_ref();
            let fb = graph.block(bl);
            if fb.size_in() == 0 {
                if fb.is_entry_point() {
                    entry = Some(p);
                }
                break;
            }
            blocks += 1;
            if fb.size_in() != 1 || blocks > MAX_BLOCKS {
                break;
            }
            let pred = fb.get_in(0);
            block = Some(pred);
            cur = data.bb_op_tail(pred);
            continue;
        };
        ops += 1;
        if ops > MAX_OPS {
            break;
        }
        let Some(op) = data.obank().get(op_id) else { break };
        cur = op.basic_neighbours().0;
        match op.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if since_call => break,
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                let Some(k) = data.get_call_specs_index(op_id) else { break };
                let fc = data.get_call_specs(k);
                let mut pop = fc.proto().get_extra_pop();
                if !fc.proto().has_model() {
                    break;
                }
                if pop == EXTRAPOP_UNKNOWN && op.code() == OpCode::CPUI_CALL && crate::p4_calls::kuna_calleepurge::PopEvidence::of_call(fc).extra_pop() == Some(ret) {
                    pop = ret;
                }
                if pop == EXTRAPOP_UNKNOWN {
                    break;
                }
                let before = p - pop as i64;
                walk.mark(before, (p - before) as int4, false);
                p = before;
                continue;
            }
            OpCode::CPUI_STORE => {
                let (Some(ptr), Some(value)) = (op.get_in(1), op.get_in(2)) else { continue };
                let size = data.vbank().get(value).map(|v| v.get_size()).unwrap_or(0);
                if let Some(slot) = stack_slot(data, &spacebase, op_id).map(|at| p + at) {
                    if walk.mark(slot, size, true) {
                        if walk.is_sp(data, ptr) && writes_sp(data, &walk, op.get_addr()) {
                            for b in slot.max(0)..(slot + size as i64).min(walk.pushed.len() as i64) {
                                walk.pushed[b as usize] = true;
                            }
                        }
                        if let Some((reg, reg_size)) = stored_register(data, op_id, value) {
                            if proto.has_effect(&reg, reg_size) == crate::fspec::effect_type::UNAFFECTED {
                                walk.saves.push((slot, size, reg, reg_size));
                            }
                        }
                    }
                }
                continue;
            }
            _ => {}
        }
        let Some(out) = op.get_out() else { continue };
        if walk.is_sp(data, out) {
            let (Some(a), Some(b)) = (op.get_in(0), op.get_in(1)) else { break };
            match op.code() {
                OpCode::CPUI_INT_SUB => match sp_offset(data, &walk, stack, a, b) {
                    Some(c) => p += c,
                    None => break,
                },
                OpCode::CPUI_INT_ADD => {
                    match sp_offset(data, &walk, stack, a, b).or_else(|| sp_offset(data, &walk, stack, b, a)) {
                        Some(c) => {
                            if c > 0 {
                                walk.mark(p - c, c as int4, false);
                            }
                            p -= c;
                        }
                        None => break,
                    }
                }
                _ => break,
            }
            continue;
        }
        if let Some(o) = data.vbank().get(out) {
            if o.get_space().get_type() == spacetype::IPTR_PROCESSOR && !walk.saves.is_empty() {
                let (written, wsize) = (o.get_addr().clone(), o.get_size());
                walk.saves.retain(|(_, _, reg, size)| !overlaps(&written, wsize, reg, *size));
            }
        }
    }
    if let Some(at_entry) = entry {
        for &(slot, size, _, _) in &walk.saves {
            for b in slot.max(0)..(slot + size as i64).min(top) {
                walk.written[b as usize] = false;
            }
        }
        for b in at_entry.max(0)..top {
            walk.written[b as usize] = false;
        }
    }
    Some((walk.written, walk.pushed))
}

/// Does the caller store to the slot `at` bytes above the return address of the call `call_op` on some way to it, with
/// no call taking the slot and nothing freeing it after that? [`backing`] stops at the first block with two ways in;
/// this follows every way, each block once, so every call before it has to have a stated pop and the stack pointer has
/// to be the same on all ways into a block. A push above stored arguments is the frame's, not an argument. `None` where
/// the walk loses the stack pointer or gets too long.
pub(super) fn stored_before(data: &Funcdata, call_op: OpId, at: i64) -> Option<bool> {
    let stack = data.get_arch().manage().get_stack_space()?;
    let sp = stack.get_spacebase(0).ok()?;
    let spacebase = Address::new(sp.space.clone()?, sp.offset);
    let call = data.obank().get(call_op)?;
    let mut first = call_op;
    while let Some(prev) = data.obank().get(first)?.basic_neighbours().0 {
        if data.obank().get(prev)?.get_addr() != call.get_addr() {
            break;
        }
        first = prev;
    }
    let graph = data.bblocks_ref();
    let mut seen = BTreeSet::new();
    // Each block still to read, from which op back, and how far the stack pointer there is above the first argument.
    let mut work = vec![(call.get_parent()?, data.obank().get(first)?.basic_neighbours().0, 0i64)];
    let mut ops = 0usize;
    'ways: while let Some((block, mut cur, mut p)) = work.pop() {
        while let Some(id) = cur {
            ops += 1;
            if ops > 8 * MAX_OPS || crate::decompile_drive::budget_probe() {
                return None;
            }
            let op = data.obank().get(id)?;
            cur = op.basic_neighbours().0;
            // The bytes a call takes, or that the stack pointer passes on its way up, held something else before.
            let lifted = if let Some(i) = op.is_call().then(|| data.get_call_specs_index(id)).flatten() {
                match data.get_call_specs(i).get_extra_pop() {
                    EXTRAPOP_UNKNOWN => return None,
                    pop => i64::from(pop),
                }
            } else if op.code() == OpCode::CPUI_STORE {
                let size = data.vbank().get(op.get_in(2)?)?.get_size();
                let slot = stack_slot(data, &spacebase, id).map(|slot| p + slot);
                let push = || at_address(data, op.get_in(1), &spacebase) && moves_sp(data, &spacebase, op.get_addr());
                if slot.is_some_and(|slot| (slot..slot + i64::from(size)).contains(&at)) && !push() {
                    return Some(true);
                }
                continue;
            } else if at_address(data, op.get_out(), &spacebase) {
                let from_sp = |slot| at_address(data, op.get_in(slot), &spacebase);
                match op.code() {
                    OpCode::CPUI_INT_ADD if from_sp(0) => i64::from(const_signed(data, op.get_in(1))?),
                    OpCode::CPUI_INT_ADD if from_sp(1) => i64::from(const_signed(data, op.get_in(0))?),
                    OpCode::CPUI_INT_SUB if from_sp(0) => -i64::from(const_signed(data, op.get_in(1))?),
                    _ => return None,
                }
            } else {
                continue;
            };
            if (p - lifted..p).contains(&at) {
                continue 'ways;
            }
            p -= lifted;
        }
        let from = (0..graph.block(block).size_in()).map(|i| graph.block(block).get_in(i));
        work.extend(from.filter(|&from| seen.insert(from)).map(|from| (from, data.bb_op_tail(from), p)));
    }
    Some(false)
}

/// Whether an op of the instruction at `at` writes the stack pointer.
fn moves_sp(data: &Funcdata, spacebase: &Address, at: &Address) -> bool {
    let writes = |id| data.obank().get(id).is_some_and(|op| at_address(data, op.get_out(), spacebase));
    data.obank().iter_at(at).any(|(_, id)| writes(id))
}

/// Whether an op of the instruction at `at` writes the stack pointer: a
/// store through the stack pointer there is a push.
fn writes_sp(data: &Funcdata, walk: &Walk, at: &Address) -> bool {
    data.obank().iter_at(at).any(|(_, id)| {
        data.obank().get(id).and_then(|o| o.get_out()).is_some_and(|out| walk.is_sp(data, out))
    })
}
