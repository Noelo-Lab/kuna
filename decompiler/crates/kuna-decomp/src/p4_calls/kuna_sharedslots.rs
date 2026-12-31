//! (kuna) Argument registers that hold one long or two words.
//!
//! ccarm passes words in the halves of `a0`, `a1` and `a2` and longs in 32 bits
//! of the same registers, which are 40 bits wide. A body that shifts `a0` reads
//! all 40, so its input fits no slot: `long f(long x) { return x << 1; }` lost
//! its parameter. A caller's `a0` is no slot either, so the call lost its
//! argument and its result.
//!
//! What the value is used for decides which slots it is. Bits read together, or
//! the guard bits, are a long's; halves read apart stay words. The guard bits
//! above a long are no part of it: ccarm sign-extends a long that it passes, but
//! a `double` is two of these registers, and `_ltod` passes its halves as they
//! were computed. They stay an input of their own, which no caller is known to
//! set, and those of a result stay the call's.
//!
//! The registers are also taken in order, a word filling a half that a long left
//! free. A used slot therefore means that the ones before it are taken, by a
//! long where nothing says otherwise: two words would occupy the same bits.
//! The reverse is evidence too. An upper half is only ever filled after the lower
//! one, so above one that an earlier call has overwritten it is scratch.
//!
//! The guard bits also tell a long from an unsigned long. ccarm orders longs with
//! `cmp`, signed over all 40 bits, and unsigned longs with `cmpu`. An ordered signed
//! comparison of the register, guard included, therefore reads a signed long.
//!
//! `positional="all"` on the `<input>` of a compiler spec states the order, and
//! `registerextension` on an entry that shares its register states the long.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::fspec::{effect_type, Containment, FuncCallSpecs, FuncProto, ParamActive, ParamEntry, ProtoModel};
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_pairslots;
use crate::p4_calls::kuna_registerslots::Extension;

/// A register that one wide slot and its two halves share.
pub(crate) struct Shared {
    pub(crate) extension: Extension,
    wide: usize,
    /// Entry number and address, the low half first.
    pub(crate) halves: [(usize, Address); 2],
    pub(crate) half: int4,
}

impl Shared {
    pub(crate) fn slot(&self) -> Address {
        self.extension.input.get_addr()
    }
    fn slot_size(&self) -> int4 {
        self.extension.input.size as int4
    }
    pub(crate) fn register_size(&self) -> int4 {
        self.extension.output.size as int4
    }
    fn guard(&self) -> Address {
        &self.slot() + self.slot_size() as i64
    }
    /// The offset of `addr` in the register.
    fn at(&self, addr: &Address, size: int4) -> Option<int4> {
        let base = self.extension.output.get_addr();
        if addr.get_space()?.get_index() != base.get_space()?.get_index() { return None; }
        let at = int4::try_from(addr.get_offset().checked_sub(base.get_offset())?).ok()?;
        (at.checked_add(size)? <= self.register_size()).then_some(at)
    }
}

/// The shared registers of a positional argument list, in order.
pub(super) fn shared(proto: &FuncProto) -> impl Iterator<Item = Shared> + '_ {
    proto.has_model().then(|| proto.model().as_ref()).into_iter().flat_map(of_model)
}

fn of_model(model: &ProtoModel) -> impl Iterator<Item = Shared> + '_ {
    model.input_opt().filter(|list| list.is_positional()).into_iter().flat_map(|list| {
        let entries = list.get_entry();
        entries.iter().enumerate().filter_map(move |(wide, e)| shared_at(entries, wide, e))
    })
}

fn shared_at(entries: &[ParamEntry], wide: usize, entry: &ParamEntry) -> Option<Shared> {
    let extension = entry.register_extension.clone()?;
    let (start, size) = (extension.input.offset, extension.input.size as int4);
    // Consumption masks describe at most eight bytes, including the guard.
    if extension.output.size > 8 || size < 2 || size % 2 != 0 { return None; }
    let space = entry.get_space().get_index();
    let half = |offset: u64| {
        entries
            .iter()
            .position(|e| e.get_space().get_index() == space && e.get_base() == offset && e.get_size() * 2 == size)
            .map(|i| (i, Address::new(Rc::clone(entry.get_space()), offset)))
    };
    let halves = [half(start)?, half(start + size as u64 / 2)?];
    Some(Shared { extension, wide, halves, half: size / 2 })
}

/// The width of a word in the shared registers of `model`.
pub(crate) fn half_width(model: &ProtoModel) -> Option<int4> {
    of_model(model).next().map(|s| s.half)
}

/// Can the input `[addr, addr+size)` hold an argument: does it reach a slot of a
/// shared register that it lies in? [`split_inputs`] finds which one later.
pub(crate) fn may_hold(proto: &FuncProto, addr: &Address, size: int4) -> bool {
    shared(proto).any(|s| s.at(addr, size).is_some_and(|at| at < s.slot_size()))
}

