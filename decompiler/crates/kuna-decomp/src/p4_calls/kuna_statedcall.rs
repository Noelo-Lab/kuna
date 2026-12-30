//! (kuna `entrymainproto`) Which calls of a program's entry function take its
//! declaration.
//!
//! `int main(int argc, char **argv, char **envp)` states what the C runtime
//! passes ([`crate::infra::architecture::Architecture::set_stated_entry_prototype_at`]).
//! A program that calls `main` itself, to start over, passes nothing:
//! `std::cout << "Try again\n"; main();`. Locked on that call, the declaration
//! takes whatever the registers or the stack hold for three arguments, and on
//! i386 those are the slots of the call before, which then prints without its
//! own: `std::operator<<(); _main((int)v1,(char **)v2,v3);`.
//!
//! So a call takes the declared parameters only where the caller sets all of
//! them for it ([`passes`]). Any other call keeps the declared `int` result and
//! the convention, and its arguments are recovered, as for a callee with no
//! declaration.
//!
//! In the entry function itself the register `argc` arrives in is wider than an
//! `int`. The runtime fills it with a 32-bit load, which clears the rest, so a
//! body that hands the whole register on hands on `argc`, not
//! `CONCAT44(v1,argc)` with a `v1` nothing assigns ([`above_argument`]).

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId};
use crate::fspec::{FuncProto, PrototypePieces};
use crate::funcdata::Funcdata;

const MAX_STEPS: usize = 4096;

/// The prototype call spec `i` takes from the entry function declared `pieces`,
/// given `declared`, the whole declaration laid out for it. `seed` lays out
/// another under the same convention.
pub(crate) fn at_call(
    data: &Funcdata,
    i: int4,
    pieces: &PrototypePieces,
    declared: FuncProto,
    seed: impl FnOnce(&PrototypePieces) -> Option<FuncProto>,
) -> Option<FuncProto> {
    if passes(data, data.get_call_specs(i).get_op(), &declared) {
        return Some(declared);
    }
    let mut result = pieces.clone();
    result.intypes.clear();
    result.innames.clear();
    result.input_storage.clear();
    let mut proto = seed(&result)?;
    proto.set_input_lock(false);
    Some(proto)
}

/// Whether the caller sets every parameter of `proto` for the call `call_op`: a
/// stack parameter as [`crate::p4_calls::kuna_slotargs::set_for_call`] judges
/// it, a register on every path from the call before. A jump thunk, whose first
/// instruction is the call, hands on its own.
fn passes(data: &Funcdata, call_op: OpId, proto: &FuncProto) -> bool {
    let Some(call) = data.obank().get(call_op) else { return false };
    if call.get_addr() == data.get_address() {
        return true;
    }
    crate::p4_calls::kuna_slotargs::set_for_call(data, call_op, proto) && registers_set(data, call_op, proto)
}

fn registers_set(data: &Funcdata, call_op: OpId, proto: &FuncProto) -> bool {
    let registers: Vec<(Address, int4)> = (0..proto.num_params())
        .filter_map(|j| proto.get_param(j))
        .map(|p| (p.get_address(), p.get_size()))
        .filter(|(a, _)| a.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR))
        .collect();
    if registers.is_empty() {
        return true;
    }
    if registers.len() > 32 {
        return false;
    }
    let Some(call) = data.obank().get(call_op) else { return false };
    let Some(block) = call.get_parent() else { return false };
    let before = |op: OpId| data.obank().get(op).and_then(|o| o.basic_neighbours().0);
    let missing = u32::MAX >> (32 - registers.len());
    let mut work: Vec<(BlockId, Option<OpId>, u32)> = vec![(block, before(call_op), missing)];
    let mut seen: std::collections::BTreeSet<(BlockId, u32)> = std::collections::BTreeSet::new();
    let mut steps = 0usize;
    while let Some((block, mut cur, mut missing)) = work.pop() {
        while let Some(op) = cur.filter(|_| missing != 0).and_then(|id| data.obank().get(id)) {
            steps += 1;
            if steps > MAX_STEPS || matches!(op.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
                return false;
            }
            if let Some(out) = op.get_out().and_then(|v| data.vbank().get(v)) {
                for (bit, (addr, size)) in registers.iter().enumerate() {
                    if out.get_addr().overlap(0, addr, *size) >= 0 || addr.overlap(0, out.get_addr(), out.get_size()) >= 0 {
                        missing &= !(1 << bit);
                    }
                }
            }
            cur = op.basic_neighbours().0;
        }
        if missing == 0 {
            continue;
        }
        let entry = data.bblocks_ref().block(block);
        if entry.is_entry_point() || entry.size_in() == 0 {
            return false;
        }
        for k in 0..entry.size_in() {
            let from = entry.get_in(k);
            if seen.insert((from, missing)) {
                work.push((from, data.bb_op_tail(from), missing));
            }
        }
    }
    true
}

