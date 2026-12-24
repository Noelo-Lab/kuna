# `libctypes` cross-architecture ABI profiles

`libctypes` used to install its measured field layouts only on x86-64 glibc;
every other target got the width-stable `void *` tables, byte for byte what
`off` gives. The x86-64 rows are measured from glibc headers and are not true
of another ABI — `stat` is 144 bytes on x86-64 glibc but 128 on AArch64,
`sigaction` is 152 versus 32, and `pthread_mutex_t` is 40 on bionic AArch64
but 48 on glibc AArch64. Naming one of those with the x86-64 offsets would
mislabel fields and grow a caller's frame to the wrong width.

This document records the ABI-profile layer that extends the same table to
other targets **only where the layout is evidenced**. The normative algorithm
is `docs/spec/01-program-prep.md` (the libctypes section); the implementation
is `decompiler/crates/kuna-analysis/src/analyzers/protos/abi.rs` and the
per-family overlay `.../protos/kuna_libctypes/bionic_arm64.rs`.

## The resolved profile

`LibcNaming::resolve(option, file, pointer_bytes, long_bytes)` combines the
`libctypes` option with facts about THIS object. The widths come from the type
factory, not the architecture name, so an ILP32-on-64-register ABI such as
MIPS N32 (4-byte pointers) is not mistaken for LP64, and Windows LLP64 (8-byte
pointers, 4-byte `long`) is excluded by the `long` check.

| Target | Profile | Names / fields |
| --- | --- | --- |
| x86-64 ELF + glibc | `Glibc` | full published x86-64 table (unchanged) |
| x86-64 static / relocatable | `Opaque` | x86-64-width fieldless shells (unchanged) |
| Linux ELF for AArch64, RISC-V 64, PPC64, S390X, MIPS64, true LP64 | `Lp64Portable` | verified UAPI + POSIX set, with LP64 rows |
| same, explicit `libctypes opaque` | `Lp64Opaque` | same names/widths, no field rows |
| AArch64 + positively identified bionic | `BionicAArch64` | portable set + measured bionic overlay |
| x86-64 with another libc, SPARC64, big-endian musl, no Linux libc, ILP32, LLP64, PE, Mach-O | `Off` | `void *` tables |

Family detection (`glibc::libc_family`) uses structural evidence only:

| Evidence | Family |
| --- | --- |
| `.note.android.ident`; the loader `/system/bin/linker*`; or an import has the symbol version `LIBC` | bionic |
| an import has a `GLIBC_*` symbol version; or GNU's `.note.ABI-tag` for Linux | glibc |
| an object file that calls `__isoc99_*`, `__isoc23_*`, `__ctype_b_loc`, `__printf_chk`, `__fprintf_chk` or `gnu_get_libc_version` | glibc |
| the loader `ld-musl-*`; or `.dynstr` holds `libc.musl-*` or `ld-musl-*` | musl |
| anything else (`libc.so.7`, `libc.so` alone, most object files) | `Unknown`: `Off` |

Several likely-looking names are not evidence. `libc.so` is the soname of musl,
bionic and Fuchsia, and `libc.so.6` is QNX's as well as glibc's.
`liblog.so` may be any vendor's. `.note.GNU-stack` is in every
clang object, bare metal and the BSDs included. `__errno_location` and
`__libc_start_main` are in Fuchsia's libc as well as in musl and glibc.

## What the portable set contains

Two closed lists in `abi.rs`:

- `LP64_UAPI_AGGREGATES`: fixed by the Linux UAPI/syscall ABI and natural LP64
  scalars — `iovec` (16), `msghdr` (56), `timeval`/`timespec` (16), `pollfd`
  (8), `fd_set` (128), `rlimit` (16), `itimerval` (32), `utimbuf` (16),
  `rusage` (144), `utsname` (390), `dirent` (280), and the width-only
  `sockaddr` (16).
- `LP64_POSIX_AGGREGATES`: `tm` (56), `passwd` (48), `group` (32), `option`
  (32), `hostent` (32), `servent` (32), and the width-only `lconv` (96).

Every `sizeof` and `offsetof` the table states was compiled against each
target's own headers and compared with glibc x86-64:

