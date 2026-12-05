//! P4: a flag an instruction sets from the value it writes is not a use of that
//! value in input-trial scoring.
//!
//! # The gap
//!
//! `Funcdata::only_op_use` (C++ `Funcdata::onlyOpUse`, `funcdata_varnode.cc:1851`)
//! asks whether the value in a candidate argument register is used *only* as the
//! call's argument, and rejects the trial when the walk over its descendants
//! reaches a branch. x86's SLEIGH computes an arithmetic instruction's zero and
//! sign flags from the destination register itself (`resultflags(rdx)` is
//! `ZF = rdx == 0; SF = rdx s< 0`), so a loop that guards a call with the
//! subtraction that computes the call's length rejects the length:
//!
//! ```text
//!     mov  rdx,r14
//!     sub  rdx,rbx        ; rdx = n - got, and ZF/CF for the jbe
//!     jbe  done
//!     lea  rsi,[r15+rbx]
//!     mov  edi,ebp
//!     call [r12]          ; read(fd, buf + got, n - got)
//! ```
//!
//! The walk goes from `rdx` into `ZF = INT_EQUAL(rdx, 0)`, then into the
//! `BOOL_OR` with `CF` and the `CBRANCH`, and the call prints
//! `(*g_read)(a0,a1 + v2)`. No later argument is active to fill the hole.
//!
//! AArch64's SLEIGH computes `subs x2,x19,x20` into a temporary, sets the flags
//! from the temporary and copies it into `x2`, so `x2`'s only use is the call
//! and the same source keeps its length there.
//!
//! # The rule
//!
//! While a call's argument is scored, skip a comparison against a constant,
//! neither rejecting on it nor walking through its output, when the instruction
//! that defines the value the walk starts from makes it, of that value or of the
//! view of it the instruction itself takes (`sub edx,ecx` writes
//! `rdx = zext(edx)` and reads `edx` back out of it for the flags), and the flag
//! it produces only decides conditional branches, through boolean ops, copies,
//! merges and call-crossing `INDIRECT`s.
//! The flag is a side effect of the instruction that computed the argument, not
//! a second consumer: a compiler that needs only the flags emits `cmp` or
//! `test`, which compute into a temporary and write no register, so the flags
//! of those still count.
//!
//! This is what AArch64's lifting already gives, and no more:
//!
//! - Only an `add`, `sub`, `inc` or `dec`. Their flags-only form is `cmp`, so
//!   a compiler that writes the register wants the value. A logical op is no
//!   such evidence: x86 has no flags-only `or` or `xor`, so a combined test
//!   (`xor ecx,0x59; or ecx,eax; jne`) writes a register it never reads again,
//!   and clang tests a bit with `mov ecx,eax; and ecx,0x100000; jne` as well
//!   as with `test`. AArch64's `orr` sets no flags at all.
//! - Only the defining instruction's flags are set aside. A later instruction
//!   that sets flags from the value is a use, as AArch64's next `subs` is.
//! - A value that goes round into its defining instruction again, a loop
//!   counter `sub rdx,1; jne loop` left in rdx at a call after the loop, is
//!   still rejected: on AArch64 the walk reaches the next iteration's
//!   temporary and its flags.
//! - A RETURN is scored as before. A scratch register left at a return is no
//!   evidence of a returned value.
//!
//! Every other use still counts. The rule cannot tell a `sub` whose register
//! result is dead from one whose result is the call's argument; in that
//! hand-written shape the call gains the register as an argument, as AArch64
//! already gives it for `subs`.
//!
//! Nothing ties the rule to x86: ARM32's SLEIGH also sets the flags of `adds`
//! and `subs` from the destination register, though clang's ARM32 code
//! compares with `cmp` and subtracts separately.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

/// How many ops a flag may reach on its way to the branches it decides. A
/// condition is a handful of boolean ops; a longer chain is something else.
const MAX_STEPS: usize = 16;

/// The op defining `invn` when `opmatch` is a call and that op's instruction
/// adds or subtracts: the instruction whose own branch flags
/// [`decides_branch_only`] may set aside while `invn` is scored as one of the
/// call's arguments. A return is not scored this way: a scratch register left
/// at a return is no evidence of a returned value.
pub fn scored_def(data: &Funcdata, invn: VarnodeId, opmatch: OpId) -> Option<OpId> {
    let call = data.obank().get(opmatch)?;
    if !matches!(call.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
        return None;
    }
    let def = data.vbank().get(invn)?.get_def()?;
    adds_or_subtracts(data, def).then_some(def)
}

