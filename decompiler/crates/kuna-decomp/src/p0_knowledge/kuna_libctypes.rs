//! (kuna `libctypes`) The named-libc-aggregate gate — spell a libc/POSIX
//! aggregate pointer in the built-in prototype tables (`FILE *`, `stat *`,
//! `DIR *`, `option *`, …) instead of the width-stable `void *` those slots
//! carry today.
//!
//! The prototype tables' [`Ty`](../../../kuna_analysis/protos) vocabulary is
//! deliberately width-stable, so every aggregate pointer in them is a `void *`.
//! That is honest about the width and silent about the pointee: a `fopen`
//! result, a `fclose` argument and an `__uflow` parameter are all `void *`, and
//! nothing downstream can tell them apart. The table entry is the only place the
//! pointee is known — `int fclose(FILE *)` is not an inference, it is the
//! declaration — so this gate teaches the table to say so.
//!
//! ## Why this is an env-var bridge, not an `Architecture` flag
//!
//! The named shells are interned into the type factory by the analysis pass at
//! `load file`, which runs **upstream of every `option` command** and, in
//! `kuna decompile-all`, upstream of `apply_runtime_options`: an
//! `Architecture` bool read inside the pass would see the constructor default
//! whatever the user asked for. So the gate is a process environment variable
//! ([`LIBCTYPES_ENV`]), consulted by the pass and by the declared-name lookup,
//! exported by the `kuna decompile`/`decompile-all` CLI before the load and set
//! by the console's `option libctypes …` arm, exactly as the other load-time
//! gates do. The companion
//! `Architecture::analysis_libctypes` bool keeps the option catalog-visible and
//! makes `phase catalog`'s live `current` field reflect it.
//!
//! With the gate off the pass does not run at all, so not one named shell is
//! interned and the output is byte-identical to the `void *` tables alone.
//!
//! ## The third value
//!
//! `glibc` additionally installs the PUBLISHED x86-64 field layouts of the nine
//! aggregates whose members are part of the platform's API (`FILE`, `stat`,
//! `timespec`, `timeval`, `tm`, `passwd`, `group`, `option`, `dirent`), so a
//! field access renders under its own name and the loaded value carries the
//! field's type. The pass installs them only on a target the layouts are true of
//! — an x86-64 ELF whose `.dynstr` names glibc — and keeps the `opaque` shells
//! everywhere else.
//!
//! Default **opaque**: the table's own declaration is the strongest evidence
//! about a libc pointee that exists, and `void *` discards it. The 675
//! datatest assertions are structurally untouched (no datatest loads a file);
//! the evidence for the default is the corpus sweep recorded in
//! `docs/features/libctypes/record.json`. `--option libctypes off` restores the
//! byte-identical `void *` tables.

/// Environment variable that gates the named libc aggregate types (read by
/// `kuna-analysis::analyzers::protos::kuna_libctypes`). Absent or any value
/// other than the off-tokens ⇒ **enabled**; set to `off`/`0`/`false` ⇒ disabled
/// (the `void *` tables); set to `glibc` ⇒ enabled with the published field
/// layouts (see [`LibcTypesLayout`]).
pub const LIBCTYPES_ENV: &str = "KUNA_LIBCTYPES";

/// How much of an aggregate the table says.
///
/// The two enabled values differ only in what is inside the shell, never in
/// which slots are named: `opaque` interns a sized, fieldless, incomplete
/// struct, so `f->_IO_read_ptr` renders as a word at its offset,
/// `((unsigned char **)f)[1]`; `glibc` fills the
/// nine aggregates whose layout is PUBLIC in the installed headers with their
/// real x86-64 fields, so the same access renders under its own name and the
/// loaded value carries the field's type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LibcTypesLayout {
    /// The `void *` tables, untouched — the pass does not run.
    Off,
    /// Named, sized, fieldless shells.
    Opaque,
    /// Named shells plus the published glibc x86-64 field layouts, on a target
    /// the layouts are true of (the decision is the analysis pass's:
    /// `kuna_libctypes::glibc::target_is_glibc_x86_64`).
    Glibc,
}

/// The layout this process asks for, from [`LIBCTYPES_ENV`]. Unset ⇒
/// [`LibcTypesLayout::Glibc`] (the shipped default); an unrecognised token is
/// read as the default rather than refused, because this is a bridge, not the
/// validator — `Architecture::set_kuna_option` rejects a bad value at the
/// `option` line, where the operator can see it.
pub fn libctypes_layout() -> LibcTypesLayout {
    crate::kuna_loadoptions::scoped(|o| o.libctypes)
        .unwrap_or_else(crate::kuna_loadoptions::env::libctypes)
}

/// Whether the named libc aggregate types are enabled for this process.
/// Default **on**: only an explicit off-token in [`LIBCTYPES_ENV`] disables it.
pub fn libctypes_enabled() -> bool {
    libctypes_layout() != LibcTypesLayout::Off
}