/// Is the input `vn` a guard byte that the function only passes on? It says nothing about
/// an argument in the register.
pub(crate) fn passed_guard(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    shared(data.get_func_proto()).any(|s| s.at(v.get_addr(), v.get_size()).is_some_and(|at| at >= s.slot_size()))
        && crate::p4_calls::kuna_callguards::only_passed_on(data, vn)
}

/// Is `[addr, addr+size)` a slot of a shared register of `proto`?
pub(crate) fn is_slot(proto: &FuncProto, addr: &Address, size: int4) -> bool {
    shared(proto).any(|s| {
        (s.slot() == *addr && s.slot_size() == size) || (s.half == size && s.halves.iter().any(|(_, a)| a == addr))
    })
}

/// Keep the position, not a dependency on a value the callee never uses.
/// Only bridge a gap between live words at a returning leaf, and keep any
/// value the caller placed. A leading half can carry a caller
/// input still to be discovered, particularly on the way around a cycle.
pub(crate) fn unread_slot(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4, slot: Option<int4>) -> bool {
    if !data.get_arch().private_registers || fc.is_input_locked() || fc.is_dotdotdot() {
        return false;
    }
    let Some(stated) = data.kuna_binding_statement(fc.get_entry_address()) else { return false };
    if !stated.returning_leaf || !data.kuna_callee_ret_writes(fc.get_entry_address()).is_some_and(|w| {
        w.is_complete() && w.call_facts().is_empty()
    }) {
        return false;
    }
    let Some(live) = &stated.live else { return false };
    let Some(i) = stated.inputs.iter().position(|(a, n, _)| a == addr && *n == size) else { return false };
    let later = &stated.inputs[i + 1..];
    !later.is_empty()
        && !crate::kuna_entryreads::overlaps(live, addr, size)
        && shared(fc.proto()).any(|s| {
            s.half == size
                && s.halves[1].1 == *addr
                && crate::kuna_entryreads::overlaps(live, &s.halves[0].1, size)
        })
        && later.iter().any(|(a, n, _)| crate::kuna_entryreads::overlaps(live, a, *n) && is_slot(fc.proto(), a, *n))
        && slot.is_none_or(|i| {
            data.obank().get(fc.get_op()).and_then(|o| o.get_in(i))
                .is_some_and(|vn| unplaced(data, fc, vn, addr, size, true))
        })
}

/// Give each used shared register its slots as inputs. Runs right after dead
/// code, which leaves the bits that each input's readers consume. Returns how
/// many registers changed.
pub(crate) fn split_inputs(data: &mut Funcdata) -> int4 {
    if data.get_func_proto().is_input_locked() || data.bblocks_get_size() == 0 {
        return 0;
    }
    let mut count = 0;
    for s in shared(data.get_func_proto()).collect::<Vec<_>>() {
        let mut inputs = overlapping(data, &s);
        inputs.retain(|&(vn, _)| !passed_guard(data, vn));
        // `narrowargs` can leave the low byte of a word, which is a slot as well.
        let legal = |data: &Funcdata, vn: VarnodeId| {
            data.vbank().get(vn).is_some_and(|v| data.get_func_proto().possible_input_param(v.get_addr(), v.get_size()))
        };
        let fixed = |data: &Funcdata, vn: VarnodeId| {
            data.vbank().get(vn).is_none_or(|v| v.is_type_lock() || v.is_addr_tied() || v.is_persist())
        };
        // Beside the guard bits, a long is one input.
        let low: Vec<_> = inputs.iter().filter(|(_, at)| *at < s.slot_size()).collect();
        let settled = low.iter().all(|(vn, _)| legal(data, *vn))
            && (low.len() == inputs.len() || low.is_empty() || (low.len() == 1 && low[0].1 == 0));
        if settled || inputs.iter().any(|&(vn, _)| fixed(data, vn)) {
            continue;
        }
        if saved(data, &s, &inputs) {
            continue;
        }
        let Some(split) = decide(data, &s, &inputs) else { continue };
        match rebuild(data, &s, &inputs, split) {
            Ok(()) => count += 1,
            Err(e) => data.warning_header(&format!("Argument register not split into its slots: {}", e.explain())),
        }
    }
    count
}

