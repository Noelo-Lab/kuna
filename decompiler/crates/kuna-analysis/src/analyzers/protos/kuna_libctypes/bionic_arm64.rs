//! Measured **AArch64 Android/bionic** layout overlays.
//!
//! The tables in [`super::glibc`] are glibc's x86-64 rows. The LP64-portable
//! set in [`super::super::abi`] covers records the kernel/POSIX ABI fixes
//! across libcs. What remains is genuinely `(architecture, libc)`-specific:
//! the same AArch64 machine runs glibc (whose `pthread_mutex_t` is 48 bytes)
//! and bionic (40 bytes), and the member order of a POSIX record can differ
//! between the two. Each entry here is an OVERLAY: the choke point uses its
//! width/rows for the named aggregate and otherwise falls back to the
//! portable set, so portable records are not duplicated.
//!
//! ## Provenance
//!
//! Every offset/width below was read from the installed bionic headers with
//! the NDK clang's record-layout dump (no target execution needed):
//!
//! ```text
//! $NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin/aarch64-linux-android24-clang \
//!     --target=aarch64-linux-android24 -c <tu.c> \
//!     -Xclang -fdump-record-layouts
//! ```
//!
//! NDK `28.2.13676358` (`sysroot/usr/include/netdb.h`,
//! `bits/signal_types.h`, …). The workspace witness
//! `bionic_aarch64_addrinfo_uses_bionic_pointer_order` re-asserts the values,
//! so a header/table drift fails CI instead of silently naming the wrong
//! offset. Extend this module only with rows re-measured by the same dump.

use kuna_base::types::int4;

use super::glibc::{f, FTy, GlibcField};

/// One target-specific aggregate: its measured width/alignment and rows.
pub(super) struct TargetLayout {
    pub size: int4,
    pub align: int4,
    pub fields: &'static [GlibcField],
}

/// `struct addrinfo` on bionic AArch64, `sizeof` 48 — `netdb.h`.
///
/// The width matches glibc x86-64, but the two trailing pointers are in the
/// OPPOSITE order: bionic places `ai_canonname` at 0x18 and `ai_addr` at
/// 0x20, whereas the glibc rows name `ai_addr` at 0x18 and `ai_canonname` at
/// 0x20. Applying the glibc table here names the canonical-name pointer as
/// the socket address.
const ADDRINFO_BIONIC_ARM64: &[GlibcField] = &[
    f(0x00, "ai_flags", FTy::Int),
    f(0x04, "ai_family", FTy::Int),
    f(0x08, "ai_socktype", FTy::Int),
    f(0x0c, "ai_protocol", FTy::Int),
    f(0x10, "ai_addrlen", FTy::UInt),
    f(0x18, "ai_canonname", FTy::CharPtr),
    f(0x20, "ai_addr", FTy::NamedPtr("sockaddr")),
    f(0x28, "ai_next", FTy::SelfPtr),
];

/// The bionic AArch64 overlay registry. Add measured records here.
pub(super) const BIONIC_ARM64: &[(&str, TargetLayout)] = &[(
    "addrinfo",
    TargetLayout {
        size: 48,
        align: 8,
        fields: ADDRINFO_BIONIC_ARM64,
    },
)];

/// The overlay layout for `name`, if this target table defines it.
pub(super) fn layout(name: &str) -> Option<&'static TargetLayout> {
    BIONIC_ARM64
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, layout)| layout)
}

/// Whether `name` is admitted by this overlay (used by the ABI policy gate).
pub(crate) fn admits(name: &str) -> bool {
    layout(name).is_some()
}
