//! (kuna) The parameters of a function that never returns and never reads them.
//!
//! An exit routine for a bare machine can be one endless loop:
//!
//! ```text
//!   a0l = a5h         the status, kept in a5h over the exit handlers
//!   call 0x44
//!   0x44: nop
//!         goto 0x44
//! ```
//!
//! The body names no parameter, so it was recovered as `void f(void)`, while each
//! caller passes the status: `f(a0)`, which C rejects. Neither side is wrong
//! about the machine. The value stays in the register for as long as the loop
//! runs, so leaving it out of the call would lose an effect of the caller, and
//! only the callers show that the slot is in use.
//!
//! So the callee takes the slots its calls pass, where
//! - its body never leaves: it has no return, call or computed jump, and nothing in it uses
//!   an incoming value of those slots;
//! - every decompiled call of it passes the same slots, as integers or as DATA
//!   pointers. A float is left alone, since a parameter of another type would
//!   convert it;
//! - for each slot, or a later one of its register file, some caller placed the
//!   value: the registers are taken in order, so a used one means that those
//!   before it are taken. What a caller merely left there is no evidence of a
//!   parameter. A value from the caller's own entry was placed where a call that
//!   overwrites the register comes in between;
//! - the convention puts parameters of these types in exactly these slots.
//!
//! A function that returns is left as it is: it can be a callee whose
//! argument is a leftover, which is for its callers to drop.
//!
//! The types state the storage and no more: `unsigned int`, `unsigned long` or
//! `void *`. Only a compiler spec whose default prototype has `positional="all"`
//! has these slots, and only a callee-first run sees the calls.

use std::collections::BTreeMap;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::dtype::type_metatype;
use crate::fspec::{effect_type, FuncCallSpecs, PrototypePieces};
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::kuna_protoorder::{model_storage, stated_key};
use crate::p4_calls::{kuna_pointerslots, kuna_sharedslots};

type Key = (int4, uintb);

/// One argument of a call.
#[derive(Debug, Clone)]
struct Argument {
    addr: Address,
    size: int4,
    pointer: bool,
    /// The caller put the value there.
    placed: bool,
}

/// What the finished decompile of one function says.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// The body takes no parameter and never leaves: the incoming registers it
    /// still uses.
    endless: Option<Vec<(Address, int4)>>,
    /// Its direct calls, `None` for one whose arguments are not all in slots.
    calls: Vec<(Key, Option<Vec<Argument>>)>,
}

/// The facts of each function of a callee-first run.
pub type Ledger = BTreeMap<Key, Facts>;

/// File what the finished function `data`, entered at `entry`, says.
pub fn record(arch: &mut Architecture, entry: &Address, data: &mut Funcdata) {
    if arch.default_fp().and_then(|model| kuna_sharedslots::half_width(model)).is_none() {
        return;
    }
    let Some(own) = stated_key(entry) else { return };
    let mut facts = Facts {
        endless: endless(data).then(|| crate::kuna_entryreads::live_inputs(data)),
        calls: Vec::new(),
    };
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        let live = data.obank().get(fc.get_op()).is_some_and(|op| !op.is_dead() && op.code() == OpCode::CPUI_CALL);
        if let Some(callee) = stated_key(fc.get_entry_address()).filter(|_| live) {
            facts.calls.push((callee, arguments(data, i)));
        }
    }
    if facts.endless.is_none() && facts.calls.is_empty() {
        arch.kuna_terminalargs.remove(&own);
    } else {
        arch.kuna_terminalargs.insert(own, facts);
    }
}

fn endless(data: &Funcdata) -> bool {
    use OpCode::*;
    let proto = data.get_func_proto();
    data.bblocks_get_size() > 0
        && proto.has_store()
        && !proto.is_input_locked()
        && !proto.is_dotdotdot()
        && proto.num_params() == 0
        && [CPUI_RETURN, CPUI_CALL, CPUI_CALLIND, CPUI_BRANCHIND].into_iter().all(|code| {
            data.obank().iter_code(code).all(|id| data.obank().get(id).is_none_or(|op| op.is_dead()))
        })
}

fn arguments(data: &mut Funcdata, call: int4) -> Option<Vec<Argument>> {
    let fc = data.get_call_specs(call);
    if fc.is_dotdotdot() {
        return None;
    }
    let op = data.obank().get(fc.get_op())?;
    let storage = fc.final_input_storage();
    if storage.len() + 1 != op.num_input() as usize { // cast: an input count is not negative
        return None;
    }
    let list = storage.iter().enumerate().map(|(i, (addr, size))| {
        let vn = uncast(data, op.get_in(i as int4 + 1)?)?; // cast: below the input count
        let pointer = kuna_pointerslots::is_slot(fc.proto(), addr, *size);
        (pointer || kuna_sharedslots::is_slot(fc.proto(), addr, *size)).then(|| {
            (vn, Argument { addr: addr.clone(), size: *size, pointer, placed: placed(data, fc, vn, addr, *size) })
        })
    }).collect::<Option<Vec<_>>>()?;
    list.into_iter().map(|(vn, argument)| {
        let ty = data.high_get_type(vn).or_else(|| data.vbank().get(vn).map(|v| Rc::clone(v.get_type())))?;
        let fits = match ty.get_metatype() {
            type_metatype::TYPE_PTR => {
                argument.pointer && ty.get_ptr_to().is_some_and(|to| to.get_metatype() != type_metatype::TYPE_CODE)
            }
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL | type_metatype::TYPE_UNKNOWN => {
                !argument.pointer
            }
            _ => false,
        };
        fits.then_some(argument)
    }).collect()
}

