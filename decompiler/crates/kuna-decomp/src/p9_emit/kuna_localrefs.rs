//! (kuna) An `&local` reference is a use of the local on the `variables` JSON
//! surface.
//!
//! A frame local whose address the function takes prints as `&v1` (a call
//! argument, `waitpid(pid,&stat_loc,0)`) or as a member address
//! (`sigemptyset(&act.field_0x8)`). Neither is a Varnode of the local's storage:
//! the token is the offset constant of a `PTRSUB(spacebase, off)`, bound to the
//! local's Symbol by `ActionNameVars::linkSpacebaseSymbol` and carried on the
//! constant's HighVariable as `kuna_ref_symbol`. The row's evidence was collected
//! from the local's storage only, so a line that shows the local only by address
//! was missing from its `line_numbers`, and its `addresses` never held the
//! instruction that takes the address: a local filled by a call and read
//! afterwards reported only the reads, and a consumer pairing variables by where
//! they are used found nothing in common with the call that fills it.
//!
//! A printed reference adds its line to the row's `line_numbers`. It adds the
//! address of the instruction its `PTRSUB` sits on only when that instruction
//! computes a frame address into a register (`lea 0x4(%rsp),%rsi`,
//! `add r3,sp,#4`, `mov %rsp,%rdi`): a reference the decompiler rebuilt where a
//! held copy of the address is used (a load through it, a register move, a store)
//! sits on an instruction that does not take the address, and adds its line
//! only. The rest of the line belongs to the other operands of the call, so it is
//! not claimed. `kuna_paramrefdecl` attributes the same references to a
//! parameter.

use crate::architecture::Architecture;
use crate::database::{symbol_category, SymbolId};
use crate::funcdata::Funcdata;
use kuna_base::address::Address;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// One reference token: its varref and the address of the instruction that
/// computes the referenced address, when its `PTRSUB` sits on one.
type Reference = (u64, Option<u64>);

/// The `&symbol` references of one function, by the plain local Symbol each is
/// bound to.
pub struct LocalReferences {
    by_symbol: BTreeMap<SymbolId, Vec<Reference>>,
}

impl LocalReferences {
    /// Collect every reference high of `fd` bound to a `no_category` Symbol;
    /// `arch` lifts the instructions the references sit on.
    pub fn of(arch: &Architecture, fd: &Funcdata) -> Self {
        let mut by_symbol: BTreeMap<SymbolId, Vec<Reference>> = BTreeMap::new();
        let Some(lm) = fd.get_scope_local() else { return Self { by_symbol } };
        let mut computes: BTreeMap<u64, bool> = BTreeMap::new();
        for (_, high) in fd.high_bank().iter() {
            let Some(sym) = high.kuna_ref_symbol() else { continue };
            if lm.symbol_category(sym) != symbol_category::NO_CATEGORY {
                continue;
            }
            let refs = by_symbol.entry(sym).or_default();
            for index in 0..high.num_instances() {
                let vn_id = high.get_instance(index);
                let Some(vn) = fd.vbank().get(vn_id) else { continue };
                let op_address = fd
                    .lone_descend(vn_id)
                    .and_then(|op| fd.obank().get(op))
                    .map(|op| op.get_addr())
                    .filter(|addr| addr.get_space().is_some())
                    .filter(|addr| {
                        *computes
                            .entry(addr.get_offset())
                            .or_insert_with(|| instruction_computes_frame_address(arch, addr))
                    })
                    .map(|addr| addr.get_offset());
                refs.push((vn.get_create_index() as u64, op_address));
            }
        }
        Self { by_symbol }
    }

    /// The references bound to the local Symbol whose storage is exactly the
    /// frame row `[offset, offset + size)`; none when no Symbol has that storage
    /// (a frame slot only an earlier layout pass recovered).
    pub fn for_frame_row(&self, fd: &Funcdata, offset: i64, size: i64) -> &[Reference] {
        if self.by_symbol.is_empty() {
            return &[];
        }
        let Some(lm) = fd.get_scope_local() else { return &[] };
        let space = lm.get_space_id();
        let addr = Address::new(Rc::clone(space), space.wrap_offset(offset as u64));
        let Some((sym, _)) = lm.containing_symbol_for_storage(&addr) else { return &[] };
        let Some(refs) = self.by_symbol.get(&sym) else { return &[] };
        let exact = lm
            .symbol_storage(sym)
            .iter()
            .any(|(start, width)| *start == addr && *width as i64 == size);
        if exact {
            refs
        } else {
            &[]
        }
    }
}

/// Add the printed references among `refs` to a row's evidence: each one's
/// line through `lines_of`, and the address of the instruction computing it.
pub fn extend_evidence(
    refs: &[Reference],
    lines_of: impl Fn(u64) -> Option<Vec<usize>>,
    line_numbers: &mut BTreeSet<usize>,
    addresses: &mut BTreeSet<u64>,
) {
    for &(varref, op_address) in refs {
        let Some(lines) = lines_of(varref) else { continue };
        if lines.is_empty() {
            continue;
        }
        line_numbers.extend(lines);
        addresses.extend(op_address);
    }
}