/// The inputs inside the register of `s`, with their offsets in it.
fn overlapping(data: &Funcdata, s: &Shared) -> Vec<(VarnodeId, int4)> {
    data.vbank()
        .iter_def_flag(crate::varnode::varnode_flags::input)
        .filter_map(|id| {
            let v = data.vbank().get(id)?;
            Some((id, s.at(v.get_addr(), v.get_size())?))
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Split {
    Low,
    Halves,
    Wide,
    /// A long and the guard bits above it.
    Guarded,
}

fn decide(data: &Funcdata, s: &Shared, inputs: &[(VarnodeId, int4)]) -> Option<Split> {
    let mut consumed = 0u64;
    let mut together = false;
    let half = 8 * s.half as u32;
    for &(id, at) in inputs {
        let v = data.vbank().get(id)?;
        let bits = v.get_consume() << (8 * at);
        consumed |= bits;
        together |= v.get_size() > s.half && bits >> half != 0 && !read_by_halves(data, s.half, id, at);
    }
    match consumed {
        0 => None,
        _ if consumed >> half == 0 => Some(Split::Low),
        _ if consumed >> (2 * half) != 0 => Some(Split::Guarded),
        _ if together => Some(Split::Wide),
        _ => Some(Split::Halves),
    }
}

/// Does the body only store the register, guard bits and all? That keeps the
/// caller's value over the body (`push(gb0); push(a0)`). An argument spilled to
/// the frame leaves the guard bits behind.
fn saved(data: &Funcdata, s: &Shared, inputs: &[(VarnodeId, int4)]) -> bool {
    let guard = |&(vn, at): &(VarnodeId, int4)| {
        data.vbank().get(vn).is_some_and(|v| at + v.get_size() > s.slot_size() && v.descend_iter().next().is_some())
    };
    if !inputs.iter().any(guard) {
        return false;
    }
    let mut work: Vec<VarnodeId> = inputs.iter().map(|&(vn, _)| vn).collect();
    let mut seen = std::collections::HashSet::new();
    let mut stored = false;
    while let Some(vn) = work.pop() {
        if !seen.insert(vn) {
            continue;
        }
        let Some(v) = data.vbank().get(vn) else { return false };
        // A copy into the frame is a store that heritage has resolved.
        stored |= v.get_space().get_type() == spacetype::IPTR_SPACEBASE;
        for op in v.descend_iter() {
            let Some(o) = data.obank().get(op) else { return false };
            match o.code() {
                OpCode::CPUI_STORE if o.get_in(2) == Some(vn) => stored = true,
                OpCode::CPUI_RETURN => {}
                OpCode::CPUI_COPY
                | OpCode::CPUI_INDIRECT
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_PIECE
                | OpCode::CPUI_SUBPIECE
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT => work.extend(o.get_out()),
                _ => return false,
            }
        }
    }
    stored
}

/// Does every reader of `vn` take bytes of one half?
pub(super) fn read_by_halves(data: &Funcdata, half: int4, vn: VarnodeId, at: int4) -> bool {
    data.vbank().get(vn).is_some_and(|v| {
        v.descend_iter().all(|op| {
            data.obank().get(op).is_some_and(|o| {
                let bytes = || {
                    let from = at + data.vbank().get(o.get_in(1)?)?.get_offset() as int4;
                    Some((from, from + data.vbank().get(o.get_out()?)?.get_size()))
                };
                o.code() == OpCode::CPUI_SUBPIECE
                    && bytes().is_some_and(|(from, to)| from / half == (to - 1) / half && to <= 2 * half)
            })
        })
    })
}

/// Replace `inputs` by the slots `split` names, with the register rebuilt from
/// them at the entry.
fn rebuild(data: &mut Funcdata, s: &Shared, inputs: &[(VarnodeId, int4)], split: Split) -> KunaResult<()> {
    let entry = data.bblocks_get_block(0);
    let start = data.bblocks_block_start(entry);
    let guarded = split == Split::Guarded;
    let extend = data.new_op(1 + guarded as int4, start.clone());
    let whole = data.new_unique_out(s.register_size(), extend)?;
    // Without a reader of the guard bits, any extension will do.
    data.op_set_opcode_code(extend, if guarded { OpCode::CPUI_PIECE } else { OpCode::CPUI_INT_SEXT });
    let mut first: Vec<OpId> = Vec::new();
    for &(vn, at) in inputs {
        let size = data.vbank().get(vn).map_or(0, |v| v.get_size());
        let value = if at == 0 && size == s.register_size() {
            whole
        } else {
            let op = data.new_op(2, start.clone());
            data.op_set_opcode_code(op, OpCode::CPUI_SUBPIECE);
            let out = data.new_unique_out(size, op)?;
            let at = data.new_constant(4, at as u64);
            data.op_set_input(op, whole, 0)?;
            data.op_set_input(op, at, 1)?;
            first.push(op);
            out
        };
        data.total_replace(vn, value)?;
        data.delete_varnode(vn)?;
    }
    let input = |data: &mut Funcdata, addr: &Address, size: int4| {
        let vn = data.new_varnode(size, addr, None);
        data.set_input_varnode(vn)
    };
    let value = match split {
        Split::Low => input(data, &s.halves[0].1, s.half)?,
        Split::Wide | Split::Guarded => input(data, &s.slot(), s.slot_size())?,
        Split::Halves => {
            let low = input(data, &s.halves[0].1, s.half)?;
            let high = input(data, &s.halves[1].1, s.half)?;
            let op = data.new_op(2, start);
            data.op_set_opcode_code(op, OpCode::CPUI_PIECE);
            let out = data.new_unique_out(s.slot_size(), op)?;
            data.op_set_input(op, high, 0)?;
            data.op_set_input(op, low, 1)?;
            data.op_set_input(extend, out, 0)?;
            first.push(extend);
            first.push(op);
            out
        }
    };
    if guarded {
        let guard = input(data, &s.guard(), s.register_size() - s.slot_size())?;
        data.op_set_input(extend, guard, 0)?;
    }
    if split != Split::Halves {
        data.op_set_input(extend, value, guarded as int4)?;
        first.push(extend);
    }
    for op in first {
        data.op_insert_begin(op, entry);
    }
    Ok(())
}

/// `long`, for an argument that the body orders as signed together with its guard
/// bits, and for a result that is such an argument on some path. `ty` is what the
/// uses of `vn` say so far: any other evidence stands.
pub(crate) fn sign_vote(data: &Funcdata, vn: VarnodeId, ty: &Datatype) -> Option<Rc<Datatype>> {
    if !data.get_arch().private_registers || ty.get_metatype() != type_metatype::TYPE_UNKNOWN {
        return None;
    }
    let v = data.vbank().get(vn)?;
    let signed = if v.is_input() {
        !data.get_func_proto().is_input_locked() && ordered_as_signed(data, vn)
    } else {
        !data.get_func_proto().is_output_locked() && returns_signed_argument(data, vn)
    };
    if !signed {
        return None;
    }
    data.get_arch().types()?.get_base(ty.get_size(), type_metatype::TYPE_INT).ok()
}

/// Is the input `vn` a long whose whole register, guard bits included, an ordered
/// signed comparison reads? Against a constant the rules leave the guard alone.
/// A store in the limiting mode tests the guard's sign too, for a long of either
/// kind, where the register is not the sign extension of its long. So does code
/// that combines the bits of two floating point numbers (`a0 ^ a2`), and passes
/// them on. A body with either use of the register says nothing. Bitwise ops with
/// the register's own sign or with a mask are how `exp` and `max` are lifted.
fn ordered_as_signed(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    let made_by = |vn: VarnodeId, code: OpCode| {
        let def = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|op| data.obank().get(op));
        def.is_some_and(|o| o.code() == code)
    };
    let ambiguous = |whole: VarnodeId| {
        data.vbank().get(whole).is_some_and(|v| {
            v.descend_iter().filter_map(|op| data.obank().get(op)).any(|o| {
                let with = |code| (0..2).filter_map(|i| o.get_in(i)).any(|vn| vn != whole && made_by(vn, code));
                match o.code() {
                    OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR => with(OpCode::CPUI_PIECE),
                    OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL => with(OpCode::CPUI_INT_SEXT),
                    _ => false,
                }
            })
        })
    };
    let Some(s) = shared(data.get_func_proto()).find(|s| s.slot() == *v.get_addr() && s.slot_size() == v.get_size()) else {
        return false;
    };
    let compared = |vn: VarnodeId| {
        data.vbank().get(vn).is_some_and(|v| {
            v.descend_iter().any(|op| {
                data.obank().get(op).is_some_and(|o| matches!(o.code(), OpCode::CPUI_INT_SLESS | OpCode::CPUI_INT_SLESSEQUAL))
            })
        })
    };
    let whole = |op: OpId| data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_PIECE && o.get_in(1) == Some(vn))?.get_out();
    !v.descend_iter().filter_map(whole).any(ambiguous)
        && (v.descend_iter().filter_map(whole).any(compared)
            || overlapping(data, &s).iter().any(|&(guard, at)| at == s.slot_size() && compared(guard)))
}

/// Is `vn` returned, and the low part of a register that on some path still holds
/// an argument [`ordered_as_signed`]? One that another use made unsigned does not
/// count, so this waits for the pass that has typed the argument.
fn returns_signed_argument(data: &Funcdata, vn: VarnodeId) -> bool {
    let returned = data.vbank().get(vn).is_some_and(|v| {
        v.descend_iter().any(|op| data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_RETURN && o.get_in(1) == Some(vn)))
    });
    if !returned || shared(data.get_func_proto()).next().is_none() {
        return false;
    }
    let width = data.vbank().get(vn).map_or(0, |v| v.get_size());
    let mut work = vec![(vn, 0)];
    let mut seen = std::collections::HashSet::new();
    while let Some((vn, at)) = work.pop() {
        if !seen.insert((vn, at)) {
            continue;
        }
        if seen.len() > MAX_VISITED {
            return false;
        }
        if let Some(next) = cut_from(data, vn, at, width) {
            work.push(next);
            continue;
        }
        let Some(v) = data.vbank().get(vn) else { continue };
        if v.is_input() {
            let signed = v.get_type().get_metatype() == type_metatype::TYPE_INT;
            if at == 0 && v.get_size() == width && signed && ordered_as_signed(data, vn) {
                return true;
            }
            continue;
        }
        let Some(op) = v.get_def().and_then(|op| data.obank().get(op)) else { continue };
        if matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL) {
            work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)).map(|vn| (vn, at)));
        }
    }
    false
}

