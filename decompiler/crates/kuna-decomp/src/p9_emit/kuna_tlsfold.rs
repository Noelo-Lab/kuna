//! P9 folding of a surviving TLS/system-register base into its slot accesses
//! for `option stackguard fold`.
//!
//! The fold is a pure expression optimization in kuna's own spelling, not an
//! IDA emulation: the shared base (`mrs tpidr_el0` on AArch64, or the `fs`/`gs`
//! segment base on x86-64) is inlined at every `<base> + 0x28` canary-slot
//! read, so `base = <reg>; *(base + 0x28)` becomes `*(T *)(<reg> + 0x28)`.
//! The register keeps the name the SLEIGH translator already gives it.
//!
//! Two lowerings are handled:
//!
//! - AArch64 `mrs` (and any `BUILTIN_VOLATILE_READ` of a table register): the
//!   base is a `CALLOTHER` whose operand is a register annotation; the normal
//!   annotation printer renders its name.
//! - x86/x86-64 `fs:`/`gs:` canary: the segment base is used directly as a
//!   register-space address base (`register 0x110`), with no CALLOTHER; the
//!   register name is pushed as a leaf atom.
//!
//! What folds is a VARIABLE, chosen once per function by [`plan`]: every one of
//! its instances is the same register's value, none of them is storage the
//! program can name (a global, a stack slot, an address-taken local) or part of a
//! wider variable, the function never writes a thread-pointer register, and every
//! statement an `mrs` value prints in, under whatever operators, is in the read's
//! own block before the next call, which could write one. There must be such a
//! statement: with none, the assignment is the value's only trace. A read stored
//! to a global, assigned on one arm of a branch, or kept across `msr tpidr_el0` or
//! a call stays a variable.
//! Inert unless the option is `fold` and the target is AArch64 or x86-64.

use std::collections::BTreeSet;

use crate::architecture::Architecture;
use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use kuna_num::opcodes::OpCode;

/// How to render the folded base at a use site.
pub(crate) enum FoldTarget {
    /// Render an annotation varnode through the ordinary explicit/annotation
    /// printer (AArch64 volatile-read case).
    Annotation(VarnodeId),
    /// Push this canonical SLEIGH register name directly (x86 segment base).
    Name(&'static str),
}

/// Only the two 64-bit TLS layouts whose canary slot is `base + 0x28` are
/// verified end-to-end with the IDA-style epilogue elision. x86-32 uses
/// `gs:0x14` and ARM32/MIPS/RISC-V commonly use a global `__stack_chk_guard`;
/// the structural cut stays architecture-neutral and shape-gated, but the
/// register spelling fold is not claimed there (and must not produce a
/// half-fold that leaves the guard in place).
fn fold_enabled(arch: &Architecture) -> bool {
    arch.stack_guard_fold
        && (arch.archid.starts_with("AARCH64:") || arch.archid.starts_with("x86:LE:64"))
}

/// Peel transparent `COPY`/`CAST` wrappers off a varnode's defining chain.
fn peel_copy_cast(fd: &Funcdata, mut vn: VarnodeId) -> VarnodeId {
    for _ in 0..8 {
        let Some(v) = fd.vbank().get(vn) else { break };
        let Some(def) = v.get_def() else { break };
        let Some(o) = fd.obank().get(def) else { break };
        if !matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST) || o.num_input() != 1 {
            break;
        }
        let Some(src) = o.get_in(0) else { break };
        vn = src;
    }
    vn
}

/// Match a resolved register name against the ABI table, returning the
/// canonical table spelling.
fn canonical_name(arch: &Architecture, regname: &str) -> Option<&'static str> {
    crate::p7_regions::kuna_stackguard::stack_guard_base_register_names(&arch.archid)
        .iter()
        .copied()
        .find(|name| *name == regname)
}

/// The table register a `builtin` CALLOTHER reads or writes, and its annotation.
fn annotation_for_op(
    fd: &Funcdata,
    arch: &Architecture,
    op: OpId,
    builtin: kuna_base::types::uint4,
) -> Option<(&'static str, VarnodeId)> {
    let o = fd.obank().get(op)?;
    if o.code() != OpCode::CPUI_CALLOTHER {
        return None;
    }
    let uid = o
        .get_in(0)
        .and_then(|vn| fd.vbank().get(vn))
        .filter(|v| v.is_constant())
        .map(|v| v.get_offset())?;
    if uid != builtin as u64 {
        return None;
    }
    let annot = peel_copy_cast(fd, o.get_in(1)?);
    let v = fd.vbank().get(annot)?;
    let regname = arch
        .translate()
        .get_register_name(v.get_space(), v.get_offset(), v.get_size());
    canonical_name(arch, &regname).map(|name| (name, annot))
}

/// The table register `vn` holds unchanged since entry (x86 FS/GS).
fn name_for_register_vn(fd: &Funcdata, arch: &Architecture, vn: VarnodeId) -> Option<&'static str> {
    let v = fd.vbank().get(vn).filter(|v| !v.is_written())?;
    let regname = arch
        .translate()
        .get_register_name(v.get_space(), v.get_offset(), v.get_size());
    canonical_name(arch, &regname)
}

/// The TLS base register `vn` holds a plain copy of, and how to print it.
fn base_of(fd: &Funcdata, arch: &Architecture, vn: VarnodeId) -> Option<(&'static str, FoldTarget)> {
    let root = peel_copy_cast(fd, vn);
    if let Some(def) = fd.vbank().get(root).and_then(|v| v.get_def()) {
        return annotation_for_op(fd, arch, def, crate::userop::BUILTIN_VOLATILE_READ)
            .map(|(name, annot)| (name, FoldTarget::Annotation(annot)));
    }
    name_for_register_vn(fd, arch, root).map(|name| (name, FoldTarget::Name(name)))
}

