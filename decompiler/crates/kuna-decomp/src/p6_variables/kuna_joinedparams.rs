//! (kuna) A stack parameter that the body reads only through joined addresses.
//!
//! A Carmel function can be entered with a load of `sp` or `r7` in flight, so the
//! address of each frame word joins others ([`super::kuna_framejoin`]) and
//! `*(r7 + 4)` stays a load through a pointer. No Varnode in the stack space reads
//! the argument, input recovery had no trial for it, and the C took the address of
//! a word that nothing declares.
//!
//! The words are a parameter where the convention says so. The loads have to cover
//! one block without a gap, and the convention has to put a value of that size
//! just there after the register parameters the function has. ccarm passes `y` of
//! `copysign(double x, double y)` in memory because `a2` alone cannot hold it.
//! One word there is no `int`: that would have come in a free register. The size
//! says nothing about the type, and a structure of four words travels like a
//! `double`.
//!
//! The address of the first word is that of the whole parameter, and the body can do
//! more with it: `atan2` passes `&y` on. One of a later word can be the end of a last
//! named argument, from where a variadic function goes on to the unnamed ones. So
//! nothing but loads may use a later word, and nothing may write to one: then the first
//! value read need not be the caller's.
//!
//! ccarm passes the last named argument of a variadic function in memory whatever
//! registers are free, with the unnamed ones behind it, and `va_start` is `&last + 1`.
//! A value in the first stack slot that belongs in a register, with an address right
//! behind it that is used and not loaded, is that argument. Its list gets a `...`: one
//! without would pass the same argument in the register.

use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_class, type_metatype, Datatype};
use crate::fspec::{FuncCallSpecs, ParamActive, ParameterPieces, PrototypePieces};
use crate::funcdata::Funcdata;

use super::kuna_framejoin::{addresses, uses};

/// The widest scalar.
const WIDEST: u64 = 8;

/// What the body does with a word of the stack arguments through its address.
#[derive(Default)]
struct Word {
    /// The width it is loaded at.
    loaded: Option<u64>,
    /// The address is also stored, passed on or stepped.
    taken: bool,
}

/// Add the uses of the frame address `address` to `word`. `None` where the body
/// writes there or loads several widths.
fn note(data: &Funcdata, address: VarnodeId, word: &mut Word) -> Option<()> {
    for (read, op) in uses(data, address) {
        let o = data.obank().get(op)?;
        match o.code() {
            OpCode::CPUI_MULTIEQUAL => {}
            OpCode::CPUI_LOAD if o.get_in(1) == Some(read) => {
                let width = data.vbank().get(o.get_out()?)?.get_size() as u64;
                if word.loaded.replace(width).is_some_and(|other| other != width) {
                    return None;
                }
            }
            OpCode::CPUI_STORE if o.get_in(1) == Some(read) => return None,
            _ => word.taken = true,
        }
    }
    Some(())
}

/// A stack argument that the body loads through joined addresses.
struct Argument {
    at: Address,
    size: int4,
    /// The address right behind it is used, and nothing is loaded there.
    behind: bool,
}

fn argument(data: &Funcdata, space: &Rc<AddrSpace>) -> Option<Argument> {
    let proto = data.get_func_proto();
    let mut words: BTreeMap<u64, Word> = BTreeMap::new();
    for (offset, address) in addresses(data, space) {
        let at = Address::new(Rc::clone(space), offset);
        // An address that nothing reads any more is no use of the word.
        if proto.possible_input_param(&at, 1) && !uses(data, address).is_empty() {
            note(data, address, words.entry(offset).or_default())?;
        }
    }
    let start = *words.keys().next()?;
    let mut end = start;
    let mut behind = false;
    for (&offset, word) in &words {
        match word.loaded {
            _ if behind || offset != end => return None,
            Some(size) if !word.taken || offset == start => end = offset.checked_add(size)?,
            None if word.taken && offset != start => behind = true,
            _ => return None,
        }
    }
    (start < end && end - start <= WIDEST).then(|| Argument {
        at: Address::new(Rc::clone(space), start),
        size: (end - start) as int4,
        behind,
    })
}