/// The slots a call can take from the heritaged range `[addr, addr+size)`, when
/// that covers a shared register's wide slot: the ones the callee states, else
/// both halves, which are scored apart and joined again by [`arrange_call`].
pub(crate) fn call_slots(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> Option<Vec<(Address, int4)>> {
    if fc.is_input_locked() {
        return None;
    }
    let s = shared(fc.proto()).find(|s| {
        s.at(addr, size) == Some(0) && (size == s.register_size() || size == s.slot_size())
    })?;
    if states_wide(data, fc, &s) {
        return (size != s.slot_size()).then(|| vec![(s.slot(), s.slot_size())]);
    }
    Some(s.halves.iter().map(|(_, a)| (a.clone(), s.half)).collect())
}

fn states(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: impl Fn(int4) -> bool) -> bool {
    data.kuna_protoorder_types(fc.get_entry_address())
        .is_some_and(|t| t.inputs.iter().any(|(a, n, _)| a == addr && size(*n)))
}

fn states_wide(data: &Funcdata, fc: &FuncCallSpecs, s: &Shared) -> bool {
    states(data, fc, &s.slot(), |n| n == s.slot_size())
}

/// Does the callee take half `k`? `narrowargs` states only the low byte of a word
/// whose other bits the body ignores, but the caller still fills the whole half.
fn states_word(data: &Funcdata, fc: &FuncCallSpecs, s: &Shared, k: usize) -> bool {
    states(data, fc, &s.halves[k].1, |n| (1..=s.half).contains(&n))
}

fn trial(active: &ParamActive, entry: usize) -> Option<int4> {
    (0..active.get_num_trials()).find(|&i| active.get_trial(i).get_entry() == Some(entry))
}

fn used(active: &ParamActive, entry: usize) -> bool {
    trial(active, entry).is_some_and(|i| active.get_trial(i).is_used())
}

fn take(active: &mut ParamActive, entry: usize, addr: &Address, size: int4) {
    let i = trial(active, entry).unwrap_or_else(|| {
        active.register_trial(addr, size);
        let i = active.get_num_trials() - 1;
        let t = active.get_trial_mut(i);
        t.mark_unref();
        t.set_entry(Some(entry), 0);
        i
    });
    active.get_trial_mut(i).mark_used();
}

/// Take every slot in front of a used or stated one. `paired` registers hold
/// half of a 64-bit parameter, which has its own trial. `stated` is asked for the
/// long of a register, or for one of its halves.
fn fill(slots: &[Shared], active: &mut ParamActive, paired: &[bool], stated: impl Fn(&Shared, Option<usize>) -> bool) {
    let wide = |active: &ParamActive, s: &Shared| used(active, s.wide) || stated(s, None);
    let half = |active: &ParamActive, s: &Shared, k: usize| used(active, s.halves[k].0) || stated(s, Some(k));
    let word = |active: &ParamActive, s: &Shared| half(active, s, 0) || half(active, s, 1);
    let paired = |k: usize| paired.get(k).copied().unwrap_or(false);
    let last = slots.iter().enumerate().rposition(|(k, s)| paired(k) || wide(active, s) || word(active, s));
    let Some(last) = last else { return };
    let last_word = slots.iter().rposition(|s| word(active, s) && !wide(active, s));
    for (k, s) in slots[..=last].iter().enumerate().filter(|(k, _)| !paired(*k)) {
        let (low, high) = (half(active, s, 0), half(active, s, 1));
        let split = s.halves.iter().any(|(e, _)| trial(active, *e).is_some());
        if !low && !high && !split {
            take(active, s.wide, &s.slot(), s.slot_size());
            continue;
        }
        let whole = wide(active, s) || (!low && !high);
        take(active, s.halves[0].0, &s.halves[0].1, s.half);
        if whole || high || last_word.is_some_and(|w| w > k) {
            take(active, s.halves[1].0, &s.halves[1].1, s.half);
        }
    }
}

/// Complete the function's own parameters.
pub(crate) fn fill_own(data: &Funcdata, active: &mut ParamActive) {
    let slots: Vec<_> = shared(data.get_func_proto()).collect();
    if slots.is_empty() {
        return;
    }
    kuna_pairslots::take_own(data, active);
    let paired: Vec<bool> = slots.iter().map(|s| kuna_pairslots::covers(data.get_arch().manage(), active, s)).collect();
    // The guard bits alone, a sign test, still belong to a long.
    fill(&slots, active, &paired, |s, half| {
        if half.is_some() {
            return false;
        }
        let inputs = overlapping(data, s);
        let read = |vn: VarnodeId| data.vbank().get(vn).is_some_and(|v| v.descend_iter().next().is_some());
        inputs.iter().any(|&(vn, at)| at >= s.slot_size() && read(vn) && !passed_guard(data, vn)) && !saved(data, s, &inputs)
    });
    active.sort_trials(data.get_func_proto().model().input().get_entry());
}

/// Note the calls' half trials that the caller wrote as one value. Two constant
/// words and a constant long look the same once the rules have folded them, so
/// this runs while the trials of call `idx` are scored.
pub(crate) fn note_whole_values(data: &mut Funcdata, idx: int4) {
    let fc = data.get_call_specs(idx);
    let active = fc.active_input();
    let Some(call) = data.obank().get(fc.get_op()) else { return };
    let half = |s: &Shared, k: usize| {
        let i = trial(active, s.halves[k].0).or_else(|| {
            (0..active.get_num_trials()).find(|&i| {
                let t = active.get_trial(i);
                t.get_address() == &s.halves[k].1 && t.get_size() == s.half
            })
        })?;
        let (vn, at) = written_as(data, call.get_in(active.get_trial(i).get_slot())?);
        Some((i, vn, at))
    };
    let whole: Vec<int4> = shared(fc.proto())
        .filter_map(|s| {
            let ((low, l, l_at), (_, h, h_at)) = (half(&s, 0)?, half(&s, 1)?);
            (l == h && l_at.checked_add(s.half) == Some(h_at)).then_some(low)
        })
        .collect();
    for i in whole {
        data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i).set_cut_from_whole();
    }
}

