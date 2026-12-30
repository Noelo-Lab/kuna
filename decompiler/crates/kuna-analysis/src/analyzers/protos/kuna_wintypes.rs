//! (kuna `wintypes`) The Windows API as the SDK declares it: prototypes with
//! the SDK's typedef names and records, for the functions a PE imports.
//!
//! [`super::kuna_win32sigs`] carries a hundred and fifty hand-reduced
//! signatures. An API it lacks has no declaration, so an x86 call to it keeps
//! neither its arguments nor the bytes the callee pops, and what it does carry
//! is spelled in `void *` and `unsigned int`. The table here ([`table`]) holds
//! the exports of the libraries a program is likely to import, about 13,000,
//! and the 4,600 types they mention, derived from Microsoft's own metadata by
//! `scripts/win32api/gen.py`. [`WinTypesPass`] parks one prototype per imported
//! address, over whatever the hand table parked there.
//!
//! # Which function gets a declaration
//!
//! One imported from a library the table covers ([`table::covers`]), under the
//! name that library exports it by. The same spelling from anywhere else is
//! another function: `cygwin1.dll`'s `connect` is `__cdecl`, and a declaration
//! also says how many bytes an x86 callee pops. Only the addresses the import
//! resolver names are keyed, the slot and the veneer that jumps through it.
//!
//! # Types
//!
//! A typedef is interned under its SDK name over the type it stands for, so a
//! variable a `HANDLE` reaches is declared `HANDLE` and behaves as the
//! `void *` it is. A record has the layout of the image's own pointer width
//! (and of x86 where that differs from other 32-bit targets) and is flagged
//! [`flags::sdk_record`], which holds it to the rules a laid-out libc record
//! answers to: a pointer the caller reaches past is not one
//! (`kuna_libcfit`), and a frame slot something else shares gives it up
//! (`kuna_libcslot`).
//!
//! A type the image's own debug information defined is used in place of the
//! table's, under the name it has there (`_STARTUPINFOA`, `tagMSG`), when it is
//! as wide. Where another type of the image holds the name, a pointer to the
//! record is a `void *`, and a declaration that takes it by value is dropped.

mod table;

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::{int4, uint4};
use kuna_decomp::dtype::{flags, type_metatype, Datatype, TypeFactory, TypeField};
use kuna_decomp::fspec::PrototypePieces;
use kuna_decomp::kuna_libcnames::LibraryNames;

use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase};
use table::{Definition, Type};

/// Seed the Windows API declarations onto a PE's imports.
pub struct WinTypesPass;

impl AnalysisPass for WinTypesPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "wintypes"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        if ctx.file.format() != object::BinaryFormat::Pe || !kuna_decomp::kuna_wintypes::wintypes_enabled() {
            return out;
        }
        let from_system = crate::loader::pe_iat::import_names(ctx.bytes, &|dll| {
            std::str::from_utf8(dll).is_ok_and(table::covers)
        });
        if from_system.is_empty() {
            return out;
        }
        let Some(mut sdk) = Sdk::new(ctx.file, ctx.arch.types(), ctx.arch.data_org().1) else { return out };
        let mut done: BTreeMap<String, Option<PrototypePieces>> = BTreeMap::new();
        for (name, addr) in super::resolved_import_addrs(ctx.file, ctx.bytes) {
            if !from_system.contains(name.as_bytes()) {
                continue;
            }
            let pieces = done.entry(name).or_insert_with_key(|name| {
                let (pieces, cdecl) = sdk.declare(name)?;
                if cdecl {
                    out.c_runtime_imports.push(name.clone());
                }
                Some(pieces)
            });
            if let Some(pieces) = pieces {
                out.sdk_types = true;
                out.prototypes_at.push((addr, pieces.clone()));
            }
        }
        out
    }
}

/// (kuna `declaredlibcproto`) The declaration of the API whose name a directive
/// gave to an address of a Windows image of the language `archid`, and whether
/// it is `__cdecl`.
pub fn declared_prototype(
    name: &str,
    archid: &str,
    types: &dyn TypeFactory,
    word_size: uint4,
) -> Option<(PrototypePieces, bool)> {
    Sdk::for_archid(archid, types, word_size)?.declare(name)
}

/// (kuna `wintypes`) What a decompile reads to type the result of a
/// `GetProcAddress` of a tabled name ([`kuna_decomp::kuna_procaddress`]).
pub const API: (kuna_decomp::kuna_procaddress::Prototype, kuna_decomp::kuna_procaddress::Exports) =
    (declared_prototype, exports);