/// Where the convention puts a value of `size` bytes, found at `at`, behind the other parameters that
/// `active` has. `None` where it does not put those where they are: then their list is
/// not the function's, and says nothing about the next one.
fn next_storage(data: &Funcdata, active: &ParamActive, at: &Address, size: int4) -> Option<Address> {
    let arch = data.get_arch();
    let types = arch.types()?;
    let model = data.get_func_proto().model();
    let entries = model.input_opt().filter(|list| list.is_positional())?.get_entry();
    let mut known: Vec<(u64, Address, Rc<Datatype>)> = Vec::new();
    for trial in (0..active.get_num_trials()).map(|i| active.get_trial(i)).filter(|t| t.is_used() && t.get_address() != at) {
        let (addr, width) = (trial.get_address().clone(), trial.get_size());
        let space = addr.get_space()?;
        let order = match space.get_type() {
            // A pair takes the place of its low register.
            spacetype::IPTR_JOIN => {
                let record = arch.manage().find_join(addr.get_offset()).ok()?;
                record.get_piece(record.num_pieces().checked_sub(1)?).offset
            }
            spacetype::IPTR_PROCESSOR => addr.get_offset(),
            // Another stack parameter would have to come first.
            _ => return None,
        };
        let pointer = trial.get_entry().is_some_and(|e| entries[e].get_type() == type_class::TYPECLASS_PTR);
        let ty = if pointer {
            types.get_type_pointer(width, types.get_type_void().ok()?, 1).ok()?
        } else {
            types.get_base(width, type_metatype::TYPE_UNKNOWN).ok()?
        };
        known.push((order, addr, ty));
    }
    known.sort_by_key(|&(order, ..)| order);
    let mut pieces = PrototypePieces { outtype: Some(types.get_type_void().ok()?), ..Default::default() };
    pieces.intypes.extend(known.iter().map(|(_, _, ty)| Rc::clone(ty)));
    pieces.intypes.push(types.get_base(size, type_metatype::TYPE_UNKNOWN).ok()?);
    pieces.innames.resize(pieces.intypes.len(), String::new());
    let mut storage: Vec<ParameterPieces> = Vec::new();
    model.assign_parameter_storage(&pieces, &mut storage, true, types, arch.manage()).ok()?;
    let known: Vec<Address> = known.into_iter().map(|(_, addr, _)| addr).collect();
    last_storage(&storage, &known).cloned()
}

/// The last address of `storage`, whose first entry is the result, if the ones between
/// are exactly `known` and none is passed in a way of its own.
fn last_storage<'a>(storage: &'a [ParameterPieces], known: &[Address]) -> Option<&'a Address> {
    let (last, before) = storage.get(1..)?.split_last()?;
    let same = before.len() == known.len()
        && before.iter().zip(known).all(|(piece, addr)| piece.flags == 0 && piece.addr == *addr);
    (same && last.flags == 0 && !last.addr.is_invalid()).then_some(&last.addr)
}

/// Is `at` in registers, with all its pieces if it joins some?
fn in_registers(manage: &AddrSpaceManager, at: &Address) -> bool {
    at.get_space().is_some_and(|space| match space.get_type() {
        spacetype::IPTR_PROCESSOR => is_register_space(space),
        spacetype::IPTR_JOIN => manage.find_join(at.get_offset()).is_ok_and(|record| {
            record.num_pieces() > 0
                && (0..record.num_pieces()).all(|i| record.get_piece(i).space.as_ref().is_some_and(is_register_space))
        }),
        _ => false,
    })
}

fn is_register_space(space: &Rc<AddrSpace>) -> bool {
    space.get_type() == spacetype::IPTR_PROCESSOR && space.get_name() == "register"
}

/// The last named argument of a variadic function that the body reads as an ordinary word of the
/// stack. Input recovery has a trial for it then, and only the address behind it is to be found.
fn read_directly(data: &Funcdata, active: &ParamActive, space: &Rc<AddrSpace>) -> Option<Argument> {
    let mut on_stack = (0..active.get_num_trials()).map(|i| active.get_trial(i)).filter(|t| {
        t.is_used() && t.get_address().get_space().is_some_and(|s| s.get_index() == space.get_index())
    });
    let (last, None) = (on_stack.next()?, on_stack.next()) else { return None };
    let (at, size) = (last.get_address().clone(), last.get_size());
    let end = at.get_offset().checked_add(size as u64)?;
    let mut behind = false;
    for (offset, address) in addresses(data, space) {
        if !data.get_func_proto().possible_input_param(&Address::new(Rc::clone(space), offset), 1) || uses(data, address).is_empty() {
            continue;
        }
        let mut word = Word::default();
        note(data, address, &mut word)?;
        match offset {
            _ if offset == end && word.taken && word.loaded.is_none() => behind = true,
            _ if (at.get_offset()..end).contains(&offset) => {}
            _ => return None,
        }
    }
    behind.then_some(Argument { at, size, behind })
}

