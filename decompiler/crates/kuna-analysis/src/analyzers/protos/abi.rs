//! Target-ABI policy for naming libc aggregates.
//!
//! The width/field tables in [`super::kuna_libctypes::glibc`] and
//! [`super::kuna_libctypes::NAMED_AGGREGATES`] are measured from glibc's
//! **x86-64** ABI. Most aggregates are libc/architecture-specific and naming
//! one on another ABI would assert a false width or member offset (the
//! `stat`/`pthread_mutex_t` hazard documented with the gate).
//!
//! A small, closed set is different: its width and field offsets are fixed by
//! the Linux UAPI and the LP64 C ABI (or by a POSIX record whose LP64 layout
//! every major libc shares), so they are byte-identical on every 64-bit LP64
//! architecture (x86-64, AArch64, RISC-V 64, PPC64, S390X, MIPS64, ...) and
//! across glibc/musl/bionic. The list itself is architecture-independent, but
//! [`LibcNaming::resolve`] admits it only on a Linux/Android **ELF** target with
//! 8-byte pointers *and* 8-byte `long`; PE/Mach-O and LLP64 stay refused.
//! The rest of the table stays gated to x86-64 glibc regardless.
//!
//! [`LibcNaming`] is the single resolved decision the aggregate choke point
//! ([`super::kuna_libctypes::named_aggregate`]) consumes. It combines the
//! process `libctypes` option (intent) with facts about THIS object (pointer
//! width, architecture, libc), so no caller re-derives ABI applicability.

use kuna_decomp::kuna_libctypes::LibcTypesLayout;

/// The C library an image targets, detected from structural ELF evidence.
///
/// Layouts are keyed by `(architecture, family)`: the same AArch64 record can
/// differ between glibc and bionic. Detection is conservative — anything
/// unrecognised is [`Self::Unknown`] and stays on the portable set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibcFamily {
    #[default]
    Unknown,
    Glibc,
    Bionic,
    Musl,
}

/// The resolved naming policy for one image.
///
/// This is carried to the one consumer that runs after the object file is out
/// of reach (`--define-function`), which is why it is a plain `Copy` enum and
/// not a reference to the parsed file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibcNaming {
    /// Name nothing; `NamedPtr` degrades to the width-stable `void *`.
    Off,
    /// Mint the measured-width shell with no field names (opaque).
    #[default]
    Opaque,
    /// Install the full published glibc x86-64 widths and fields.
    Glibc,
    /// Install the LP64-portable set with its verified field rows.
    Lp64Portable,
    /// Name only the LP64-portable set as sized, fieldless shells. This is the
    /// non-x86-64 image's answer to an explicit `libctypes=opaque`: the safe
    /// subset and width are still enforced, but no field names are installed.
    Lp64Opaque,
    /// AArch64 Android/bionic: the portable set plus the measured bionic
    /// overlay rows for `(arch, libc)`-specific records (`addrinfo`, …).
    BionicAArch64,
}

impl LibcNaming {
    /// Resolve the policy from the user option and this image's ABI facts.
    ///
    /// `pointer_bytes` and `long_bytes` are the decompiler target's
    /// authoritative widths (from its type factory), not inferences from the
    /// architecture name. Both are needed to tell LP64 from LLP64: Windows on
    /// x86-64/AArch64 has 8-byte pointers but a 4-byte `long`, so a
    /// pointer-width test alone would wrongly install LP64 `timeval`/`tm`
    /// rows there. ILP32-on-64-bit-register ABIs such as MIPS N32 (4-byte
    /// pointers) are refused as well.
    ///
    /// The portable set is the Linux/Android ELF UAPI/POSIX contract; PE and
    /// Mach-O are excluded even at LP64 widths, because Darwin's
    /// `dirent`/`utsname`/`msghdr` and the Windows CRT layouts differ.
    pub fn resolve(
        option: LibcTypesLayout,
        file: &object::File,
        pointer_bytes: u32,
        long_bytes: u32,
    ) -> Self {
        if option == LibcTypesLayout::Off {
            return Self::Off;
        }
        // x86-64 + glibc: the published table is exact.
        if super::kuna_libctypes::glibc::target_is_glibc_x86_64(file) {
            return match option {
                LibcTypesLayout::Glibc => Self::Glibc,
                LibcTypesLayout::Opaque => Self::Opaque,
                LibcTypesLayout::Off => Self::Off,
            };
        }
        // x86-64 static / relocatable / unknown-libc: widths are still the
        // x86-64 ones, so fieldless shells are safe (the historical behaviour).
        if super::kuna_libctypes::glibc::target_takes_the_widths(file) {
            return Self::Opaque;
        }
        // A non-x86-64 Linux/Android ELF in the true LP64 model: admit only
        // the portable set. x86-64 non-glibc keeps its historical refusal
        // above rather than changing baseline output here. PE/Mach-O and
        // LLP64 (4-byte `long`) fall through to `Off`. The explicit `opaque`
        // intent survives: restricted names and widths, but no fields.
        let is_linux_elf = file.format() == object::BinaryFormat::Elf;
        if is_linux_elf
            && pointer_bytes >= 8
            && long_bytes >= 8
            && !super::kuna_libctypes::glibc::is_x86_64(file)
        {
            // A measured per-(arch,libc) overlay beats the global portable set
            // only when BOTH the architecture and family are positively known.
            // An unrecognised family stays on the safe portable set.
            if super::kuna_libctypes::glibc::is_aarch64(file)
                && super::kuna_libctypes::glibc::libc_family(file) == LibcFamily::Bionic
            {
                return match option {
                    LibcTypesLayout::Opaque => Self::Lp64Opaque,
                    LibcTypesLayout::Glibc | LibcTypesLayout::Off => Self::BionicAArch64,
                };
            }
            return match option {
                LibcTypesLayout::Opaque => Self::Lp64Opaque,
                LibcTypesLayout::Glibc | LibcTypesLayout::Off => Self::Lp64Portable,
            };
        }
        Self::Off
    }