/// Whether the library `dll` (a file name or its stem, any case) exports `name`
/// as the SDK declares it; `None` for one the table does not cover, which is
/// another program's (the image's own, for an empty name). Libraries that
/// forward to one another count as one: `kernel32`, `kernelbase`, `ntdll` and
/// the API sets, and `ws2_32` and `wsock32`.
pub fn exports(name: &str, dll: &str) -> Option<bool> {
    if !table::covers(dll) {
        return None;
    }
    let family = |stem: &str| -> String {
        let stem = stem.to_ascii_lowercase();
        let stem = stem.rsplit_once('.').map_or(stem.as_str(), |(s, _)| s).to_string();
        match stem.as_str() {
            "kernel32" | "kernelbase" | "ntdll" | "onecore" => "kernel32".into(),
            s if s.starts_with("api-ms-win-") || s.starts_with("ext-ms-") => "kernel32".into(),
            "wsock32" => "ws2_32".into(),
            _ => stem,
        }
    };
    let wanted = family(dll);
    let body = [table::X86, table::X64, table::ARM64, table::NARROW].into_iter().find_map(|t| table::functions().find(name, t))?;
    let mut listed = table::exporters(body).peekable();
    if listed.peek().is_none() {
        return Some(true);
    }
    Some(listed.any(|l| family(l) == wanted))
}

/// (kuna `wintypes constants`) The line of `enums.z` named `key` (`f.OpenProcess`,
/// `e.HKEY`) for an image of the language `archid` whose pointers are `ptr`
/// bytes: what the printer reads to name a constant in a declared import's slot.
pub fn constants_line(key: &str, archid: &str, ptr: int4) -> Option<&'static str> {
    table::enums().find(key, target(archid, ptr)?)
}

/// The table's target bit of an image of the language `archid`, if a Windows one.
fn target(archid: &str, ptr: int4) -> Option<u8> {
    if !archid.ends_with(":windows") && !archid.ends_with(":borlanddelphi") {
        return None;
    }
    Some(match (archid.split(':').next()?, ptr) {
        ("x86", 4) => table::X86,
        ("x86", 8) => table::X64,
        ("AARCH64", 8) => table::ARM64,
        (_, 4) => table::NARROW,
        _ => return None,
    })
}

/// Spell the declaration of a Windows image's function in the SDK's types:
/// `names` has one for the result and then for each parameter, or "" for one that
/// keeps the type it has, as does one the image's own types refuse.
pub fn respell(
    pieces: &mut PrototypePieces,
    names: &[&'static str],
    archid: &str,
    types: &dyn TypeFactory,
    word_size: uint4,
) {
    let Some(mut sdk) = Sdk::for_archid(archid, types, word_size) else { return };
    for (held, name) in pieces.outtype.iter_mut().chain(&mut pieces.intypes).zip(names) {
        if let Some(of) = (!name.is_empty()).then(|| sdk.named(name).ok()).flatten() {
            *held = of;
        }
    }
}

/// The table read into one image's type factory.
struct Sdk<'a> {
    types: &'a dyn TypeFactory,
    target: u8,
    ptr: int4,
    word_size: uint4,
    /// The types built so far; `None` for one the image's own types refuse.
    built: HashMap<&'static str, Option<Rc<Datatype>>>,
    /// The records whose members are being built, which a pointer may name.
    open: HashMap<&'static str, Rc<Datatype>>,
}

fn refused(name: &str) -> KunaError {
    KunaError::lowlevel(format!("wintypes: no type for `{name}`"))
}

impl<'a> Sdk<'a> {
    fn new(file: &object::File, types: &'a dyn TypeFactory, word_size: uint4) -> Option<Self> {
        use object::Object;
        Self::for_machine(file.architecture(), types, word_size)
    }

    /// The table for an image loaded under the language `archid`, if a Windows one.
    fn for_archid(archid: &str, types: &'a dyn TypeFactory, word_size: uint4) -> Option<Self> {
        let ptr = types.get_size_of_pointer();
        Some(Sdk { types, target: target(archid, ptr)?, ptr, word_size, built: HashMap::new(), open: HashMap::new() })
    }

    fn for_machine(machine: object::Architecture, types: &'a dyn TypeFactory, word_size: uint4) -> Option<Self> {
        use object::Architecture as A;
        let ptr = types.get_size_of_pointer();
        let target = match (machine, ptr) {
            (A::I386, 4) => table::X86,
            (A::X86_64, 8) => table::X64,
            (A::Aarch64, 8) => table::ARM64,
            (_, 4) => table::NARROW,
            _ => return None,
        };
        Some(Sdk { types, target, ptr, word_size, built: HashMap::new(), open: HashMap::new() })
    }

    /// The prototype of the export `name`, and whether it is `__cdecl`.
    fn declare(&mut self, name: &str) -> Option<(PrototypePieces, bool)> {
        let sig = table::parse_signature(table::functions().find(name, self.target)?)?;
        let mut pieces = self.pieces(&sig).ok()?;
        pieces.name = name.to_string();
        pieces.kuna_library_names = Some(library_names(name, &sig));
        pieces.kuna_library_table = true;
        for (i, _) in sig.params.iter().enumerate().filter(|(_, p)| p.fills) {
            self.types.kuna_mark_filled_parameter(name, i);
        }
        Some((pieces, sig.cdecl))
    }