/// Give `active` a trial for the stack parameter that only joined addresses read, unless it has
/// one. Returns whether unnamed arguments follow it.
pub(crate) fn fill_own(data: &Funcdata, active: &mut ParamActive) -> bool {
    let Some(space) = data.get_arch().manage().get_stack_space() else { return false };
    let direct = read_directly(data, active, space);
    let known = direct.is_some();
    let Some(Argument { at, size, behind }) = direct.or_else(|| argument(data, space)) else { return false };
    let Some(place) = next_storage(data, active, &at, size) else { return false };
    // Behind a value that no register can hold, another argument can follow.
    let proven = if behind { in_registers(data.get_arch().manage(), &place) } else { place == at };
    if !proven {
        return false;
    }
    let entries = data.get_func_proto().model().input();
    let Some(entry) = entries.find_entry(&at, size, true) else { return false };
    if behind && entries.get_entry()[entry].get_base() != at.get_offset() {
        return false;
    }
    if known {
        return true;
    }
    let slot = active.get_num_trials();
    active.register_trial(&at, size);
    let trial = active.get_trial_mut(slot);
    trial.mark_unref();
    trial.set_entry(Some(entry), 0);
    trial.mark_used();
    active.sort_trials(entries.get_entry());
    behind
}

/// `&last + 1`, for the stack address `at` where the unnamed arguments of a function
/// recovered by [`fill_own`] start.
pub(crate) fn unnamed_start(data: &Funcdata, at: &Address) -> Option<String> {
    let proto = data.get_func_proto();
    if !data.get_arch().private_registers || !proto.is_dotdotdot() {
        return None;
    }
    // `va_start` takes the last named argument, not any that ends there.
    let last = proto.get_param(proto.num_params().checked_sub(1)?)?;
    let start = last.get_address();
    if start.get_space()?.get_index() != at.get_space()?.get_index()
        || start.get_offset().checked_add(last.get_size() as u64) != Some(at.get_offset())
    {
        return None;
    }
    let found = data.get_scope_local()?.query_container_for_link(&start, &Address::new_invalid())?;
    Some(format!("((void *)(&{} + 1))", found.display_name))
}

/// Is the `PTRSUB` `op` the address of a later word of a stack parameter? A scalar
/// has no member there. The sum that upstream makes of such an address starts from
/// the entry stack pointer, whose value no C has.
pub(crate) fn inside_parameter(data: &Funcdata, op: OpId) -> bool {
    if !data.get_arch().private_registers {
        return false;
    }
    let at = data.obank().get(op).and_then(|o| o.get_in(1)).and_then(|offset| data.resolve_spacebase_ref_addr(offset));
    let (Some(at), Some(scope)) = (at, data.get_scope_local()) else { return false };
    at.get_space().is_some_and(|space| space.get_index() == scope.get_space_id().get_index())
        && scope
            .query_container_for_link_matching(&at, 1, &Address::new_invalid(), |symbol| {
                symbol.get_category() == crate::database::symbol_category::FUNCTION_PARAMETER
            })
            .is_some_and(|found| found.sym_off > 0)
}

/// Give the call `idx` the stack arguments that its callee was recovered with.
///
/// The caller pushes them through joined addresses too, so no stack Varnode holds
/// one, and heritage finds no trial. Read them where the callee does, from the
/// stack pointer at the call: the sums join as the addresses of the pushes do.
/// Each word can be a local of its own, so each is a load of its own.
pub(crate) fn link_call(data: &mut Funcdata, idx: int4) {
    if !data.get_arch().private_registers {
        return;
    }
    let unit = data.get_arch().manage().get_default_data_space().map_or(1, |s| s.get_word_size() as int4);
    let fc = data.get_call_specs(idx);
    if fc.is_input_locked() || fc.is_dotdotdot() {
        return;
    }
    let op = fc.get_op();
    let entry = fc.get_entry_address();
    let named = data.kuna_protoorder_variadic(entry).map(|named| &named.params);
    let variadic = named.is_some();
    let mut stated: Vec<(Address, int4)> = named
        .or_else(|| data.kuna_protoorder_types(entry).map(|types| &types.inputs))
        .into_iter()
        .flatten()
        .filter(|(at, size, _)| {
            at.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE) && *size > 0 && size % unit == 0
        })
        .map(|(at, size, _)| (at.clone(), *size))
        .collect();
    if let Some(unnamed) = variadic.then(|| unnamed_words(data, op, &stated, unit)).flatten() {
        stated.extend(unnamed);
    } else if variadic && !stated.is_empty() {
        let place = data.obank().get(op).map(|o| o.get_addr().clone()).unwrap_or_default();
        data.warning("Unnamed arguments of this call are not recovered", &place);
    }
    for (at, size) in stated {
        let Ok(value) = words_at(data, op, &at, size, unit) else { continue };
        let last = data.obank().get(op).map_or(0, |o| o.num_input());
        if data.op_insert_input(op, value, last).is_err() {
            continue;
        }
        let active = data.get_call_specs_mut(idx).get_active_input();
        let trial = active.get_num_trials();
        active.register_trial(&at, size);
        active.get_trial_mut(trial).mark_active();
    }
}

