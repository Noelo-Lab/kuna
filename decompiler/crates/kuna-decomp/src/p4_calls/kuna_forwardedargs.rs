//! (kuna `calltargettype`) The argument registers an indirect call may leave out.
//!
//! `int f(int n) { return ((int (*)(int))0x1230)(n) + 1; }` compiles to a call with
//! `n` still where the caller of `f` put it. No instruction names the register, so
//! recovery finds no argument, and none can be proved missing either: the target is
//! an address nothing in the image describes. Typed from what was recovered, the
//! call would compile and pass whatever the C compiler left in the register.
//!
//! An argument can also be missing although the function wrote it. Recovery drops a
//! register whose value has another use, such as `n` in `a - __umodsi3(a, n)` after
//! `a = b + n`.
//!
//! [`capture`] notes, right after the first heritage, what each argument register can
//! hold at each indirect call: every definition that reaches the call is followed
//! through copies and merges, and a register nothing in the function names keeps its value until a
//! call that overwrites it. What a callee left in the register itself is no argument. Neither is the
//! entry value of a register that carries no argument to the function (Xtensa's `a10`,
//! which a windowed call hands over as `a2`). That call copies every register of the
//! window, so a copy the call instruction makes does not count as a write. One that
//! another instruction makes does: `mov rsi, rbx` sets an argument even where `rbx` is
//! its caller's, as in a part of a function that is decompiled on its own.
//!
//! [`may_be_missing`] asks for the next free register of each class, since the ones
//! after it are taken only once it is. A call with no recovered argument always may. A
//! function declared without a parameter there was given none to forward. A jump also
//! leaves the function's own stack arguments where its target reads arguments, so they
//! count for a call made of a jump.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::{effect_type, FuncProto, ParamEntry};
use crate::funcdata::Funcdata;
use crate::kuna_entryreads::overlaps;

/// How many definitions one register is followed through before it counts as
/// reaching the entry.
const MAX_STEPS: usize = 256;

fn registers(proto: &FuncProto) -> impl Iterator<Item = &ParamEntry> {
    let list = proto.has_model().then(|| proto.model().input_opt()).flatten();
    list.into_iter().flat_map(|l| l.get_entry()).filter(|e| {
        e.get_join_record().is_none() && e.get_space().get_type() == spacetype::IPTR_PROCESSOR && e.is_exclusion()
    })
}

fn storage(e: &ParamEntry) -> (Address, int4) {
    (Address::new(std::rc::Rc::clone(e.get_space()), e.get_base()), e.get_size())
}

/// Record what the argument registers of each indirect call may hold.
pub(crate) fn capture(data: &mut Funcdata) {
    if data.kuna_has_forwardable() {
        return;
    }
    let own: Vec<_> = registers(data.get_func_proto()).map(storage).collect();
    let calls: Vec<Address> = (0..data.num_calls())
        .filter_map(|i| data.obank().get(data.get_call_specs(i).get_op()))
        .map(|o| o.get_addr().clone())
        .collect();
    let mut written = None;
    let mut found = Vec::new();
    for i in 0..data.num_calls() {
        let op = data.get_call_specs(i).get_op();
        let Some(o) = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_CALLIND) else { continue };
        let at = o.get_addr().clone();
        let written = written.get_or_insert_with(|| storage_written(data, &calls));
        let held: Vec<_> = registers(data.get_call_specs(i).proto())
            .map(storage)
            .filter_map(|(addr, size)| held(data, &own, &calls, written, op, &addr, size).map(|h| (addr, size, h)))
            .collect();
        found.push((at, held));
    }
    data.kuna_set_forwardable(found);
}

/// What an argument register may hold at a call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Held {
    /// A value the function itself put there.
    Written,
    /// What the caller of the function put there.
    Entry,
}

/// The storage that instructions other than the calls at `calls` write.
fn storage_written(data: &Funcdata, calls: &[Address]) -> Vec<(Address, int4)> {
    let mut written: Vec<(Address, int4)> = Vec::new();
    for v in data.vbank().iter_loc().filter_map(|id| data.vbank().get(id)) {
        let Some(def) = v.get_def().and_then(|d| data.obank().get(d)) else { continue };
        if v.get_space().get_type() != spacetype::IPTR_PROCESSOR
            || matches!(def.code(), OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL)
            || calls.contains(def.get_addr())
            || written.last().is_some_and(|(a, n)| a == v.get_addr() && *n == v.get_size())
        {
            continue;
        }
        written.push((v.get_addr().clone(), v.get_size()));
    }
    written
}

