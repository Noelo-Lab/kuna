//! (kuna) How a caller fills the argument registers of a call whose prototype
//! is locked: the registers it writes for the call that the prototype does not
//! declare, and the declared ones whose value reaches the call across another
//! call.
//!
//! A locked prototype decides the call's arguments, so neither changes the C.
//! Both are evidence against the declaration, and the console reports them for
//! a `prototype` directive (`kuna-console/src/kuna_prototype_inputs.rs`).
//!
//! [`record`] runs right after the first heritage, while a write that nothing
//! reads is still in the function. It notes each register the callee's model
//! could take an argument in, outside the declared storage, that the caller
//! writes in the call's own block and whose value has no effect of its own,
//! before the call or after it. [`crossed`] reads the finished
//! function: a declared register argument whose value is the INDIRECT another
//! call left on the register, so the caller never wrote it after that call.
//! Inert unless `Architecture::kuna_locked_call_audit` is set.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode::*;

use crate::context::{OpId, VarnodeId};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;

/// Most values a register is followed through past the call.
const REACH_CAP: usize = 64;

/// Most copies and truncations an argument is followed back through.
const DEF_DEPTH: usize = 4;

/// The undeclared argument registers a caller writes for one locked call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndeclaredWrites {
    /// The call instruction.
    pub call: Address,
    /// The entry of the function the call names.
    pub callee: Address,
    /// Each register written, as storage and size.
    pub registers: Vec<(Address, int4)>,
}

/// Note the undeclared argument registers written for each locked call of `fd`;
/// called once, after the first heritage.
pub(crate) fn record(fd: &mut Funcdata) {
    if fd.get_heritage_pass() != 1 || !fd.get_arch().kuna_locked_call_audit {
        return;
    }
    let found = fd.call_specs().iter().filter_map(|fc| undeclared_writes(fd, fc)).collect();
    fd.kuna_locked_call_writes = found;
}

fn undeclared_writes(fd: &Funcdata, fc: &FuncCallSpecs) -> Option<UndeclaredWrites> {
    if !fc.is_input_locked() || fc.is_dotdotdot() {
        return None;
    }
    let call = fc.get_op();
    let op = fd.obank().get(call)?;
    let block = op.get_parent()?;
    let mut registers = Vec::new();
    // Heritage inserts the call's INDIRECTs right before it.
    let mut cur = op.basic_neighbours().0;
    while let Some(id) = cur {
        let ind = fd.obank().get(id)?;
        if ind.code() != CPUI_INDIRECT {
            break;
        }
        cur = ind.basic_neighbours().0;
        if ind.is_indirect_creation() || effect_of(fd, id) != Some(call) {
            continue;
        }
        let (Some(out), Some(before)) = (ind.get_out(), ind.get_in(0)) else { continue };
        let Some(node) = fd.vbank().get(out) else { continue };
        let (addr, size) = (node.get_addr().clone(), node.get_size());
        if !is_register(&addr)
            || !fc.proto().model().possible_input_param(&addr, size)
            || declares(fc, &addr, size)
        {
            continue;
        }
        let Some(prior) = fd.vbank().get(before) else { continue };
        let written_here = prior
            .get_def()
            .and_then(|d| fd.obank().get(d))
            .is_some_and(|w| {
                !matches!(w.code(), CPUI_INDIRECT | CPUI_MULTIEQUAL) && w.get_parent() == Some(block)
            });
        if written_here && !reaches_effect(fd, before) {
            registers.push((addr, size));
        }
    }
    if registers.is_empty() {
        return None;
    }
    registers.reverse();
    Some(UndeclaredWrites { call: op.get_addr().clone(), callee: fc.get_entry_address().clone(), registers })
}

/// Does the value of `vn` reach an operation with an effect: a memory access,
/// control flow, a return, a write to memory, or a declared argument of a
/// locked call?
/// An argument trial of another call is not one: every such call comes after
/// the call being checked, so the value would cross it, and a trial that does
/// is refused as killed by the call.
fn reaches_effect(fd: &Funcdata, vn: VarnodeId) -> bool {
    let mut seen = vec![vn];
    let mut work = vec![vn];
    while let Some(id) = work.pop() {
        let Some(node) = fd.vbank().get(id) else { continue };
        for d in node.descend_iter() {
            let Some(op) = fd.obank().get(d) else { continue };
            match op.code() {
                CPUI_LOAD | CPUI_STORE | CPUI_BRANCH | CPUI_CBRANCH | CPUI_BRANCHIND | CPUI_RETURN
                | CPUI_CALLOTHER => return true,
                CPUI_CALL | CPUI_CALLIND => {
                    let Some(fc) = fd.get_call_specs_index(d).map(|i| fd.get_call_specs(i)) else { return true };
                    let declared = fc.is_input_locked()
                        && (1..=fc.proto().num_params()).any(|slot| op.get_in(slot) == Some(id));
                    if declared || op.get_in(0) == Some(id) {
                        return true;
                    }
                    continue;
                }
                _ => {}
            }
            let Some(out) = op.get_out() else { continue };
            // Anything but a register or a temporary persists: memory, the stack.
            let persists = fd.vbank().get(out).is_some_and(|o| {
                !is_register(o.get_addr())
                    && o.get_addr().get_space().is_some_and(|s| s.get_type() != spacetype::IPTR_INTERNAL)
            });
            if persists {
                return true;
            }
            if !seen.contains(&out) {
                if seen.len() >= REACH_CAP {
                    return true;
                }
                seen.push(out);
                work.push(out);
            }
        }
    }
    false
}

