//! (kuna `libctypes`) `FILE *` on a PE that imports the stream functions of a
//! Microsoft C runtime of the `msvcrt.dll` line.
//!
//! The glibc widths of the rest of this table are no claim a PE can take, but
//! one aggregate has a layout the runtime itself publishes. `msvcrt.dll` and
//! the Visual C++ runtimes up to 2013 (`msvcrNN.dll`) export their stream
//! table, `_iob`, as an array of `struct _iobuf`: a pointer, an `int`, a
//! pointer, four `int`s and a pointer, 32 bytes on x86 and 48 on x64 (the
//! `stdio.h` of mingw-w64 13.0.0, public domain; see `NOTICE`).
//! `__iob_func()` returns its first element, so `&__iob_func()[2]` is
//! `stderr`, and a program built against them steps the table by that width
//! and reads the members by name (mingw's own flush tests `_flag` and writes
//! `_ptr - _base` bytes).
//!
//! So on such an image, and only there, the stream slots name `FILE`: slot by
//! slot over the signature the shipped tables already give the import (their
//! `long` and `size_t` spellings are kept), plus five stream functions only the
//! named table declared. Nothing else of the table is named: `tm`, `stat` and
//! the rest have other layouts there. Under `glibc` (the published layouts)
//! the record has its eight members, under `opaque` it is a sized shell.
//!
//! Left out: the Universal CRT (`ucrtbase.dll`, `api-ms-win-crt-stdio-*`),
//! whose `FILE` is one pointer wide (`struct _iobuf { void *_Placeholder; }`)
//! and then types the plain words a program moves as `FILE`; an image that
//! imports from both kinds; and a statically linked runtime, which no import
//! names.

use std::collections::HashSet;
use std::rc::Rc;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::{int4, uint4};
use kuna_decomp::dtype::{flags, type_metatype, Datatype, TypeFactory};
use kuna_decomp::fspec::PrototypePieces;

use super::super::{build_pieces, kuna_crtsigs, kuna_libcsigs, LibcNaming, Sig, Ty, LIBC};
use super::glibc::{build_fields, FTy, GlibcField};
use super::Layout;
use crate::pass::{AnalysisCtx, AnalysisOutput};

/// Where a stream function takes or returns a `FILE *`: `-1` is the return
/// value, `n` the `n`th parameter. Only slots the shipped signature spells
/// `void *` are renamed.
const STREAM_SLOTS: &[(&str, &[i32])] = &[
    ("__iob_func", &[-1]),
    ("_fdopen", &[-1]),
    ("_fileno", &[0]),
    ("_pclose", &[0]),
    ("_popen", &[-1]),
    ("_wfopen", &[-1]),
    ("clearerr", &[0]),
    ("fclose", &[0]),
    ("feof", &[0]),
    ("ferror", &[0]),
    ("fflush", &[0]),
    ("fgetc", &[0]),
    ("fgets", &[2]),
    ("fopen", &[-1]),
    ("fprintf", &[0]),
    ("fputc", &[1]),
    ("fputs", &[1]),
    ("fread", &[3]),
    ("freopen", &[-1, 2]),
    ("fscanf", &[0]),
    ("fseek", &[0]),
    ("ftell", &[0]),
    ("fwrite", &[3]),
    ("getc", &[0]),
    ("putc", &[1]),
    ("rewind", &[0]),
    ("setbuf", &[0]),
    ("setvbuf", &[0]),
    ("tmpfile", &[-1]),
    ("ungetc", &[1]),
    ("vfprintf", &[0]),
];

fn legacy_dll(dll: &[u8]) -> bool {
    let dll = dll.to_ascii_lowercase();
    dll.starts_with(b"msvcr") && dll.ends_with(b".dll")
}

fn universal_dll(dll: &[u8]) -> bool {
    let dll = dll.to_ascii_lowercase();
    dll.starts_with(b"ucrtbase") || dll.starts_with(b"api-ms-win-crt-")
}

/// The names this PE imports from an `msvcrt.dll`-line runtime, when one of
/// them is a stream function of [`STREAM_SLOTS`] and the image imports nothing
/// from the Universal CRT.
pub(crate) fn stream_imports(bytes: &[u8]) -> Option<HashSet<Vec<u8>>> {
    let legacy = crate::loader::pe_iat::import_names(bytes, &legacy_dll);
    if !legacy.iter().any(|n| STREAM_SLOTS.iter().any(|(s, _)| s.as_bytes() == n.as_slice())) {
        return None;
    }
    crate::loader::pe_iat::import_names(bytes, &universal_dll).is_empty().then_some(legacy)
}