/// `None` when every path to the call left the register to an earlier callee.
fn held(
    data: &Funcdata,
    own: &[(Address, int4)],
    calls: &[Address],
    written: &[(Address, int4)],
    op: OpId,
    addr: &Address,
    size: int4,
) -> Option<Held> {
    let Some(o) = data.obank().get(op) else { return Some(Held::Written) };
    let here = [(addr.clone(), size)];
    let trials: Vec<VarnodeId> = (1..o.num_input())
        .filter_map(|k| o.get_in(k))
        .filter(|&v| data.vbank().get(v).is_some_and(|v| overlaps(&here, v.get_addr(), v.get_size())))
        .collect();
    if trials.is_empty() {
        // The call reads nothing there although the function sets it: what the call
        // finds in the register is unknown.
        if overlaps(written, addr, size) {
            return Some(Held::Written);
        }
        return (overlaps(own, addr, size) && !overwritten_by_a_call(data, op, addr, size)).then_some(Held::Entry);
    }
    let mut found = None;
    let (mut moved, mut outside) = (false, false);
    let mut seen = trials;
    let mut next = 0;
    while let Some(&vn) = seen.get(next) {
        next += 1;
        if next > MAX_STEPS {
            return Some(Held::Written);
        }
        let Some(v) = data.vbank().get(vn) else { return Some(Held::Written) };
        if v.is_input() {
            if overlaps(own, v.get_addr(), v.get_size()) {
                if !overlaps(&here, v.get_addr(), v.get_size()) {
                    return Some(Held::Written);
                }
                found = Some(Held::Entry);
            } else {
                outside = true;
            }
            continue;
        }
        // What nothing defines is a constant.
        let Some(def) = v.get_def().and_then(|d| data.obank().get(d)) else { return Some(Held::Written) };
        moved |= def.code() == OpCode::CPUI_COPY && !calls.contains(def.get_addr());
        let through = match def.code() {
            // A callee's result is no leftover once it is moved to another register.
            OpCode::CPUI_INDIRECT if def.is_indirect_creation() => {
                if !overlaps(&here, v.get_addr(), v.get_size()) {
                    return Some(Held::Written);
                }
                continue;
            }
            OpCode::CPUI_INDIRECT | OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE => 1,
            OpCode::CPUI_PIECE | OpCode::CPUI_MULTIEQUAL => def.num_input(),
            _ => return Some(Held::Written),
        };
        for from in (0..through).filter_map(|k| def.get_in(k)) {
            if !seen.contains(&from) {
                seen.push(from);
            }
        }
    }
    if moved && outside { Some(Held::Written) } else { found }
}

/// Does a call on every path to `op` leave `[addr, addr+size)` to its callee?
fn overwritten_by_a_call(data: &Funcdata, op: OpId, addr: &Address, size: int4) -> bool {
    (0..data.num_calls()).map(|i| data.get_call_specs(i)).any(|fc| {
        fc.get_op() != op
            && fc.proto().has_effect(addr, size) == effect_type::KILLEDBYCALL
            && comes_first(data, fc.get_op(), op)
    })
}

/// Does `first` run on every path to `op`?
fn comes_first(data: &Funcdata, first: OpId, op: OpId) -> bool {
    let block = |id| data.obank().get(id).and_then(|o| o.get_parent());
    let (Some(a), Some(b)) = (block(first), block(op)) else { return false };
    if a != b {
        return data.bblocks_ref().dominates(a, Some(b));
    }
    let after = |id| data.obank().get(id).and_then(|o| o.basic_neighbours().1);
    std::iter::successors(after(first), |&id| after(id)).any(|id| id == op)
}

/// May the call `op` pass a register that its recovered arguments leave out?
pub(crate) fn may_be_missing(data: &Funcdata, op: OpId) -> bool {
    let Some(fc) = data.get_call_specs_index(op).map(|i| data.get_call_specs(i)) else { return true };
    let passed = fc.final_input_storage();
    if passed.is_empty() {
        return true;
    }
    let Some(held) = data.obank().get(op).and_then(|o| data.kuna_forwardable(o.get_addr())) else { return true };
    let own = data.get_func_proto();
    let declared: Option<Vec<_>> = own.is_input_locked().then(|| {
        (0..own.num_params()).filter_map(|i| own.get_param(i)).map(|p| (p.get_address(), p.get_size())).collect()
    });
    let entries: Vec<_> = registers(fc.proto()).collect();
    let taken = |e: &ParamEntry| {
        let (addr, size) = storage(e);
        overlaps(passed, &addr, size)
    };
    let groups: Vec<int4> = entries.iter().filter(|e| taken(e)).flat_map(|e| e.get_all_groups()).copied().collect();
    let free = |e: &ParamEntry| !taken(e) && !e.get_all_groups().iter().any(|g| groups.contains(g));
    if fc.is_jump_fallback() {
        let on_stack = |a: &Address| a.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE);
        let forwards = match &declared {
            Some(d) => d.iter().any(|(a, n)| on_stack(a) && !overlaps(passed, a, *n)),
            // Nothing says how many it has. The stack is used once a class is out of registers.
            None => entries.iter().filter(|e| taken(e)).any(|t| !entries.iter().any(|e| free(e) && e.get_type() == t.get_type()))
                || entries.is_empty(),
        };
        if forwards {
            return true;
        }
    }
    let mut asked = Vec::new();
    entries.iter().filter(|e| free(e)).any(|e| {
        let class = e.get_type();
        if asked.contains(&class) {
            return false;
        }
        asked.push(class);
        let (addr, size) = storage(e);
        let here = [(addr, size)];
        held.iter().filter(|(a, n, _)| overlaps(&here, a, *n)).any(|(a, n, h)| match h {
            Held::Written => true,
            Held::Entry => declared.as_ref().is_none_or(|d| overlaps(d, a, *n)),
        })
    })
}