/// Every aggregate the table may name, under the spelling it is interned and
/// printed with, plus `_IO_FILE` and `_iobuf`: glibc's and the Microsoft
/// runtimes' own tags for `FILE`, which an image's debug info defines and the
/// table adopts. Kept in step with the widths in
/// `kuna_analysis`'s `NAMED_AGGREGATES` by a test there.
pub const AGGREGATE_NAMES: &[&str] = &[
    "DIR", "FILE", "_IO_FILE", "_iobuf", "addrinfo", "dirent", "fd_set", "group", "hostent", "iovec",
    "itimerval", "lconv", "mbstate_t", "msghdr", "obstack", "option", "passwd", "pollfd",
    "pthread_mutex_t", "re_pattern_buffer", "rlimit", "rusage", "servent", "sigaction",
    "sigset_t", "sockaddr", "spwd", "stat", "stat64", "statfs", "statvfs", "statvfs64",
    "termios", "timespec", "timeval", "tm", "utimbuf", "utmp", "utmpx", "utsname",
];

/// The [`AGGREGATE_NAMES`] the tables carried before `glibc` laid records out.
/// A record the image's DWARF or the program defines under one of the others
/// (`addrinfo`, `utsname`, ...) is the program's own type, and `kuna_libcfit`
/// does not measure a pointer to it against the record's width.
pub const NAMED_BEFORE_LAYOUTS: &[&str] = &[
    "DIR", "FILE", "_IO_FILE", "dirent", "group", "lconv", "mbstate_t", "obstack",
    "option", "passwd", "pthread_mutex_t", "re_pattern_buffer", "sigaction", "sigset_t",
    "sockaddr", "spwd", "stat", "statfs", "termios", "timespec", "timeval", "tm", "utmp",
    "utmpx",
];

/// The prototype parameters that point at a record of a name in
/// [`NAMED_BEFORE_LAYOUTS`] but came with the layouts, `void *` before:
/// (function, parameter index). `select` took its `timeval *` as `void *`
/// until `fd_set` had a layout, so no slot held a `timeval` for it, and
/// `kuna_libcslot` asks about such a record like one under a new name. Kept in
/// step with `kuna_analysis`'s tables by a test there.
pub const OLDER_RECORDS_GAINED_WITH_LAYOUTS: &[(&str, usize)] =
    &[("ppoll", 2), ("pselect", 4), ("select", 4), ("strptime", 2)];

/// The parameters that take a pair of records but stay `void *` in the
/// prototypes, since naming one element would shrink the caller's array to it:
/// (function, parameter index, record). `kuna_libcslot` reads one as a claim
/// on the frame slot it is handed, so a `struct stat` sharing the slot with
/// the `timespec` pair `utimensat` takes is given back (coreutils `install`'s
/// `install_file_in_file`). Kept in step with `kuna_analysis`'s tables by a
/// test there.
pub const RECORD_PAIR_PARAMS: &[(&str, usize, &str)] = &[
    ("futimens", 1, "timespec"),
    ("futimes", 1, "timeval"),
    ("futimesat", 2, "timeval"),
    ("lutimes", 1, "timeval"),
    ("utimensat", 2, "timespec"),
    ("utimes", 1, "timeval"),
];

/// Export a `set_kuna_option("libctypes", val)` choice to [`LIBCTYPES_ENV`] so a
/// later `load file` in the *same* process sees it (the interactive
/// `option libctypes glibc` before `load file` path; the CLI sets the env var on
/// the subprocess directly).
pub fn set_libctypes_env_layout(layout: LibcTypesLayout) {
    std::env::set_var(
        LIBCTYPES_ENV,
        match layout {
            LibcTypesLayout::Off => "off",
            LibcTypesLayout::Opaque => "opaque",
            LibcTypesLayout::Glibc => "glibc",
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_before_layouts_are_aggregate_names() {
        for name in NAMED_BEFORE_LAYOUTS {
            assert!(AGGREGATE_NAMES.contains(name), "{name}");
        }
    }

    /// The gate defaults to `glibc` (unset env), only the off-tokens disable
    /// it, and the on-words ask for the fieldless shells. Serialized by being a
    /// single test (env is process-global).
    #[test]
    fn libctypes_env_gate() {
        std::env::remove_var(LIBCTYPES_ENV);
        assert!(libctypes_enabled(), "unset => default-on");
        assert_eq!(libctypes_layout(), LibcTypesLayout::Glibc, "unset => glibc");
        for off in ["off", "0", "false", "OFF", " off "] {
            std::env::set_var(LIBCTYPES_ENV, off);
            assert!(!libctypes_enabled(), "`{off}` should disable");
            assert_eq!(libctypes_layout(), LibcTypesLayout::Off);
        }
        for on in ["opaque", "on", "1", "true", "OPAQUE", " opaque "] {
            std::env::set_var(LIBCTYPES_ENV, on);
            assert!(libctypes_enabled(), "`{on}` should enable");
            assert_eq!(libctypes_layout(), LibcTypesLayout::Opaque, "`{on}` is not a layout");
        }
        for g in ["glibc", "GLIBC", " glibc ", "", "future"] {
            std::env::set_var(LIBCTYPES_ENV, g);
            assert!(libctypes_enabled(), "`{g}` should enable");
            assert_eq!(libctypes_layout(), LibcTypesLayout::Glibc, "`{g}` asks for layouts");
        }
        for (layout, want) in [
            (LibcTypesLayout::Off, LibcTypesLayout::Off),
            (LibcTypesLayout::Opaque, LibcTypesLayout::Opaque),
            (LibcTypesLayout::Glibc, LibcTypesLayout::Glibc),
        ] {
            set_libctypes_env_layout(layout);
            assert_eq!(libctypes_layout(), want);
        }
        std::env::remove_var(LIBCTYPES_ENV);
    }
}
