//! Architecture ABI descriptions — only needed to *seed a standalone entry*
//! (its argument registers / stack pointer) or read a return value.
//!
//! The evaluator core in [`super`] is architecture-neutral and does **not** use
//! this module: it interprets the unified SLEIGH p-code through [`OpBehavior`],
//! keys state by `(space index, offset)`, and a recursive callee inherits its
//! arguments by cloning the caller's byte state (same space geometry for every
//! architecture). ABI information is therefore required only when there is no
//! caller state to inherit — e.g. evaluating a `.init_array`-style entry that
//! takes arguments, or a top-level `direct function` target.
//!
//! The general, data-driven source of truth is the architecture's SLEIGH
//! `.cspec` `<prototype>` parameter/stack declarations (e.g. AArch64
//! `AARCH64.cspec` lists `<register name="x0"/>…`; x86-64 lists `rdi…`), which
//! kuna already parses for prototype recovery (`p4_calls/fspec.rs`). The
//! intended production implementation is therefore a **cspec-backed resolver**,
//! not a per-architecture hand table. [`AArch64Abi`] is the first concrete
//! layout, used only until that resolver lands; adding an architecture must not
//! require touching the evaluator.

use kuna_base::error::{KunaError, KunaResult};

use crate::context::ArchContext;

/// Resolved register-file geometry the executor needs to read call arguments.
#[derive(Clone, Copy, Debug)]
pub struct RegLayout {
    /// Index of the processor `register` address space.
    pub reg_space: u32,
    /// Byte offset of `x0` in that space (`xN` at `base + 8*N`).
    pub x_base: u64,
}

impl RegLayout {
    /// Fallback used only if the architecture's `register` space cannot be
    /// resolved; the constant itself stays here in the ABI module.
    pub fn aarch64_default() -> Self {
        RegLayout {
            reg_space: 1,
            x_base: AArch64Abi::X_BASE,
        }
    }
}

/// Architecture-specific calling-convention geometry.
pub trait Abi {
    fn name(&self) -> &'static str;
    /// Resolve the register geometry against the loaded architecture.
    fn resolve(&self, arch: &ArchContext) -> KunaResult<RegLayout>;
}

/// AArch64 (AAPCS64): general registers `x0..x30` and SIMD `v0..v31` share the
/// `register` space. In the vendored SLEIGH spec `x0` begins at `0x4000`
/// (`x8` is `register@0x4040`, verified against lifted pcode).
#[derive(Clone, Copy, Debug, Default)]
pub struct AArch64Abi;

impl AArch64Abi {
    pub const X_BASE: u64 = 0x4000;
    pub const X_STRIDE: u64 = 8;
}

impl Abi for AArch64Abi {
    fn name(&self) -> &'static str {
        "aarch64"
    }

    fn resolve(&self, arch: &ArchContext) -> KunaResult<RegLayout> {
        let space = arch
            .manage()
            .get_space_by_name("register")
            .ok_or_else(|| KunaError::lowlevel("aarch64 abi: no 'register' space"))?;
        Ok(RegLayout {
            reg_space: space.get_index() as u32,
            x_base: Self::X_BASE,
        })
    }
}
