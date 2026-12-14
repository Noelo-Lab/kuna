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
//! Recognition is exact (the same ABI register table as the dead-read
//! classifier) and inert unless the option is `fold` and the target is
//! AArch64 or x86; ordinary register and MMIO reads never match.

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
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

/// A `BUILTIN_VOLATILE_READ` CALLOTHER of a table register -> annotation.
fn annotation_for_op(
    fd: &Funcdata,
    arch: &Architecture,
    op: OpId,
) -> Option<VarnodeId> {
    let o = fd.obank().get(op)?;
    if o.code() != OpCode::CPUI_CALLOTHER {
        return None;
    }
    let uid = o
        .get_in(0)
        .and_then(|vn| fd.vbank().get(vn))
        .filter(|v| v.is_constant())
        .map(|v| v.get_offset())?;
    if uid != crate::userop::BUILTIN_VOLATILE_READ as u64 {
        return None;
    }
    let annot = peel_copy_cast(fd, o.get_in(1)?);
    let v = fd.vbank().get(annot)?;
    let regname = arch
        .translate()
        .get_register_name(v.get_space(), v.get_offset(), v.get_size());
    if canonical_name(arch, &regname).is_some() {
        Some(annot)
    } else {
        None
    }
}

/// A plain register-space varnode that is a table TLS base (x86 FS/GS).
fn name_for_register_vn(fd: &Funcdata, arch: &Architecture, vn: VarnodeId) -> Option<&'static str> {
    let v = fd.vbank().get(vn)?;
    let regname = arch
        .translate()
        .get_register_name(v.get_space(), v.get_offset(), v.get_size());
    canonical_name(arch, &regname)
}

/// If the value reaching `vn` is a foldable TLS base, describe how to render
/// it inline.
pub(crate) fn target_for_vn(fd: &Funcdata, arch: &Architecture, vn: VarnodeId) -> Option<FoldTarget> {
    if !fold_enabled(arch) {
        return None;
    }
    let root = peel_copy_cast(fd, vn);
    if let Some(def) = fd.vbank().get(root).and_then(|v| v.get_def()) {
        if let Some(annot) = annotation_for_op(fd, arch, def) {
            return Some(FoldTarget::Annotation(annot));
        }
    }
    if let Some(name) = name_for_register_vn(fd, arch, root) {
        return Some(FoldTarget::Name(name));
    }
    None
}

/// Whether `vn` folds to a TLS base register (statement/declaration filters).
pub(crate) fn is_fold_base_vn(fd: &Funcdata, arch: &Architecture, vn: VarnodeId) -> bool {
    target_for_vn(fd, arch, vn).is_some()
}