/// Is the `PIECE` `op` a declared argument of a platform-called entry function
/// (a [`stated entry`](Funcdata::kuna_stated_entry), or a Mach-O `main`) under the rest of its register, which nothing writes? Only once the arguments
/// of every call are settled: an extension of `argc` would pass for a value the
/// body computes for the call.
pub(crate) fn above_argument(data: &Funcdata, op: OpId) -> bool {
    let declared = data.kuna_stated_entry || data.kuna_main_handed().is_some();
    if !declared || (0..data.num_calls()).any(|i| data.get_call_specs(i).is_input_active()) {
        return false;
    }
    let Some(piece) = data.obank().get(op) else { return false };
    let Some((high, low)) = piece.get_in(0).zip(piece.get_in(1)) else { return false };
    let Some((high, low)) = data.vbank().get(high).zip(data.vbank().get(low)) else { return false };
    let (first, second) = if low.get_space().is_big_endian() { (high, low) } else { (low, high) };
    low.is_input()
        && low.is_type_lock()
        && high.is_input()
        && !high.is_type_lock()
        && low.get_space().get_type() == spacetype::IPTR_PROCESSOR
        && first.get_space().get_index() == second.get_space().get_index()
        && first.get_offset() + first.get_size() as u64 == second.get_offset()
}

/// Is the return trial of `size` bytes at `addr`, input `slot` of each of `rets`,
/// the result of the program's entry function at every one of them, and used for
/// nothing else?
/// The runtime's `return main(argc,argv,envp);` ending in a jump to `main` hands
/// back the status it exits with. Upstream takes no value for a return that comes
/// straight from a call, and [`crate::p4_calls::kuna_passthrough`], which takes
/// one from a callee recovered in the run, leaves a declared one out. A call
/// that passes no declared argument is the program starting over, whose result
/// its `void` caller drops.
pub(crate) fn returns_result(data: &Funcdata, rets: &[OpId], slot: int4, addr: &Address, size: int4) -> bool {
    if data.get_arch().stated_entries.is_empty() {
        return false;
    }
    let from_entry = |ret: &crate::op::PcodeOp| {
        let vn = ret.get_in(slot)?;
        let call = crate::p4_calls::kuna_passthrough::result_definition(data, vn, false)?;
        let result = data.vbank().get(data.obank().get(call)?.get_out()?)?;
        if result.descend_iter().filter_map(|r| data.obank().get(r)).any(|r| r.code() != OpCode::CPUI_RETURN) {
            return None;
        }
        let spec = data.get_call_specs(data.get_call_specs_index(call)?);
        let output = spec.proto().get_output();
        (data.get_arch().is_stated_entry(spec.get_entry_address())
            && spec.proto().is_input_locked()
            && spec.proto().is_output_locked()
            && &output.get_address() == addr
            && output.get_size() == size)
            .then_some(())
    };
    let live = |&r: &OpId| data.obank().get(r).filter(|o| !o.is_dead() && o.get_halt_type() == 0);
    rets.iter().filter_map(live).all(|r| from_entry(r).is_some())
}