/// The value that an instruction wrote and `vn` is cut from, and where in it.
/// Heritage puts registers written in parts together and cuts them again.
fn written_as(data: &Funcdata, mut vn: VarnodeId) -> (VarnodeId, int4) {
    const STEPS: usize = 16;
    let mut at: int4 = 0;
    let width = data.vbank().get(vn).map_or(0, |v| v.get_size());
    for _ in 0..STEPS {
        let Some(next) = cut_from(data, vn, at, width) else { break };
        (vn, at) = next;
    }
    (vn, at)
}

/// Where the bytes `[at, at+width)` of `vn` are in what it was cut from or put
/// together from.
fn cut_from(data: &Funcdata, vn: VarnodeId, at: int4, width: int4) -> Option<(VarnodeId, int4)> {
    let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
    match op.code() {
        OpCode::CPUI_SUBPIECE => {
            let offset = data.vbank().get(op.get_in(1)?).filter(|c| c.is_constant())?.get_offset();
            Some((op.get_in(0)?, at.checked_add(int4::try_from(offset).ok()?)?))
        }
        OpCode::CPUI_PIECE => {
            let (high, low) = (op.get_in(0)?, op.get_in(1)?);
            let below = data.vbank().get(low)?.get_size();
            if at >= below {
                Some((high, at - below))
            } else {
                (width <= below - at).then_some((low, at))
            }
        }
        _ => None,
    }
}