/// Where one raw p-code operand lives, as far as [`computes_frame_address`]
/// needs to know.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Loc {
    StackPointer,
    Register,
    Temporary(u64),
    Constant,
    Memory,
}

/// One raw p-code operation of a single machine instruction.
struct RawOp {
    code: OpCode,
    out: Option<Loc>,
    inputs: Vec<Loc>,
}

struct Collect(Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>);

impl kuna_sleigh::translate::PcodeEmit for Collect {
    fn dump(
        &mut self,
        _: &Address,
        code: OpCode,
        out: Option<&VarnodeData>,
        inputs: &[VarnodeData],
    ) {
        self.0.push((code, out.cloned(), inputs.to_vec()));
    }
}

/// Does the machine instruction at `at` compute a frame address into a
/// register? It is lifted again on its own; a decode failure answers no.
fn instruction_computes_frame_address(arch: &Architecture, at: &Address) -> bool {
    let Some(stack_pointer) = arch
        .manage()
        .get_stack_space()
        .and_then(|space| space.get_spacebase(0).ok())
    else {
        return false;
    };
    let Some(register) = arch.manage().get_space_by_name("register").map(|s| s.get_index()) else {
        return false;
    };
    let translate = arch.translate();
    let _context = translate.decode_context_scope();
    let mut emit = Collect(Vec::new());
    if translate.one_instruction(&mut emit, at).is_err() {
        return false;
    }
    let loc = |v: &VarnodeData| -> Loc {
        let Some(space) = v.space.as_ref() else { return Loc::Memory };
        let sp_space = stack_pointer.space.as_ref().map(|s| s.get_index());
        if Some(space.get_index()) == sp_space
            && v.offset == stack_pointer.offset
            && v.size == stack_pointer.size
        {
            return Loc::StackPointer;
        }
        match space.get_type() {
            kuna_base::space::spacetype::IPTR_CONSTANT => Loc::Constant,
            kuna_base::space::spacetype::IPTR_INTERNAL => Loc::Temporary(v.offset),
            _ if space.get_index() == register => Loc::Register,
            _ => Loc::Memory,
        }
    };
    let ops: Vec<RawOp> = emit
        .0
        .iter()
        .map(|(code, out, inputs)| RawOp {
            code: *code,
            out: out.as_ref().map(loc),
            inputs: inputs.iter().map(loc).collect(),
        })
        .collect();
    computes_frame_address(&ops)
}

/// Does one instruction's raw p-code write a register other than the stack
/// pointer with a copy of the stack pointer or with a register plus a constant,
/// without touching memory or transferring control? Temporaries carry what they
/// were given, so `tmp = sp; tmp2 = 0x10; x0 = tmp + tmp2` computes an address and
/// `rdi = r9` does not.
fn computes_frame_address(ops: &[RawOp]) -> bool {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Val {
        Constant,
        Register,
        Address,
    }
    let touches = |code: OpCode| {
        matches!(
            code,
            OpCode::CPUI_LOAD
                | OpCode::CPUI_STORE
                | OpCode::CPUI_BRANCH
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND
                | OpCode::CPUI_CALL
                | OpCode::CPUI_CALLIND
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_RETURN
        )
    };
    if ops.iter().any(|op| touches(op.code)) {
        return false;
    }
    let mut held: BTreeMap<u64, Val> = BTreeMap::new();
    for op in ops {
        let val = |l: &Loc| match l {
            Loc::Constant => Some(Val::Constant),
            Loc::Register => Some(Val::Register),
            Loc::StackPointer => Some(Val::Address),
            Loc::Temporary(t) => held.get(t).copied(),
            Loc::Memory => None,
        };
        let result = match (op.code, op.inputs.as_slice()) {
            (OpCode::CPUI_COPY, [from]) => val(from),
            (OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT, [from]) => val(from),
            (OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB, [a, b]) => match (val(a), val(b)) {
                (Some(Val::Constant), Some(Val::Constant)) => Some(Val::Constant),
                (Some(Val::Register | Val::Address), Some(Val::Constant)) => Some(Val::Address),
                (Some(Val::Constant), Some(Val::Register | Val::Address))
                    if op.code == OpCode::CPUI_INT_ADD =>
                {
                    Some(Val::Address)
                }
                _ => None,
            },
            _ => None,
        };
        match op.out {
            Some(Loc::Register) if result == Some(Val::Address) => return true,
            Some(Loc::Temporary(t)) => match result {
                Some(v) => {
                    held.insert(t, v);
                }
                None => {
                    held.remove(&t);
                }
            },
            _ => {}
        }
    }
    false
}

#[cfg(test)]
#[path = "kuna_localrefs/tests.rs"]
mod tests;