/// Is `def`'s instruction an `add`, `sub`, `inc` or `dec`: is its result an
/// `INT_ADD` or `INT_SUB`, through the reshaping a narrower destination adds at
/// the same address (`sub edx,ecx` leaves `rdx = zext(SUBPIECE(PIECE(old
/// rdx's high half, edx - ecx)))`)?
///
/// Their flags-only form is `cmp`, so a compiler that writes the register
/// wants the value. Logical ops have none (`or`, `xor`) or are not always
/// given theirs (clang tests a bit with `mov ecx,eax; and ecx,0x100000; jne`
/// and leaves ecx dead), so their written register is no such evidence.
fn adds_or_subtracts(data: &Funcdata, def: OpId) -> bool {
    let Some(at) = data.obank().get(def).map(|d| d.get_addr().clone()) else {
        return false;
    };
    arithmetic_at(data, def, &at, 4)
}

/// [`adds_or_subtracts`] from `op`, an op of the instruction at `at`, within
/// `depth` reshaping steps.
fn arithmetic_at(data: &Funcdata, op: OpId, at: &Address, depth: u32) -> bool {
    let Some(o) = data.obank().get(op) else {
        return false;
    };
    if o.get_addr() != at {
        return false;
    }
    let inputs = match o.code() {
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB => return true,
        OpCode::CPUI_INT_ZEXT | OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE => 1,
        OpCode::CPUI_PIECE => 2,
        _ => return false,
    };
    depth > 0
        && (0..inputs).any(|i| {
            o.get_in(i)
                .and_then(|v| data.vbank().get(v))
                .and_then(|v| v.get_def())
                .is_some_and(|d| arithmetic_at(data, d, at, depth - 1))
        })
}

/// Whether `op`, a reader of `vn`, is a flag that `def`'s instruction computes
/// from its own result and that only decides conditional branches. `vn` is that
/// result or a view of it the instruction itself takes (the `SUBPIECE` that
/// reads `edx` back out of a zero-extended `rdx`): both are defined at `def`'s
/// address, and so is the comparison.
pub fn decides_branch_only(data: &Funcdata, op: OpId, vn: VarnodeId, def: OpId) -> bool {
    let Some(o) = data.obank().get(op) else {
        return false;
    };
    if !is_comparison(o.code()) || o.num_input() != 2 {
        return false;
    }
    let (Some(a), Some(b)) = (o.get_in(0), o.get_in(1)) else {
        return false;
    };
    let other = if a == vn {
        b
    } else if b == vn {
        a
    } else {
        return false;
    };
    if !data.vbank().get(other).is_some_and(|v| v.is_constant()) {
        return false;
    }
    let Some(v) = data.vbank().get(vn) else {
        return false;
    };
    // `cmp` and `test` compute into a temporary and write no register: the
    // flags are all they are for, and the value they test is used by them.
    if v.get_size() <= 1 || v.get_space().get_type() == spacetype::IPTR_INTERNAL {
        return false;
    }
    let Some(at) = data.obank().get(def).map(|d| d.get_addr()) else {
        return false;
    };
    let Some(vdef) = v.get_def().and_then(|d| data.obank().get(d)) else {
        return false;
    };
    if vdef.get_addr() != at || o.get_addr() != at {
        return false;
    }
    o.get_out().is_some_and(|flag| only_branches(data, flag))
}

/// Does `flag` reach only `CBRANCH` conditions, through boolean ops, copies and
/// the merges and call-crossing `INDIRECT`s that carry a flag on, within
/// [`MAX_STEPS`] ops? A carried flag nothing reads decides nothing else.
fn only_branches(data: &Funcdata, flag: VarnodeId) -> bool {
    let mut pending = vec![flag];
    let mut seen = vec![flag];
    let mut steps = 0;
    while let Some(vn) = pending.pop() {
        let Some(v) = data.vbank().get(vn) else {
            return false;
        };
        if v.is_persist() {
            return false;
        }
        for reader in v.descend_iter() {
            steps += 1;
            if steps > MAX_STEPS {
                return false;
            }
            let Some(r) = data.obank().get(reader) else {
                return false;
            };
            match r.code() {
                OpCode::CPUI_CBRANCH if r.get_in(1) == Some(vn) => {}
                code if carries_condition(code) => match r.get_out() {
                    Some(out) if data.vbank().get(out).is_some_and(|o| o.get_size() == 1) => {
                        if !seen.contains(&out) {
                            seen.push(out);
                            pending.push(out);
                        }
                    }
                    _ => return false,
                },
                _ => return false,
            }
        }
    }
    true
}

/// The comparisons a flag-setting instruction computes from its own result.
fn is_comparison(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL
            | OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL
    )
}

/// The ops a condition passes through between a flag and its branch.
fn carries_condition(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_COPY
            | OpCode::CPUI_MULTIEQUAL
            | OpCode::CPUI_INDIRECT
            | OpCode::CPUI_BOOL_NEGATE
            | OpCode::CPUI_BOOL_AND
            | OpCode::CPUI_BOOL_OR
            | OpCode::CPUI_BOOL_XOR
            | OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
    )
}

#[cfg(test)]
#[path = "kuna_resultflags/tests.rs"]
mod tests;