/// Leave out an upper half whose lower half holds only what earlier calls left
/// there. ccarm fills the lower one first, so the upper one is scratch, as in
/// `a2h = r0`, which sets the flags for a null test. A lower half that can hold a
/// result proves nothing: `f(g(), x)` leaves it where the call put it.
fn drop_scratch(slots: &[Shared], fc: &FuncCallSpecs, data: &Funcdata, active: &mut ParamActive) {
    for s in slots {
        let [(low, addr), (high, _)] = &s.halves;
        if !used(active, *high) || used(active, *low) || used(active, s.wide) {
            continue;
        }
        let held = trial(active, *low).map(|i| active.get_trial(i)).filter(|t| !t.is_unref());
        let clobbered = match held {
            Some(t) => data
                .obank()
                .get(fc.get_op())
                .and_then(|op| op.get_in(t.get_slot()))
                .is_some_and(|vn| unplaced(data, fc, vn, addr, s.half, false)),
            // Nothing in the body touches the register.
            None => behind_calls(data, fc, addr, s.half),
        };
        if clobbered {
            let i = trial(active, *high).expect("a used slot has a trial");
            active.get_trial_mut(i).mark_no_use();
        }
    }
}

/// How many values or blocks a search for the last calls visits before it gives up.
const MAX_VISITED: usize = 512;

#[derive(Clone, Copy, PartialEq)]
enum After {
    Clobber,
    /// The value from before the call.
    Kept,
    /// Perhaps a result, or an effect that nothing states.
    Unknown,
}

/// What the call `op` leaves in `[addr, addr+size)`. `current` is the call whose
/// arguments are being settled, whose specs are out of `data` meanwhile.
fn after_call(data: &Funcdata, current: &FuncCallSpecs, op: OpId, addr: &Address, size: int4) -> After {
    let fc = if op == current.get_op() {
        current
    } else if let Some(idx) = data.get_call_specs_index(op) {
        data.get_call_specs(idx)
    } else {
        return After::Unknown;
    };
    match fc.has_effect_translate(addr, size) {
        effect_type::UNAFFECTED => After::Kept,
        effect_type::KILLEDBYCALL
            if fc.proto().has_model()
                && fc.proto().characterize_as_output(addr, size) == Containment::NoContainment =>
        {
            After::Clobber
        }
        _ => After::Unknown,
    }
}