    fn pieces(&mut self, sig: &table::Signature<'static>) -> KunaResult<PrototypePieces> {
        let outtype = Some(self.build(sig.ret)?);
        let intypes = sig.params.iter().map(|p| self.build(p.of)).collect::<KunaResult<Vec<_>>>()?;
        Ok(PrototypePieces {
            name: String::new(),
            outtype,
            innames: vec![String::new(); intypes.len()],
            first_var_arg_slot: if sig.variadic { intypes.len() as int4 } else { -1 },
            intypes,
            output_storage: None,
            input_storage: Vec::new(),
            kuna_library_names: None,
            kuna_library_table: false,
            void_prototype_source: None,
        })
    }

    fn build(&mut self, text: &'static str) -> KunaResult<Rc<Datatype>> {
        match table::parse_type(text).ok_or_else(|| refused(text))? {
            Type::Primitive(code) => self.primitive(code),
            Type::Pointer(of) => {
                let pointee = match table::parse_type(of) {
                    Some(Type::Named(name)) => match self.named(name) {
                        Ok(t) => t,
                        Err(_) => self.types.get_type_void()?,
                    },
                    _ => self.build(of)?,
                };
                self.types.get_type_pointer(self.ptr, pointee, self.word_size)
            }
            Type::Array(count, of) => {
                let element = self.build(of)?;
                self.types.get_type_array(count, element)
            }
            Type::Named(name) if self.open.contains_key(name) => Err(refused(name)),
            Type::Named(name) => self.named(name),
        }
    }

    fn primitive(&self, code: u8) -> KunaResult<Rc<Datatype>> {
        use type_metatype::{TYPE_FLOAT, TYPE_INT, TYPE_UINT};
        let (size, meta) = match code {
            b'v' => return self.types.get_type_void(),
            b'c' => return self.types.get_type_char(self.types.get_size_of_char()),
            b'w' => return self.types.get_type_char(2),
            b'h' => (1, TYPE_UINT),
            b's' => (2, TYPE_INT),
            b't' => (2, TYPE_UINT),
            b'i' => (4, TYPE_INT),
            b'j' => (4, TYPE_UINT),
            b'x' => (8, TYPE_INT),
            b'y' => (8, TYPE_UINT),
            b'n' => (self.ptr, TYPE_INT),
            b'm' => (self.ptr, TYPE_UINT),
            b'f' => (4, TYPE_FLOAT),
            b'd' => (8, TYPE_FLOAT),
            _ => return Err(refused(&char::from(code).to_string())),
        };
        self.types.get_base(size, meta)
    }

    /// The type the table defines under `name`; for a record whose members are
    /// still being built, the declaration a pointer may refer to.
    fn named(&mut self, name: &'static str) -> KunaResult<Rc<Datatype>> {
        if let Some(open) = self.open.get(name) {
            return Ok(Rc::clone(open));
        }
        if let Some(built) = self.built.get(name) {
            return built.clone().ok_or_else(|| refused(name));
        }
        let built = table::types()
            .find(name, self.target)
            .and_then(table::parse_definition)
            .ok_or_else(|| refused(name))
            .and_then(|def| self.define(name, def));
        self.built.insert(name, built.as_ref().ok().map(Rc::clone));
        built
    }

    fn define(&mut self, name: &'static str, def: Definition<'static>) -> KunaResult<Rc<Datatype>> {
        match def {
            Definition::Typedef(of) => {
                let of = self.build(of)?;
                self.alias(name, of)
            }
            Definition::Same(of) => self.build(of),
            Definition::Function(body) => {
                let sig = table::parse_signature(body).ok_or_else(|| refused(name))?;
                // A callback that takes a pointer to itself, or one whose own
                // declaration cannot be built, is an untyped code address.
                let untyped = self.build("*.v")?;
                self.built.insert(name, Some(Rc::clone(&untyped)));
                let model = if sig.cdecl { "__cdecl" } else { "__stdcall" };
                let pointer = self
                    .pieces(&sig)
                    .and_then(|pieces| self.types.get_type_code_proto_named(&pieces, model))
                    .and_then(|code| self.types.get_type_pointer(self.ptr, code, self.word_size));
                self.alias(name, pointer.unwrap_or(untyped))
            }
            Definition::Record { union, size, align, members } => {
                if let Some(held) = self.held_record(name, union, size)? {
                    return Ok(held);
                }
                let shell = self.types.kuna_declare_record(name, union)?;
                self.open.insert(name, Rc::clone(&shell));
                let fields = members
                    .iter()
                    .enumerate()
                    .map(|(i, &(of, member, offset))| {
                        let t = self.build(of).or_else(|_| self.bytes(of))?;
                        let ident = if union { i as int4 } else { offset };
                        Ok(TypeField::new(ident, offset, member.to_string(), t))
                    })
                    .collect::<KunaResult<Vec<_>>>();
                self.open.remove(name);
                let fields = fields?;
                if union {
                    self.types.kuna_sdk_union(&shell, fields, size, align)
                } else {
                    self.types.set_fields_struct_raw(&shell, fields, Vec::new(), size, align, flags::sdk_record)
                }
            }
        }
    }