/// Whether the function sets a TLS base register, so that a value read earlier
/// and the register can differ.
fn writes_base(fd: &Funcdata, arch: &Architecture) -> bool {
    fd.obank().iter_code(OpCode::CPUI_CALLOTHER).any(|op| {
        annotation_for_op(fd, arch, op, crate::userop::BUILTIN_VOLATILE_WRITE).is_some()
    })
}

/// The variables `stackguard fold` prints as the register they were read from:
/// their assignments and declarations are left out. Empty for the other values.
pub(crate) fn plan(fd: &Funcdata, arch: &Architecture) -> BTreeSet<HighVariableId> {
    let mut folds = BTreeSet::new();
    if !fold_enabled(arch) || writes_base(fd, arch) {
        return folds;
    }
    let mut seen = BTreeSet::new();
    for vn in fd.vbank().iter_loc() {
        let Some(high) = fd.vbank().get(vn).filter(|v| !v.is_implied()).and_then(|v| v.get_high()) else {
            continue;
        };
        if !seen.contains(&high) && base_of(fd, arch, vn).is_some() {
            seen.insert(high);
            if folds_whole(fd, arch, high) {
                folds.insert(high);
            }
        }
    }
    folds
}

/// Whether the value of `read` (an `mrs`) prints in a statement, and every such
/// statement is in `read`'s block before the next call. An implied result prints
/// inside its reader's statement, so the walk goes on through it whatever the
/// operator. A copy to a variable that folds too is no statement, and a read that
/// only a removed canary check used needs none.
fn prints_before_a_call(fd: &Funcdata, arch: &Architecture, read: OpId) -> bool {
    let place = |op: OpId| {
        fd.obank().get(op).map(|o| (o.get_parent(), o.get_seq_num().get_order(), o.get_out()))
    };
    let Some((block, start, out)) = place(read) else { return false };
    let next_call = fd
        .obank()
        .iter_alive()
        .filter(|&op| fd.obank().get(op).is_some_and(|o| o.is_call()))
        .filter_map(place)
        .filter(|(parent, order, ..)| *parent == block && *order > start)
        .map(|(_, order, ..)| order)
        .min();
    let mut work: Vec<VarnodeId> = out.into_iter().collect();
    let (mut seen, mut printed) = (BTreeSet::new(), false);
    while let Some(vn) = work.pop() {
        if !seen.insert(vn) {
            continue;
        }
        let Some(v) = fd.vbank().get(vn) else { return false };
        for user in v.descend_iter() {
            let Some((parent, order, out)) = place(user) else { return false };
            if parent != block || order < start || next_call.is_some_and(|call| order >= call) {
                return false;
            }
            let copies = fd
                .obank()
                .get(user)
                .is_some_and(|o| matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST));
            let implied = out.and_then(|o| fd.vbank().get(o)).is_some_and(|v| v.is_implied());
            let folds = copies
                && out.and_then(|o| fd.vbank().get(o)?.get_high()).is_some_and(|h| holds_base(fd, arch, h));
            printed |= !implied && !folds && fd.obank().get(user).is_some_and(|o| !o.not_printed());
            work.extend(out.filter(|_| copies || implied));
        }
    }
    printed || fd.kuna_guard_reads.contains(&read)
}

/// Whether every instance of `high` is one register's value, held in storage
/// only this function's registers and temporaries can reach, and is no part of a
/// wider variable (a 16-byte return), whose other readers need the assignment.
fn holds_base(fd: &Funcdata, arch: &Architecture, high: HighVariableId) -> bool {
    let Some(h) = fd.high_bank().get(high) else { return false };
    if fd.high_bank().high_piece_id(high).is_some() {
        return false;
    }
    let mut register = None;
    (0..h.num_instances()).all(|i| {
        let vn = h.get_instance(i);
        let private = fd.vbank().get(vn).is_some_and(|v| {
            !v.is_addr_tied() && !v.is_addr_force() && !v.is_persist()
        });
        private && base_of(fd, arch, vn).is_some_and(|(name, _)| *register.get_or_insert(name) == name)
    })
}

/// Whether every use of `high` can print its register.
fn folds_whole(fd: &Funcdata, arch: &Architecture, high: HighVariableId) -> bool {
    holds_base(fd, arch, high)
        && fd.high_bank().get(high).is_some_and(|h| {
            (0..h.num_instances()).all(|i| {
                let read = fd.vbank().get(peel_copy_cast(fd, h.get_instance(i))).and_then(|v| v.get_def());
                read.is_none_or(|op| prints_before_a_call(fd, arch, op))
            })
        })
}

/// How to print a use of `vn` when its variable is in `folds`.
pub(crate) fn target_for_vn(
    fd: &Funcdata,
    arch: &Architecture,
    folds: &BTreeSet<HighVariableId>,
    vn: VarnodeId,
) -> Option<FoldTarget> {
    if !folds_vn(fd, folds, vn) {
        return None;
    }
    base_of(fd, arch, vn).map(|(_, target)| target)
}

/// Whether the variable `vn` belongs to is in `folds`.
pub(crate) fn folds_vn(fd: &Funcdata, folds: &BTreeSet<HighVariableId>, vn: VarnodeId) -> bool {
    !folds.is_empty()
        && fd.vbank().get(vn).and_then(|v| v.get_high()).is_some_and(|high| folds.contains(&high))
}
