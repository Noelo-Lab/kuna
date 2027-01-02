//! (kuna `structmerge flow`) Whose return type a function's printed C rests on.
//!
//! C scales `f(x)[2]` by what `f` returns and converts `long v = f(x)` from it,
//! so the text of a caller is right only beside the return type it was printed
//! against. A round that changes what a function returns has to print every such
//! caller again, and needs to know which they are.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;

use super::{key_of, Key, MAX_COPIES};
use crate::context::VarnodeId;
use crate::dtype::Datatype;
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;

/// How many values the walk from what a function returns may visit.
const MAX_HANDED_ON: usize = 16 * MAX_COPIES;

/// What the C of one function's latest decompile says of return types.
#[derive(Debug, Clone, Default)]
pub struct Uses {
    /// The type the function returns.
    pub output: Option<Rc<Datatype>>,
    /// The callees whose return type the C rests on, and whether the function
    /// returns such a result, or an address made from one: its own return type
    /// then follows the callee's.
    pub reads: BTreeMap<Key, bool>,
    /// The callees whose result it only converts explicitly, in the same terms:
    /// `(long)f(x)` is right whatever pointer `f` returns.
    pub converts: BTreeMap<Key, bool>,
}

/// How the C takes the result of one call.
enum Taken {
    /// Dropped, or only compared with a null: any pointer does.
    Any,
    Converted,
    Typed,
}

/// Is the result of `call`, printed where it is used, right in any type?
fn taken(fd: &Funcdata, out: VarnodeId) -> Taken {
    let Some(v) = fd.vbank().get(out) else { return Taken::Any };
    if v.has_no_descend() && !v.is_persist() && !v.is_addr_tied() {
        return Taken::Any;
    }
    if !v.is_implied() {
        return Taken::Typed;
    }
    let mut converted = false;
    for u in v.descend_iter() {
        let Some(op) = fd.obank().get(u) else { continue };
        let null = |slot| {
            op.get_in(slot).and_then(|i| fd.vbank().get(i)).is_some_and(|i| i.is_constant() && i.get_offset() == 0)
        };
        match op.code() {
            OpCode::CPUI_CAST => converted = true,
            OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL if null(0) || null(1) => {}
            _ => return Taken::Typed,
        }
    }
    if converted {
        Taken::Converted
    } else {
        Taken::Any
    }
}

/// Every value a `RETURN` returns, or an address it returns is made from.
fn handed_on(fd: &Funcdata) -> BTreeSet<VarnodeId> {
    let mut work = crate::kuna_structsynth::returned_values(fd);
    let mut seen = BTreeSet::new();
    while let Some(vn) = work.pop() {
        if seen.len() >= MAX_HANDED_ON || !seen.insert(vn) {
            continue;
        }
        let Some(op) = fd.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else { continue };
        if matches!(
            op.code(),
            OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_MULTIEQUAL
                | OpCode::CPUI_INDIRECT
                | OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_PTRADD
                | OpCode::CPUI_PTRSUB
        ) {
            work.extend((0..op.num_input()).filter_map(|i| op.get_in(i)));
        }
    }
    seen
}

/// File what the decompile just made of the function at `entry` prints against.
pub fn note(arch: &mut Architecture, entry: &Address, fd: &Funcdata) {
    let Some(me) = key_of(entry) else { return };
    let proto = fd.get_func_proto();
    let output = proto.has_store().then(|| proto.get_output_type().cloned()).flatten();
    let mut uses = Uses { output, ..Default::default() };
    let returned = handed_on(fd);
    for i in 0..fd.num_calls() {
        let fc = fd.get_call_specs(i);
        let callee = fc.get_entry_address();
        let Some(callee) = key_of(callee).filter(|_| !callee.is_invalid()) else { continue };
        let Some(out) = fd.obank().get(fc.get_op()).filter(|o| !o.is_dead()).and_then(|o| o.get_out()) else {
            continue;
        };
        let rows = match taken(fd, out) {
            Taken::Any => continue,
            Taken::Converted => &mut uses.converts,
            Taken::Typed => &mut uses.reads,
        };
        *rows.entry(callee).or_default() |= returned.contains(&out);
    }
    arch.kuna_structflow.uses.insert(me, uses);
}

/// Do two functions return one type?
pub fn same_output(a: Option<&Rc<Datatype>>, b: Option<&Rc<Datatype>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a.compare(b, 10).is_ok_and(|c| c == 0),
        _ => false,
    }
}