/// The width and alignment of `struct _iobuf` for a pointer of `ptr` bytes.
pub(crate) fn file_width(ptr: int4) -> (int4, int4) {
    if ptr == 8 {
        (48, 8)
    } else {
        (32, 4)
    }
}

/// `struct _iobuf` as the legacy runtimes publish it (mingw-w64 `stdio.h`):
/// x86 offsets.
const IOBUF_32: &[GlibcField] = &[
    GlibcField { off: 0x00, name: "_ptr", ty: FTy::CharPtr },
    GlibcField { off: 0x04, name: "_cnt", ty: FTy::Int },
    GlibcField { off: 0x08, name: "_base", ty: FTy::CharPtr },
    GlibcField { off: 0x0c, name: "_flag", ty: FTy::Int },
    GlibcField { off: 0x10, name: "_file", ty: FTy::Int },
    GlibcField { off: 0x14, name: "_charbuf", ty: FTy::Int },
    GlibcField { off: 0x18, name: "_bufsiz", ty: FTy::Int },
    GlibcField { off: 0x1c, name: "_tmpfname", ty: FTy::CharPtr },
];

/// [`IOBUF_32`] at x64 offsets.
const IOBUF_64: &[GlibcField] = &[
    GlibcField { off: 0x00, name: "_ptr", ty: FTy::CharPtr },
    GlibcField { off: 0x08, name: "_cnt", ty: FTy::Int },
    GlibcField { off: 0x10, name: "_base", ty: FTy::CharPtr },
    GlibcField { off: 0x18, name: "_flag", ty: FTy::Int },
    GlibcField { off: 0x1c, name: "_file", ty: FTy::Int },
    GlibcField { off: 0x20, name: "_charbuf", ty: FTy::Int },
    GlibcField { off: 0x24, name: "_bufsiz", ty: FTy::Int },
    GlibcField { off: 0x28, name: "_tmpfname", ty: FTy::CharPtr },
];

/// The tag the runtimes' headers define `FILE` as, `typedef struct _iobuf FILE`:
/// an image's debug info names the struct, not the typedef.
pub(super) const ADOPTED: &[&str] = &["_iobuf"];

/// The record the image already holds for its streams: `FILE`, or its
/// [`ADOPTED`] tag. `Err` when either name is held by a type of another width
/// or kind.
fn held_file(types: &dyn TypeFactory) -> KunaResult<Option<Rc<Datatype>>> {
    let (size, _) = file_width(types.get_size_of_pointer());
    for name in std::iter::once("FILE").chain(ADOPTED.iter().copied()) {
        if let Some(held) = types.find_by_name(name)? {
            if held.get_metatype() == type_metatype::TYPE_STRUCT && held.get_size() == size {
                return Ok(Some(held));
            }
            return Err(KunaError::lowlevel("libctypes: the stream record's name is held by another type"));
        }
    }
    Ok(None)
}

/// The `FILE` this image's streams point at: the record it already holds
/// ([`held_file`]), else the published members under the default value
/// (`glibc` lays out what a platform publishes), else a sized, incomplete
/// shell.
fn file_type(types: &dyn TypeFactory, word_size: uint4) -> KunaResult<Rc<Datatype>> {
    if let Some(held) = held_file(types)? {
        return Ok(held);
    }
    let (size, align) = file_width(types.get_size_of_pointer());
    let shell = types.get_type_struct("FILE")?;
    if kuna_decomp::kuna_libctypes::libctypes_layout() == Layout::Glibc {
        let rows = if size == 48 { IOBUF_64 } else { IOBUF_32 };
        types.kuna_mark_libc_layout("FILE");
        let fields = build_fields(rows, types, word_size, None, LibcNaming::Off)?;
        return types.set_fields_struct_raw(&shell, fields, Vec::new(), size, align, 0);
    }
    types.set_fields_struct_raw(&shell, Vec::new(), Vec::new(), size, align, flags::type_incomplete)
}