    /// The bytes of a member held by value whose own type the image refuses.
    fn bytes(&self, of: &str) -> KunaResult<Rc<Datatype>> {
        let (count, of) = match table::parse_type(of) {
            Some(Type::Array(count, of)) => (count, of),
            _ => (1, of),
        };
        let Some(Type::Named(name)) = table::parse_type(of) else { return Err(refused(of)) };
        match table::types().find(name, self.target).and_then(table::parse_definition) {
            Some(Definition::Record { size, .. }) => {
                let byte = self.types.get_base(1, type_metatype::TYPE_UNKNOWN)?;
                self.types.get_type_array(count * size, byte)
            }
            _ => Err(refused(name)),
        }
    }

    /// `of` under the SDK's name for it, or bare where a type of the image holds
    /// the name.
    fn alias(&self, name: &str, of: Rc<Datatype>) -> KunaResult<Rc<Datatype>> {
        match self.types.find_by_name(name)? {
            Some(held) if held.get_size() == of.get_size() && held.get_metatype() == of.get_metatype() => Ok(held),
            Some(_) => Ok(of),
            None => self.types.kuna_sdk_typedef(&of, name),
        }
    }

    /// The record the image's own types hold under `name` or the tag the SDK
    /// declares it with.
    fn held_record(&self, name: &str, union: bool, size: int4) -> KunaResult<Option<Rc<Datatype>>> {
        let meta = if union { type_metatype::TYPE_UNION } else { type_metatype::TYPE_STRUCT };
        for held in [name.to_string(), format!("_{name}"), format!("tag{name}")] {
            let Some(t) = self.types.find_by_name(&held)? else { continue };
            if t.get_metatype() == meta && t.get_size() == size {
                return Ok(Some(t));
            }
            if held == name {
                return Err(refused(name));
            }
        }
        Ok(None)
    }
}

/// The names the calls of `name` give their arguments and result: the hand
/// table's where it has them, else the SDK's. A result is named after the kind
/// of handle it is.
fn library_names(name: &str, sig: &table::Signature<'static>) -> &'static LibraryNames {
    if let Some(names) = super::kuna_libcnames::library_names(name).filter(|n| n.params.len() == sig.params.len()) {
        return names;
    }
    static NAMES: OnceLock<Mutex<HashMap<String, &'static LibraryNames>>> = OnceLock::new();
    let mut names = NAMES.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    if let Some(held) = names.get(name) {
        return held;
    }
    // One allocation for each export a run names, kept for the process.
    let params: Vec<&'static str> = sig.params.iter().map(|p| p.name).collect();
    let ret = RESULT_NAMES.iter().find(|(of, _)| sig.ret.strip_suffix(';') == Some(of)).map(|(_, name)| *name);
    let leaked: &'static LibraryNames = Box::leak(Box::new(LibraryNames { params: params.leak(), ret }));
    names.insert(name.to_string(), leaked);
    leaked
}

/// What the SDK's own declarations call a value of each handle type.
const RESULT_NAMES: &[(&str, &str)] = &[
    ("HACCEL", "hAccTable"),
    ("HBITMAP", "hbm"),
    ("HBRUSH", "hbr"),
    ("HCURSOR", "hCursor"),
    ("HDC", "hdc"),
    ("HDESK", "hDesktop"),
    ("HDROP", "hDrop"),
    ("HDWP", "hWinPosInfo"),
    ("HFONT", "hFont"),
    ("HHOOK", "hhk"),
    ("HICON", "hIcon"),
    ("HINSTANCE", "hInstance"),
    ("HINTERNET", "hInternet"),
    ("HKL", "hkl"),
    ("HMENU", "hMenu"),
    ("HMODULE", "hModule"),
    ("HMONITOR", "hMonitor"),
    ("HPALETTE", "hPal"),
    ("HPEN", "hPen"),
    ("HRESULT", "hr"),
    ("HRGN", "hrgn"),
    ("HRSRC", "hResInfo"),
    ("HWINSTA", "hWinSta"),
    ("HWND", "hWnd"),
    ("SC_HANDLE", "hSCObject"),
    ("SOCKET", "s"),
];

#[cfg(test)]
mod tests;