/// Does the finished function still read a value of `addr`/`size` the call
/// `call` left on the register: an INDIRECT of the call there that has a
/// reader? Then the value the caller wrote before the call survived it, as gcc's
/// interprocedural register allocation keeps a value across a callee it knows
/// leaves the register alone, and the caller may have set it for that reader.
pub fn read_after(fd: &Funcdata, call: OpId, addr: &Address, size: int4) -> bool {
    let Some(space) = addr.get_space().map(|s| s.get_index()) else { return false };
    let (lo, hi) = (addr.get_offset(), addr.get_offset().wrapping_add(size as u64));
    fd.obank().iter_alive().any(|id| {
        let Some(op) = fd.obank().get(id) else { return false };
        if op.code() != CPUI_INDIRECT || op.is_indirect_creation() || effect_of(fd, id) != Some(call) {
            return false;
        }
        let Some(out) = op.get_out().and_then(|v| fd.vbank().get(v)) else { return false };
        let at = out.get_addr();
        at.get_space().map(|s| s.get_index()) == Some(space)
            && at.get_offset() < hi
            && lo < at.get_offset().wrapping_add(out.get_size() as u64)
            && out.descend_iter().any(|d| fd.obank().get(d).is_some_and(|r| !r.is_dead()))
    })
}

/// The declared register arguments of the locked call `fc` whose value another
/// call left on the register: each as (storage, size, that call's instruction).
pub fn crossed(fd: &Funcdata, fc: &FuncCallSpecs) -> Vec<(Address, int4, Address)> {
    let mut found = Vec::new();
    if !fc.is_input_locked() {
        return found;
    }
    let Some(op) = fd.obank().get(fc.get_op()) else { return found };
    let last = (op.num_input() - 1).min(fc.proto().num_params());
    for slot in 1..=last {
        let Some(arg) = op.get_in(slot) else { continue };
        let Some(node) = fd.vbank().get(arg) else { continue };
        if !is_register(node.get_addr()) {
            continue;
        }
        if let Some(other) = crossing(fd, arg).filter(|&c| c != fc.get_op()) {
            if let Some(at) = fd.obank().get(other).map(|o| o.get_addr().clone()) {
                found.push((node.get_addr().clone(), node.get_size(), at));
            }
        }
    }
    found
}

/// The call whose INDIRECT defines `vn`, through copies and truncations.
fn crossing(fd: &Funcdata, mut vn: VarnodeId) -> Option<OpId> {
    for _ in 0..DEF_DEPTH {
        let def = fd.vbank().get(vn)?.get_def()?;
        let op = fd.obank().get(def)?;
        match op.code() {
            CPUI_COPY | CPUI_SUBPIECE => vn = op.get_in(0)?,
            CPUI_INDIRECT if !op.is_indirect_creation() => {
                let call = effect_of(fd, def)?;
                let code = fd.obank().get(call)?.code();
                return matches!(code, CPUI_CALL | CPUI_CALLIND).then_some(call);
            }
            _ => return None,
        }
    }
    None
}

/// The op whose side effect the INDIRECT `ind` stands for.
fn effect_of(fd: &Funcdata, ind: OpId) -> Option<OpId> {
    let iop = fd.obank().get(ind)?.get_in(1)?;
    let node = fd.vbank().get(iop)?;
    (node.get_addr().get_space()?.get_type() == spacetype::IPTR_IOP)
        .then(|| crate::funcdata_varnode::op_iop_decode(node.get_addr().get_offset()))
}

fn is_register(addr: &Address) -> bool {
    addr.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR && s.get_name() == "register")
}

/// Does any declared parameter of `fc` occupy a byte of `addr`/`size`?
fn declares(fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let proto = fc.proto();
    (0..proto.num_params()).filter_map(|i| proto.get_param(i)).any(|p| {
        let at = p.get_address();
        !at.is_invalid() && (0..size).any(|k| addr.overlap_join(k, &at, p.get_size()).is_ok_and(|off| off >= 0))
    })
}