fn is_call(data: &Funcdata, op: OpId) -> bool {
    data.obank().get(op).is_some_and(|o| !o.is_dead() && matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
}

/// Is every source a call clobber in this same storage? For a half the callee
/// ignores, also allow the unmodified entry value and earlier call results.
pub(super) fn unplaced(data: &Funcdata, fc: &FuncCallSpecs, vn: VarnodeId, addr: &Address, size: int4, ignored: bool) -> bool {
    let mut work = vec![(vn, 0)];
    let mut seen = std::collections::HashSet::new();
    let mut found = false;
    while let Some((vn, at)) = work.pop() {
        if !seen.insert((vn, at)) {
            continue;
        }
        if seen.len() > MAX_VISITED {
            return false;
        }
        if let Some(next) = cut_from(data, vn, at, size) {
            work.push(next);
            continue;
        }
        let Some(v) = data.vbank().get(vn) else { return false };
        if ignored && (v.is_input() || v.get_def().is_some_and(|id| is_call(data, id))) {
            if &(v.get_addr() + at as i64) != addr { return false; }
            found = true;
            continue;
        }
        let Some(op) = v.get_def().and_then(|op| data.obank().get(op)) else { return false };
        match op.code() {
            OpCode::CPUI_INDIRECT if ignored && !op.is_indirect_creation() => {
                work.extend(op.get_in(0).map(|vn| (vn, at)));
            }
            OpCode::CPUI_INDIRECT if op.is_indirect_creation() => {
                let cause = op
                    .get_in(1)
                    .and_then(|iop| data.vbank().get(iop))
                    .filter(|iop| iop.get_space().get_type() == spacetype::IPTR_IOP)
                    .map(|iop| crate::funcdata_varnode::op_iop_decode(iop.get_offset()));
                let clobber = cause
                    .is_some_and(|call| is_call(data, call) && (ignored || after_call(data, fc, call, addr, size) == After::Clobber));
                // From another register it was moved here, so the caller placed it.
                if !clobber || &(v.get_addr() + at as i64) != addr {
                    return false;
                }
                found = true;
            }
            OpCode::CPUI_COPY => work.extend(op.get_in(0).map(|vn| (vn, at))),
            OpCode::CPUI_MULTIEQUAL => work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)).map(|vn| (vn, at))),
            _ => return false,
        }
    }
    found
}

/// Does every path to the call pass another one that overwrites `[addr, addr+size)`?
fn behind_calls(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let call = fc.get_op();
    let Some(start) = data.obank().get(call).and_then(|op| op.get_parent()) else { return false };
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![(start, data.op_previous_op(call))];
    let mut found = false;
    while let Some((block, mut op)) = work.pop() {
        let mut last = After::Kept;
        while let Some(id) = op.filter(|_| last == After::Kept) {
            if is_call(data, id) {
                last = after_call(data, fc, id, addr, size);
            }
            op = data.op_previous_op(id);
        }
        match last {
            After::Clobber => {
                found = true;
                continue;
            }
            After::Unknown => return false,
            After::Kept => {}
        }
        if seen.len() > MAX_VISITED {
            return false;
        }
        let b = data.bblocks_ref().block(block);
        if b.is_entry_point() || b.size_in() == 0 {
            return false;
        }
        let before = (0..b.size_in()).map(|i| b.get_in(i)).filter(|&p| seen.insert(p));
        work.extend(before.map(|p| (p, data.bb_op_tail(p))));
    }
    found
}

/// Complete the arguments of a call, and pass two halves of one value as a long.
pub(crate) fn arrange_call(fc: &mut FuncCallSpecs, data: &mut Funcdata) {
    let slots: Vec<_> = shared(fc.proto()).collect();
    if slots.is_empty() || fc.is_input_locked() {
        return;
    }
    let entry = fc.get_entry_address().clone();
    let mut active = std::mem::replace(fc.get_active_input(), ParamActive::new(true));
    if data.kuna_protoorder_types(&entry).is_none() {
        drop_scratch(&slots, fc, data, &mut active);
    }
    fill(&slots, &mut active, &[], |s, half| match half {
        Some(k) => states_word(data, fc, s, k),
        None => states_wide(data, fc, s),
    });
    let whole_body = data.kuna_binding_statement(&entry).is_some();
    if let Some(stated) = data.kuna_binding_statement(&entry) {
        use crate::kuna_cycleargs::{left_out, on_stack};
        for i in 0..active.get_num_trials() {
            let t = active.get_trial(i);
            if on_stack(t.get_address()) && left_out(stated, t.get_address(), t.get_size()) {
                active.get_trial_mut(i).mark_no_use();
            }
        }
    }
    for s in &slots {
        let stated_wide = states_wide(data, fc, s);
        let words = [0, 1].map(|k| states_word(data, fc, s, k));
        let named = stated_wide || words != [false, false];
        if named || whole_body {
            // The callee's list names what it takes. The rest is a leftover.
            for ((entry, _), stated) in s.halves.iter().zip(words) {
                if let Some(i) = trial(&active, *entry).filter(|_| !stated && !stated_wide) {
                    active.get_trial_mut(i).mark_no_use();
                }
            }
            if let Some(i) = trial(&active, s.wide).filter(|_| !named) {
                active.get_trial_mut(i).mark_no_use();
            }
        }
        if words != [false, false] {
            continue;
        }
        let (Some(low), Some(high)) = (trial(&active, s.halves[0].0), trial(&active, s.halves[1].0)) else { continue };
        if !active.get_trial(low).is_used() || !active.get_trial(high).is_used() {
            continue;
        }
        let op = fc.get_op();
        let input = |i: int4| {
            let t = active.get_trial(i);
            data.obank().get(op).filter(|_| !t.is_unref())?.get_in(t.get_slot())
        };
        let (Some(l), Some(h)) = (input(low), input(high)) else { continue };
        let slot = active.get_trial(low).get_slot();
        let written_whole = active.get_trial(low).is_cut_from_whole();
        let joined = match join(data, s, op, l, h, stated_wide, written_whole) {
            Ok(Some(vn)) => data.op_set_input(op, vn, slot).is_ok(),
            _ => false,
        };
        if joined {
            let t = active.get_trial_mut(low);
            t.set_address(s.slot(), s.slot_size());
            t.set_entry(Some(s.wide), 0);
            active.get_trial_mut(high).mark_no_use();
        }
    }
    active.sort_trials(fc.proto().model().input().get_entry());
    *fc.get_active_input() = active;
}