/// Stream functions only the named table declares (`fgetc`, `rewind`, ...),
/// restated with the stream slot as the `void *` [`stream_prototype`] renames.
/// Each must equal its row of that table but for that slot (tested).
pub(super) const STREAM_ONLY: &[(&str, Sig)] = &[
    ("fgetc", Sig { ret: Ty::Int, params: &[Ty::VoidPtr], vararg: -1 }),
    ("freopen", Sig { ret: Ty::VoidPtr, params: &[Ty::CharPtr, Ty::CharPtr, Ty::VoidPtr], vararg: -1 }),
    ("rewind", Sig { ret: Ty::Void, params: &[Ty::VoidPtr], vararg: -1 }),
    ("setbuf", Sig { ret: Ty::Void, params: &[Ty::VoidPtr, Ty::CharPtr], vararg: -1 }),
    ("vfprintf", Sig { ret: Ty::Int, params: &[Ty::VoidPtr, Ty::CharPtr, Ty::VoidPtr], vararg: -1 }),
];

/// The signature the shipped tables give `name`, in the order
/// `declared_libc_prototype` reads them, else its [`STREAM_ONLY`] row.
fn shipped(name: &str) -> Option<&'static Sig> {
    LIBC.iter()
        .chain(kuna_libcsigs::LIBC_EXT.iter())
        .chain(kuna_crtsigs::CRT.iter())
        .chain(STREAM_ONLY.iter())
        .find(|(n, _)| *n == name)
        .map(|(_, sig)| sig)
}

/// `name`'s shipped prototype with its stream slots pointing at `file`.
pub(crate) fn stream_prototype(
    name: &str,
    file: &Rc<Datatype>,
    types: &dyn TypeFactory,
    word_size: uint4,
) -> Option<PrototypePieces> {
    let (_, slots) = STREAM_SLOTS.iter().find(|(n, _)| *n == name)?;
    let sig = shipped(name)?;
    let at = |slot: i32| if slot < 0 { Some(sig.ret) } else { sig.params.get(slot as usize).copied() };
    if slots.iter().any(|&s| !matches!(at(s), Some(Ty::VoidPtr))) {
        return None;
    }
    let mut pieces = build_pieces(name, &kuna_libcsigs::windows_result(*sig), types, word_size, Layout::Off).ok()?;
    let ptr = types.get_type_pointer(types.get_size_of_pointer(), Rc::clone(file), word_size).ok()?;
    for &s in slots.iter() {
        if s < 0 {
            pieces.outtype = Some(Rc::clone(&ptr));
        } else {
            *pieces.intypes.get_mut(s as usize)? = Rc::clone(&ptr);
        }
    }
    Some(pieces)
}

/// Seed the stream prototypes of a PE's runtime imports.
pub(super) fn seed(
    ctx: &AnalysisCtx,
    out: &mut AnalysisOutput,
    imported: &HashSet<String>,
    resolved: &[(String, u64)],
) {
    let Some(from_runtime) = stream_imports(ctx.bytes) else { return };
    let ours = |name: &str| from_runtime.contains(name.as_bytes());
    let types = ctx.arch.types();
    let (_addr_size, word_size) = ctx.arch.data_org();
    let Ok(file) = file_type(types, word_size) else { return };
    for (name, _) in STREAM_SLOTS {
        if imported.contains(*name) && ours(name) {
            if let Some(pieces) = stream_prototype(name, &file, types, word_size) {
                out.prototypes.push(pieces);
            }
        }
    }
    for (name, addr) in resolved.iter().filter(|(n, _)| ours(n)) {
        if let Some(pieces) = stream_prototype(name, &file, types, word_size) {
            out.prototypes_at.push((*addr, pieces));
        }
    }
}

/// [`stream_prototype`] for a name `fmtstatic` overrides at a call site, once
/// `seed` has interned this image's `FILE`: the override's fixed parameters
/// then say what the parked prototype says.
pub(crate) fn interned_stream_prototype(
    file: &object::File,
    bytes: &[u8],
    name: &str,
    types: &dyn TypeFactory,
    word_size: uint4,
) -> Option<PrototypePieces> {
    if file.format() != object::BinaryFormat::Pe
        || kuna_decomp::kuna_libctypes::libctypes_layout() == Layout::Off
        || !STREAM_SLOTS.iter().any(|(n, _)| *n == name)
        || !stream_imports(bytes)?.contains(name.as_bytes())
    {
        return None;
    }
    let held = held_file(types).ok()??;
    stream_prototype(name, &held, types, word_size)
}

#[cfg(test)]
#[path = "msvcrt/tests.rs"]
mod tests;
