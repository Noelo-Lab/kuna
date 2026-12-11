//! **udtrap** — an x86 `ud2` (and `ud0`, `ud1`) ends the flow, instead of
//! printing as a call through `invalidInstructionException` that returns.
//!
//! ```text
//!   void f(int a0,int a1)                    int f(int a0,int a1)
//!   {                                        {
//!     if (!SCARRY4(a0,a1))                     if (!SCARRY4(a0,a1))
//!       return;                       -->        return a0 + a1;
//!     (*(void (*)(void))                       invalidInstructionException();
//!       invalidInstructionException())();    }
//!       // jump-as-call
//!   }
//! ```
//!
//! # The defect
//!
//! x86 SLEIGH lowers each of the three undefined instructions to a user-op
//! whose result is jumped through (`ia.sinc`, `:UD0`, `:UD1`, `:UD2`):
//!
//! ```text
//!   local target = invalidInstructionException();
//!   goto [target];
//! ```
//!
//! Jump-table recovery cannot resolve that `BRANCHIND`, so
//! `FlowInfo::truncate_indirect_jump` turns it into a `CALLIND` followed by an
//! ordinary return, as it did for AArch64's `brk` before
//! [`kuna_brktrap`](crate::kuna_brktrap). The trap path then returns whatever
//! that call leaves in `eax`/`rax`: return recovery drops the function's
//! return value or fabricates one from the call. A free followed by a trap
//! reads as a free followed by a call to somewhere unknown. That return is
//! false: the processor raises `#UD` at the instruction, and the kernel kills
//! the process with `SIGILL`.
//!
//! # The fix
//!
//! A compiler emits an undefined instruction only where control must not
//! continue: `ud2` is `llvm.trap` (clang's `__builtin_trap`, Rust's `abort`,
//! the trap `-ftrap-unreachable` plants) and GCC's `__builtin_trap`, and
//! `ud1` is `llvm.ubsantrap` (clang's `-fsanitize-trap`). [`is_ud_trap_branchind`]
//! matches the lowered shape and `flow.rs::xref_control_flow` replaces the
//! `BRANCHIND` with the artificial no-return halt a call that never returns
//! gets. The `invalidInstructionException` user-op stays as a statement, and
//! the trap path contributes no return value.
//!
//! # What it will not do
//!
//! * **A forced-emulation prefix resumes.** Xen's `XEN_EMULATE_PREFIX` and
//!   KVM's forced-emulation prefix are `ud2` followed by the bytes `xen` or
//!   `kvm`: the hypervisor emulates the instruction after them and resumes.
//!   [`is_emulation_prefix`] recognises the five bytes, and those sites keep
//!   the jump-as-call.
//! * **A Linux kernel trap the `__bug_table` names is not this pass's.** The
//!   kernel's `WARN` resumes after its `ud2`, so a site the table names is
//!   rewritten by [`kuna_kernelbug`](crate::kuna_kernelbug), which
//!   `xref_control_flow` asks first. A kernel can also resume past a `ud1`
//!   sanitizer trap (`CONFIG_UBSAN_TRAP`) or a kCFI `ud2` under
//!   `CONFIG_CFI_PERMISSIVE`, which no table names; those end the flow here.
//! * **Only the exact lifted shape.** The `BRANCHIND` must jump through the
//!   storage an `invalidInstructionException` `CALLOTHER` with no operand wrote
//!   in the same instruction, with nothing in between writing it (the walk
//!   [`kuna_brktrap::trap_producer`](crate::kuna_brktrap::trap_producer) does).
//!   Only the x86 specs define that user-op; elsewhere the lookup of its index
//!   fails and nothing is walked.

use kuna_base::address::Address;

use crate::context::OpId;
use crate::funcdata::Funcdata;

const UD2: [u8; 2] = [0x0f, 0x0b];

/// The bytes that follow `ud2` in Xen's `XEN_EMULATE_PREFIX` and in KVM's
/// forced-emulation prefix.
const EMULATION_SIGNATURES: [&[u8; 3]; 2] = [b"xen", b"kvm"];

/// Is `op` the `BRANCHIND` half of an x86 undefined instruction that ends the
/// flow? `invalid` is the `invalidInstructionException` user-op's index.
pub fn is_ud_trap_branchind(data: &Funcdata, op: OpId, invalid: u32) -> bool {
    ud_site(data, op, invalid).is_some()
        && data
            .obank()
            .get(op)
            .is_some_and(|branch| !is_emulation_prefix(data, branch.get_addr()))
}

/// The `invalidInstructionException` `CALLOTHER` of the undefined instruction
/// whose `BRANCHIND` half `op` is, or `None` when `op` is not one: the x86 half
/// of [`kuna_kernelbug::site_producer`](crate::kuna_kernelbug::site_producer).
pub fn ud_site(data: &Funcdata, op: OpId, invalid: u32) -> Option<OpId> {
    crate::kuna_kernelbug::site_producer(data, op, Some(invalid), None)
}

/// Is the instruction at `addr` a `ud2` that opens a forced-emulation prefix?
/// Reads the two opcode bytes, then the three after them only for a `ud2`; an
/// unreadable byte means no.
pub fn is_emulation_prefix(data: &Funcdata, addr: &Address) -> bool {
    let Some(space) = addr.get_space() else { return false };
    let byte = |at: u64| {
        let address = Address::new(std::rc::Rc::clone(space), addr.get_offset().wrapping_add(at));
        data.get_arch().get_load_image_value(&address, 1).ok().map(|value| value as u8)
    };
    let mut bytes = [0u8; 5];
    for at in 0..5 {
        match byte(at as u64) {
            Some(value) => bytes[at] = value,
            None => return false,
        }
        if at == 1 && bytes[..2] != UD2 {
            return false;
        }
    }
    is_emulation_signature(&bytes)
}

/// Are `bytes` a `ud2` followed by an emulation prefix's signature?
pub fn is_emulation_signature(bytes: &[u8; 5]) -> bool {
    bytes[..2] == UD2 && EMULATION_SIGNATURES.iter().any(|signature| bytes[2..] == signature[..])
}

#[cfg(test)]
#[path = "kuna_udtrap/tests.rs"]
mod tests;