/// The long whose halves are `low` and `high`: the value both were cut from, a
/// constant the caller wrote as one (`whole`), or, where the callee takes a
/// long, the two put together.
fn join(
    data: &mut Funcdata,
    s: &Shared,
    call: OpId,
    low: VarnodeId,
    high: VarnodeId,
    stated: bool,
    whole: bool,
) -> KunaResult<Option<VarnodeId>> {
    let size = s.slot_size();
    let bits = 8 * s.half as u32;
    let constant = |data: &Funcdata, vn: VarnodeId| data.vbank().get(vn).filter(|v| v.is_constant()).map(|v| v.get_offset());
    if let (Some(l), Some(h)) = (constant(data, low), constant(data, high)) {
        return Ok((stated || whole).then(|| data.new_constant(size, h << bits | l)));
    }
    let cut = |data: &Funcdata, vn: VarnodeId, at: u64| {
        let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
        (op.code() == OpCode::CPUI_SUBPIECE && constant(data, op.get_in(1)?) == Some(at)).then(|| op.get_in(0))?
    };
    // A word moved to the whole register is a long: its upper half is its sign.
    let sign_of_low = {
        let op = data.vbank().get(high).and_then(|v| v.get_def()).and_then(|op| data.obank().get(op));
        op.is_some_and(|o| {
            o.code() == OpCode::CPUI_INT_SRIGHT
                && o.get_in(0) == Some(low)
                && o.get_in(1).and_then(|c| constant(data, c)) == Some(u64::from(bits - 1))
        })
    };
    let whole = cut(data, low, 0).filter(|&w| Some(w) == cut(data, high, s.half as u64));
    let whole_size = whole.and_then(|w| data.vbank().get(w)).map(|v| v.get_size());
    let (code, first, second) = match whole {
        Some(w) if whole_size == Some(size) => return Ok(Some(w)),
        Some(w) => (OpCode::CPUI_SUBPIECE, w, Some(data.new_constant(4, 0))),
        None if sign_of_low => (OpCode::CPUI_INT_SEXT, low, None),
        None if stated => (OpCode::CPUI_PIECE, high, Some(low)),
        None => return Ok(None),
    };
    let pc = data.obank().get(call).expect("call with trials").get_addr().clone();
    let op = data.new_op(1 + second.is_some() as int4, pc);
    data.op_set_opcode_code(op, code);
    let out = data.new_unique_out(size, op)?;
    data.op_set_input(op, first, 0)?;
    if let Some(second) = second {
        data.op_set_input(op, second, 1)?;
    }
    data.op_insert_before(op, call);
    Ok(Some(out))
}

/// Is `[addr, addr+size)` a whole register that shorter arguments share, from the slot
/// of a long to the guard bits above it?
pub(crate) fn holds_long(proto: &FuncProto, addr: &Address, size: int4) -> bool {
    shared(proto).any(|s| s.slot() == *addr && size > s.slot_size() && s.at(addr, size).is_some())
}

/// Was the callee's whole body recovered without a result?
pub(crate) fn recovered_void(data: &Funcdata, fc: &FuncCallSpecs) -> bool {
    data.kuna_binding_statement(fc.get_entry_address()).is_some_and(|t| t.output.is_none() && t.result.is_none())
}

/// The result slot in the register `[addr, addr+size)` that wider results share.
/// Also where the callee was recovered as `void`: a wrapper of another call looks
/// like that until `kuna_voidret` sees a caller read the result.
pub(crate) fn output_extension(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> Option<Extension> {
    let list = fc.proto().model().output();
    if !list.is_positional() {
        return None;
    }
    list.get_entry()
        .iter()
        .filter_map(|e| e.register_extension.clone())
        .find(|e| e.output.size as int4 == size && e.output.get_addr() == *addr)
        .or_else(|| kuna_pairslots::second_call_result(data, fc, addr, size))
}