/// Has [`link_call`] settled which stack words `call` passes? What else lies on the stack
/// there can be a saved register, and is no argument of a variadic function.
pub(crate) fn linked_stack(data: &Funcdata, call: &FuncCallSpecs, at: &Address) -> bool {
    let stack = |at: &Address| at.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE);
    data.get_arch().private_registers
        && stack(at)
        && !call.is_input_locked()
        && data
            .kuna_protoorder_variadic(call.get_entry_address())
            .is_some_and(|named| named.params.iter().any(|(at, _, _)| stack(at)))
}

/// Is input `slot` of the call `op` an unnamed word whose decimal constant C would take
/// for a `long`? No prototype converts it back, so it would push two words.
pub(crate) fn unnamed_unsigned(data: &Funcdata, op: OpId, slot: int4) -> bool {
    if !data.get_arch().private_registers {
        return false;
    }
    let Some(node) = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_CALL) else { return false };
    let large = node.get_in(slot).and_then(|vn| data.vbank().get(vn)).is_some_and(|value| {
        value.is_constant() && (1..8).contains(&value.get_size()) && value.get_offset() >> (8 * value.get_size() - 1) != 0
    });
    large
        && data
            .call_specs()
            .iter()
            .find(|call| call.get_op() == op)
            .and_then(|call| data.kuna_protoorder_variadic(call.get_entry_address()))
            .is_some_and(|named| slot as usize > named.params.len())
}

/// The unnamed words behind the stack arguments `named`, if the caller is proven to
/// count them all. Each is an argument of its own. Neither the layout nor the pushes
/// tell which ones make up a long or a structure, and words land in the same places.
fn unnamed_words(data: &Funcdata, call: OpId, named: &[(Address, int4)], unit: int4) -> Option<Vec<(Address, int4)>> {
    let counted = data.kuna_reclaimed_args.get(&call)?;
    let (first, _) = named.first()?;
    let mut behind = first.clone();
    for (at, size) in named {
        if *at != behind {
            return None;
        }
        behind = at + *size as i64;
    }
    // The callee's stack addresses start at the free word below the link.
    let unit = unit as u64;
    let start = (u64::from(counted.link) + 1) * unit;
    let end = start + u64::from(counted.words) * unit;
    if first.get_offset() != start || behind.get_offset() > end {
        return None;
    }
    let count = (end - behind.get_offset()) / unit;
    Some((0..count).map(|i| (&behind + (i * unit) as i64, unit as int4)).collect())
}

/// The `size` bytes at the callee's stack address `at`, loaded word by word in
/// front of `call`.
fn words_at(data: &mut Funcdata, call: OpId, at: &Address, size: int4, unit: int4) -> KunaResult<VarnodeId> {
    let space = at.get_space().cloned().ok_or_else(|| KunaError::lowlevel("stack argument without a space"))?;
    if size == unit {
        return data.op_stack_load(&space, at.get_offset(), unit as u32, call, None, false);
    }
    // The words of a long belong together, and the longs of a wider value.
    let words = (size / unit) as u32;
    let first = unit * (words.next_power_of_two() / 2) as int4;
    let front = words_at(data, call, at, first, unit)?;
    let back = words_at(data, call, &(at + first as i64), size - first, unit)?;
    let (high, low) = if space.is_big_endian() { (front, back) } else { (back, front) };
    let place = data.obank().get(call).map(|o| o.get_addr().clone()).unwrap_or_default();
    let piece = data.new_op(2, place);
    data.op_set_opcode_code(piece, OpCode::CPUI_PIECE);
    let out = data.new_unique_out(size, piece)?;
    data.op_set_input(piece, high, 0)?;
    data.op_set_input(piece, low, 1)?;
    data.op_insert_before(piece, call);
    Ok(out)
}

#[cfg(test)]
#[path = "kuna_joinedparams/tests.rs"]
mod tests;