| Headers | Result |
| --- | --- |
| glibc 2.36: AArch64, RISC-V 64, S390X, PPC64 (both endians), MIPS64 n64 | identical |
| bionic (AOSP): AArch64, RISC-V 64 | identical except the order of `addrinfo`'s pointers |
| musl 1.2: AArch64, RISC-V 64, PPC64LE, S390X | `msg_iovlen` and `msg_controllen` are 4 bytes wide (at 28 and 44 big-endian); `rusage` reserves 128 more bytes |
| glibc 2.36: SPARC64 | `tv_usec` is 4 bytes: refused |
| FreeBSD 14 AArch64 | `passwd`, `dirent`, `msghdr`, `utsname` and more differ: refused |
| MIPS N32, x32 | different throughout: refused |

The Rust witness
`lp64_uapi_mints_verified_layouts` re-asserts every width and witness offset.

## The bionic overlay: `addrinfo`

`addrinfo` is 48 bytes on every LP64 target, but bionic orders the two trailing
pointers the opposite way from glibc/musl. The glibc rows name `ai_addr` at
0x18 and `ai_canonname` at 0x20; bionic (NDK r28 `netdb.h`,
`aarch64-linux-android24-clang -fdump-record-layouts`) places
`ai_canonname` at 0x18 and `ai_addr` at 0x20. The overlay is a fallback chain
inside the single choke point:

```
measured (arch, family) overlay  ->  portable set / global widths  ->  refuse (void *)
```

The overlay overrides BOTH width and rows, so a future `stat` overlay can use
the bionic 128-byte width instead of the global 144-byte x86-64 width. It
adds only diverging records; portable records are not duplicated.

## Before / after on a real AArch64 bionic image

On an AArch64 Android library (`.note.android.ident`),
`recvmsg`'s `msghdr` goes from an anonymous word to a named record:

```c
// libctypes off
char *message;
v7 = (unsigned int)recvmsg(fd, &message, 0);

// default (BionicAArch64 + portable rows)
msghdr message;
message.msg_name = v8;
message.msg_iov = (iovec *)&v9;
message.msg_namelen = 0xc;
message.msg_iovlen = 1;
message.msg_control = NULL;
message.msg_controllen = 0;
message.msg_flags = 0;
v7 = (unsigned int)recvmsg(fd, &message, 0);
...
if ((unsigned char)message.msg_flags >> 5 & 1)
```

A `struct tm` calendar pack changes from integer-array indices to members:

```c
// off
*a2 = (short)tp[5]*0x200 + (short)(tp[4]<<5) + (short)tp[3] + 0x6020;
*a1 = (short)tp[1]*0x20  + (short)(tp[2]<<0xb) + (short)(*tp >> 1);

// default
*a2 = (short)tp->tm_year*0x200 + (short)(tp->tm_mon<<5) + (short)tp->tm_mday + 0x6020;
*a1 = (short)tp->tm_min*0x20  + (short)(tp->tm_hour<<0xb) + (short)((unsigned int)tp->tm_sec >> 1);
```

And a monotonic-clock helper no longer splits `timespec` into two unnamed
words:

```c
// off:   return v3 + tp * 1000000000;
// default:
timespec tp;
clock_gettime(1, &tp);
return tp.tv_nsec + tp.tv_sec * 1000000000;
```

The bionic `addrinfo` order is pinned end-to-end by
`tests/stages/kuna-libctypes-aarch64.xml` on the NDK-built
`tests/fixtures/libctypes_bionic_arm64.so` (source and build recipe beside it),
and offset-by-offset by `bionic_aarch64_addrinfo_uses_bionic_pointer_order`.

## Deliberately not promoted

Libc-private records whose layout is not UAPI-fixed and differs across
glibc/musl/bionic or glibc architectures stay refused off x86-64 until each is
individually measured: `FILE` (version-dependent internals), `stat`/`stat64`
(144 vs 128), `statfs`/`statvfs`, `sigaction`/`sigset_t`,
`pthread_mutex_t`, `termios` (60 vs 36), ILP32 `dirent`, and the
glibc-specific `obstack`/`utmpx`/`spwd`. `addrinfo` is the first overlay row
because its width is portable and only the pointer order differs. Extending the
tier is data plus a witness test per `(arch, family)` record.

## Persistence

The resolved profile is carried as facts on `AnalysisOutput`
(`libctypes_glibc`, `libctypes_refused`, `libctypes_lp64_portable`,
`libctypes_lp64_opaque`, `libctypes_bionic_aarch64`) and copied into the
console program, so a `--define-function` declaration after the object file is
gone rebuilds the same `LibcNaming` instead of re-deciding from the program
alone. `formatstring static` resolves the same profile from the loaded file.