/// The value `vn` copies or converts.
fn uncast(data: &Funcdata, mut vn: VarnodeId) -> Option<VarnodeId> {
    loop {
        let def = data.vbank().get(vn)?.get_def().and_then(|op| data.obank().get(op));
        match def.filter(|op| matches!(op.code(), OpCode::CPUI_CAST | OpCode::CPUI_COPY)) {
            Some(op) => vn = op.get_in(0)?,
            None => return Some(vn),
        }
    }
}

/// Did the caller put `vn` in the slot `[addr, addr+size)` for the call `fc`?
/// Not where it is what the register held on entry or what an earlier call left
/// there, except that an entry value found after a call that overwrites the
/// register was put back.
fn placed(data: &Funcdata, fc: &FuncCallSpecs, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    !kuna_sharedslots::unplaced(data, fc, vn, addr, size, true)
        || (data.vbank().get(vn).is_some_and(|v| v.is_input()) && after_a_kill(data, fc, addr, size))
}

/// Can another call that does not keep `[addr, addr+size)` run before `fc`?
fn after_a_kill(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let Some(block) = data.obank().get(fc.get_op()).and_then(|op| op.get_parent()) else { return false };
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![(block, data.op_previous_op(fc.get_op()))];
    while let Some((block, mut op)) = work.pop() {
        while let Some(id) = op {
            if data.get_call_specs_index(id).is_some_and(|i| {
                data.get_call_specs(i).has_effect_translate(addr, size) != effect_type::UNAFFECTED
            }) {
                return true;
            }
            op = data.op_previous_op(id);
        }
        let b = data.bblocks_ref().block(block);
        let before = (0..b.size_in()).map(|i| b.get_in(i)).filter(|&p| seen.insert(p));
        work.extend(before.map(|p| (p, data.bb_op_tail(p))));
    }
    false
}

/// Give the function `name` at `entry` the parameters that its calls pass, if
/// they show it has any. The caller then decompiles it again.
pub fn park(arch: &mut Architecture, entry: &Address, name: &str) -> bool {
    let Some(pieces) = stated_key(entry).and_then(|key| pieces(arch, key, name)) else { return false };
    if arch.symboltab.function_proto_pieces_across_scopes(entry).is_some() {
        return false;
    }
    arch.set_function_prototype_pieces_at(entry, pieces);
    true
}

fn pieces(arch: &Architecture, key: Key, name: &str) -> Option<PrototypePieces> {
    let live = arch.kuna_terminalargs.get(&key)?.endless.as_ref()?;
    let list = agreed(arch.kuna_terminalargs.values().flat_map(|f| &f.calls).filter(|c| c.0 == key).map(|c| c.1.as_deref()))?;
    if list.iter().any(|a| crate::kuna_entryreads::overlaps(live, &a.addr, a.size)) {
        return None;
    }
    let word = arch.manage().get_default_data_space().map_or(1, |s| s.get_word_size());
    let types = arch.types();
    let intypes = list.iter().map(|a| {
        if a.pointer {
            types.get_type_pointer(a.size, types.get_type_void().ok()?, word).ok()
        } else {
            types.get_base(a.size, type_metatype::TYPE_UINT).ok()
        }
    }).collect::<Option<Vec<_>>>()?;
    let pieces = PrototypePieces {
        name: name.to_string(),
        innames: (0..intypes.len()).map(|i| format!("a{i}")).collect(),
        intypes,
        first_var_arg_slot: -1,
        ..Default::default()
    };
    let slots = model_storage(&pieces, arch)?;
    slots.iter().map(|(a, n)| (a, *n)).eq(list.iter().map(|a| (&a.addr, a.size))).then_some(pieces)
}

/// The list that every call passes, if some caller placed the last slot of each
/// register file in it.
fn agreed<'a>(mut calls: impl Iterator<Item = Option<&'a [Argument]>>) -> Option<Vec<Argument>> {
    let mut list = calls.next()??.to_vec();
    for call in calls {
        let call = call.filter(|call| call.len() == list.len())?;
        for (kept, a) in list.iter_mut().zip(call) {
            if kept.addr != a.addr || kept.size != a.size {
                return None;
            }
            kept.placed |= a.placed;
        }
    }
    let placed = |pointer| list.iter().rfind(|a| a.pointer == pointer).is_none_or(|a| a.placed);
    (!list.is_empty() && placed(true) && placed(false)).then_some(list)
}