    /// Whether `name` may be minted under this policy.
    pub fn admits(self, name: &str) -> bool {
        match self {
            Self::Off => false,
            Self::Opaque | Self::Glibc => true,
            Self::Lp64Portable | Self::Lp64Opaque => {
                LP64_UAPI_AGGREGATES.contains(&name) || LP64_POSIX_AGGREGATES.contains(&name)
            }
            Self::BionicAArch64 => {
                LP64_UAPI_AGGREGATES.contains(&name)
                    || LP64_POSIX_AGGREGATES.contains(&name)
                    || super::kuna_libctypes::bionic_arm64::admits(name)
            }
        }
    }

    /// Whether published field rows should be installed for an admitted name.
    pub fn installs_fields(self) -> bool {
        matches!(self, Self::Glibc | Self::Lp64Portable | Self::BionicAArch64)
    }
}

/// The process option maps 1:1 to the policy modes that do not depend on the
/// target ABI. Passes that only carry the resolved option layout keep working
/// through this; the image-specific LP64 decision is produced by
/// [`LibcNaming::resolve`].
impl From<LibcTypesLayout> for LibcNaming {
    fn from(option: LibcTypesLayout) -> Self {
        match option {
            LibcTypesLayout::Off => Self::Off,
            LibcTypesLayout::Opaque => Self::Opaque,
            LibcTypesLayout::Glibc => Self::Glibc,
        }
    }
}

/// Aggregates fixed by the Linux kernel UAPI / syscall ABI. Their published
/// glibc x86-64 rows are byte-identical on every LP64 target because the kernel
/// fixes width and member order. Each entry was checked by compiling one
/// canonical definition with Apple clang for both `x86_64-linux-gnu` and
/// `aarch64-linux-gnu` and statically asserting the recorded
/// `sizeof`/`offsetof`; `lp64_uapi_mints_verified_layouts` re-asserts the
/// widths and witness offsets in the workspace suite.
pub(crate) const LP64_UAPI_AGGREGATES: &[&str] = &[
    // `struct iovec { void *iov_base; size_t iov_len; }` — 16.
    "iovec",
    // `struct msghdr` — 56, fixed member order/offsets on LP64.
    "msghdr",
    // `struct timeval { time_t; suseconds_t }` — 16 (both 8 bytes on LP64).
    "timeval",
    // `struct timespec { time_t; long }` — 16.
    "timespec",
    // `struct pollfd { int; short; short }` — 8 (word-size independent).
    "pollfd",
    // `fd_set` = 1024-bit mask = `long[16]` on LP64 — 128.
    "fd_set",
    // `struct rlimit { rlim_t; rlim_t }` (unsigned long) — 16.
    "rlimit",
    // `struct itimerval { timeval; timeval }` — 32.
    "itimerval",
    // `struct utimbuf { time_t; time_t }` — 16.
    "utimbuf",
    // `struct rusage { timeval x2; long x16 }` — 144.
    "rusage",
    // `struct utsname` = six `char[65]` (`struct new_utsname`) — 390.
    "utsname",
    // `struct dirent`/`dirent64` body (`linux_dirent64`) — 280 on LP64.
    "dirent",
    // `struct sockaddr { sa_family_t; char[14] }` — 16 (shell only; no rows).
    "sockaddr",
];

/// POSIX / LP64-standard records whose member order and LP64 widths are shared
/// by glibc, musl and bionic (verified against the bionic `android-14`
/// headers as well as the dual-target clang witness). These carry published
/// rows except `lconv`, which stays a sized fieldless shell exactly as it does
/// under `glibc`.
///
/// Deliberately absent: `addrinfo`. Its width (48) is portable but bionic
/// orders the two trailing pointers as `ai_canonname` then `ai_addr`, opposite
/// to glibc/musl (`ai_addr` then `ai_canonname`), so the glibc rows would name
/// the wrong offsets on an Android target. It needs a per-libc layout (the
/// `(arch, libc)` table tier), not this global set.
pub(crate) const LP64_POSIX_AGGREGATES: &[&str] = &[
    // `struct tm` — 56; nine ints, pad, `long tm_gmtoff`, `char *tm_zone`.
    "tm",
    // `struct passwd` — 48 (on LP64 `pw_gecos` is a real pointer; LP32 aliases).
    "passwd",
    // `struct group` — 32.
    "group",
    // `struct option` (getopt_long) — 32.
    "option",
    // `struct hostent` — 32; `h_addrtype`/`h_length` are `int` on all three.
    "hostent",
    // `struct servent` — 32.
    "servent",
    // `struct lconv` — 96, ten pointers then fourteen chars (shell only).
    "lconv",
];
