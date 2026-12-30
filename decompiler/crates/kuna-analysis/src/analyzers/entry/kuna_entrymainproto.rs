//! (kuna) `entrymainproto` — the declarations of a PE program's own entry
//! functions: `main`, `wmain`, `WinMain`, `wWinMain` and `DllMain` (P1 program
//! prep).
//!
//! kuna recovers a function's parameters from its body, and nothing inside the
//! image says what a `main` returns or that its first argument is a count: a
//! `main` that ignores its arguments prints `main(void)`, one that reads them
//! prints `main(unsigned int a0,char **a1)`, and both return whatever width the
//! body last wrote. The C runtime states all of it. Whatever names the function
//! `main` ([`super::kuna_pemain`], a COFF symbol, an export, a PDB) names the
//! routine the startup calls as `exit(main(argc, argv, envp))`, and Windows
//! documents the other four.
//!
//! This pass emits the five declarations by NAME
//! ([`AnalysisOutput::user_entries`]) and the commit applies each once every
//! source has named its functions (`kuna_console::kuna_userentries`).
//!
//! ## Why three parameters
//!
//! The runtime passes `envp` to every `main`. The declaration is applied locked,
//! so one that leaves `envp` out turns the body's read of it into a local nothing
//! assigns, while an `envp` the program ignores is one unused parameter
//! ([`super::kuna_elfmain`] makes the same choice).
//!
//! ## Conventions
//!
//! An i386 image's default convention is `__stdcall`, under which three declared
//! stack arguments are twelve bytes the function pops. `main` and `wmain` are
//! `__cdecl`; the other three are `__stdcall`.
//!
//! ## What it refuses
//!
//! - anything that is not a PE, and an image whose subsystem is neither the GUI
//!   nor the console one (a driver, an EFI image);
//! - in a DLL, everything but `DllMain`: no runtime calls a library's `main`;
//! - a name the image imports, which is another image's function;
//! - `main` beside Free Pascal's `PASCALMAIN`, which names the same program body:
//!   its runtime calls that with no argument;
//! - at the commit: a name two functions carry, the function at
//!   `AddressOfEntryPoint` (the loader passes that one no `argc`), and a function
//!   another source declares (DWARF, a decorated name).

use kuna_decomp::dtype::{type_metatype, Datatype};
use kuna_decomp::fspec::PrototypePieces;
use object::read::pe::{ImageNtHeaders, ImageOptionalHeader, PeFile};
use object::read::Object;
use object::{pe, FileKind, LittleEndian as LE, ObjectSymbol};
use std::rc::Rc;

use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase, UserEntryDecl};

/// (kuna) The PE user-entry declaration pass (`entrymainproto`).
pub struct EntryMainProtoPass;

impl AnalysisPass for EntryMainProtoPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "entrymainproto"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        out.user_entries = user_entries(ctx);
        out
    }
}

/// What an image can declare: a program's entry functions, or a library's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Program,
    Library,
}

fn image_kind(file: &object::File, bytes: &[u8]) -> Option<Kind> {
    fn read<Pe: ImageNtHeaders>(bytes: &[u8]) -> Option<(u16, u16)> {
        let nt = PeFile::<Pe>::parse(bytes).ok()?.nt_headers();
        Some((nt.file_header().characteristics.get(LE), nt.optional_header().subsystem()))
    }
    if file.format() != object::BinaryFormat::Pe {
        return None;
    }
    let (characteristics, subsystem) = match FileKind::parse(bytes).ok()? {
        FileKind::Pe32 => read::<pe::ImageNtHeaders32>(bytes)?,
        FileKind::Pe64 => read::<pe::ImageNtHeaders64>(bytes)?,
        _ => return None,
    };
    if !matches!(subsystem, pe::IMAGE_SUBSYSTEM_WINDOWS_GUI | pe::IMAGE_SUBSYSTEM_WINDOWS_CUI) {
        return None;
    }
    Some(if characteristics & pe::IMAGE_FILE_DLL != 0 { Kind::Library } else { Kind::Program })
}

/// Every declaration this image can apply, empty off PE.
fn user_entries(ctx: &AnalysisCtx) -> Vec<UserEntryDecl> {
    let Some(kind) = image_kind(ctx.file, ctx.bytes) else {
        return Vec::new();
    };
    let Some(types) = EntryTypes::new(ctx) else {
        return Vec::new();
    };
    let EntryTypes { int, uint, handle, text, texts, wtext, wtexts } = &types;
    let arguments = |vector| [(int, "argc"), (vector, "argv"), (vector, "envp")];
    let windows = |line| {
        [(handle, "hInstance"), (handle, "hPrevInstance"), (line, "lpCmdLine"), (int, "nShowCmd")]
    };
    type Decl<'a> = (Kind, &'a str, &'a [(&'a Rc<Datatype>, &'a str)], &'static [&'static str]);
    let decls: &[Decl] = &[
        (Kind::Program, "main", &arguments(texts), &[]),
        (Kind::Program, "wmain", &arguments(wtexts), &[]),
        (Kind::Program, "WinMain", &windows(text), &["", "HINSTANCE", "HINSTANCE", "LPSTR"]),
        (Kind::Program, "wWinMain", &windows(wtext), &["", "HINSTANCE", "HINSTANCE", "LPWSTR"]),
        (
            Kind::Library,
            "DllMain",
            &[(handle, "hinstDLL"), (uint, "fdwReason"), (handle, "lpvReserved")],
            &["BOOL", "HINSTANCE", "DWORD"],
        ),
    ];
    let sdk = kuna_decomp::kuna_wintypes::wintypes_enabled();
    let i386 = ctx.file.architecture() == object::Architecture::I386;
    let imports = ctx.file.imports().unwrap_or_default();
    let pascal = ctx.file.symbols().any(|s| matches!(s.name_bytes(), Ok(b"PASCALMAIN" | b"_PASCALMAIN")));
    decls
        .iter()
        // A program links a library's `DllMain` too, from a static runtime.
        .filter(|(k, name, ..)| {
            (kind == Kind::Program || *k == kind)
                && !(pascal && *name == "main")
                && !imports.iter().any(|i| i.name() == name.as_bytes())
        })
        .map(|&(_, name, params, sdk_names)| UserEntryDecl {
            spellings: if i386 { vec![name.to_string(), format!("_{name}")] } else { vec![name.to_string()] },
            image_entry: ctx.file.entry(),
            model: (i386 && name.ends_with("main")).then_some("__cdecl"),
            pieces: PrototypePieces {
                name: name.to_string(),
                outtype: Some(Rc::clone(int)),
                intypes: params.iter().map(|(ty, _)| Rc::clone(ty)).collect(),
                innames: params.iter().map(|(_, name)| name.to_string()).collect(),
                first_var_arg_slot: -1,
                output_storage: None,
                input_storage: Vec::new(),
                kuna_library_names: None,
                kuna_library_table: false,
                void_prototype_source: None,
            },
            sdk_names: if sdk { sdk_names } else { &[] },
        })
        .collect()
}

/// The types the declarations are built in: a handle is `void *`. The commit puts
/// the SDK's names on those of the functions Windows documents
/// ([`UserEntryDecl::sdk_names`]).
struct EntryTypes {
    int: Rc<Datatype>,
    uint: Rc<Datatype>,
    handle: Rc<Datatype>,
    text: Rc<Datatype>,
    texts: Rc<Datatype>,
    wtext: Rc<Datatype>,
    wtexts: Rc<Datatype>,
}

impl EntryTypes {
    fn new(ctx: &AnalysisCtx) -> Option<Self> {
        let types = ctx.arch.types();
        let (_, word_size) = ctx.arch.data_org();
        let pointer =
            |to: &Rc<Datatype>| types.get_type_pointer(types.get_size_of_pointer(), Rc::clone(to), word_size).ok();
        let text = pointer(&types.get_type_char(types.get_size_of_char()).ok()?)?;
        let wtext = pointer(&types.get_type_char(types.get_size_of_wchar()).ok()?)?;
        Some(Self {
            int: types.get_base(4, type_metatype::TYPE_INT).ok()?,
            uint: types.get_base(4, type_metatype::TYPE_UINT).ok()?,
            handle: pointer(&types.get_type_void().ok()?)?,
            texts: pointer(&text)?,
            wtexts: pointer(&wtext)?,
            text,
            wtext,
        })
    }
}

/// The MSVC CRT accessors `__scrt_common_main_seh` reads each `main` argument
/// through, mapped to the parameter slot each one feeds.
///
/// `_get_initial_wide_environment` / `__p___wargv` are the `wmain` spellings of
/// the same three fetches; the slot layout is identical.
///
/// The list is deliberately confined to the **UCRT** spellings, the ones
/// `__scrt_common_main_seh` uses. The msvcrt-era environment accessors belong to
/// a different idiom and are handled by [`REJECTORS`] instead.
const ACCESSORS: &[(&str, Slot)] = &[
    ("__p___argc", Slot::Argc),
    ("__p___argv", Slot::Argv),
    ("__p___wargv", Slot::Argv),
    ("_get_initial_narrow_environment", Slot::Envp),
    ("_get_initial_wide_environment", Slot::Envp),
];

/// Names whose presence in the window means this is NOT the UCRT startup, and the
/// cluster is abandoned.
///
/// MinGW links against msvcrt and reaches the same three values through
/// `__getmainargs`, which fills them via OUT pointers. Its shim calls
/// `__p___argc` and `__p___argv` too, so the accessor test alone matches inside
/// it — and the next direct call there is `_set_new_mode`, not `main`. Seven
/// images in the crackmes corpus have that shape. The unnamed-callee guard below
/// happens to reject all seven (every candidate it produces is a named import),
/// but that is luck rather than reasoning: on an image where the following call
/// landed on a local function the match would stand. Naming the shim's own
/// accessors and bailing on them is the guard that actually holds.
const REJECTORS: &[&str] = &["__p__environ", "__p__wenviron", "__getmainargs", "__wgetmainargs"];

/// Which `main` parameter an accessor call supplies.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum Slot {
    Argc,
    Argv,
    Envp,
}

/// How far past the last accessor call the `call main` may sit. The MSVC
/// sequence is three calls plus their register moves — 29 bytes on the witness;
/// the bound is generous enough for an inlined `__scrt_initialize_onexit_tables`
/// tail without reaching a second, unrelated call cluster.
const WINDOW: u64 = 96;

/// The callee of the UCRT startup's accessor-cluster call and the slots the
/// cluster established, or `None` when the image imports no accessor or no
/// cluster is followed by a call into the image. Shared with `pemain`.
pub(super) fn ucrt_main_call(
    file: &object::File,
    bytes: &[u8],
    execs: &[(u64, u64, Vec<u8>)],
) -> Option<(u64, Vec<Slot>)> {
    let (accessors, rejectors) = accessor_addrs(file, bytes);
    if accessors.is_empty() {
        return None;
    }
    find_main_call(execs, &accessors, &rejectors)
}

/// `(vma, slot)` for every CRT argument accessor the image imports, and the bare
/// VMAs of the [`REJECTORS`], at every address a direct CALL can reach either by
/// (the import thunk and the IAT slot both carry the name).
fn accessor_addrs(file: &object::File, bytes: &[u8]) -> (Vec<(u64, Slot)>, Vec<u64>) {
    let mut out: Vec<(u64, Slot)> = Vec::new();
    let mut reject: Vec<u64> = Vec::new();
    for sym in crate::loader::format::resolve_imports(file, bytes) {
        let name = String::from_utf8_lossy(&sym.name).into_owned();
        if let Some((_, slot)) = ACCESSORS.iter().find(|(n, _)| *n == name) {
            out.push((sym.addr, *slot));
        } else if REJECTORS.contains(&name.as_str()) {
            reject.push(sym.addr);
        }
    }
    out.sort_by_key(|(a, _)| *a);
    out.dedup_by_key(|(a, _)| *a);
    reject.sort_unstable();
    reject.dedup();
    (out, reject)
}

/// Walk the executable bytes for the accessor cluster and return the callee of
/// the first direct CALL after it, with the slots the cluster established.
///
/// This is a byte scan for `E8 rel32`, not a disassembly: the CRT startup is
/// ordinary compiler output with no overlapping encodings, and a false `E8`
/// inside an immediate cannot pass the test below — it would have to point at a
/// CRT accessor by accident and then be followed by a call to mapped code.
fn find_main_call(
    execs: &[(u64, u64, Vec<u8>)],
    accessors: &[(u64, Slot)],
    rejectors: &[u64],
) -> Option<(u64, Vec<Slot>)> {
    let slot_at = |t: u64| accessors.iter().find(|(a, _)| *a == t).map(|(_, s)| *s);
    for (lo, hi, data) in execs {
        let mut i = 0usize;
        let mut seen: Vec<Slot> = Vec::new();
        let mut last_accessor: Option<u64> = None;
        while i + 5 <= data.len() {
            if data[i] != 0xE8 {
                i += 1;
                continue;
            }
            let vma = lo + i as u64;
            let disp = i32::from_le_bytes([data[i + 1], data[i + 2], data[i + 3], data[i + 4]]);
            let target = (vma + 5).wrapping_add(disp as i64 as u64);
            match slot_at(target) {
                Some(slot) => {
                    if last_accessor.is_none_or(|prev| vma - prev <= WINDOW) {
                        if !seen.contains(&slot) {
                            seen.push(slot);
                        }
                    } else {
                        seen = vec![slot];
                    }
                    last_accessor = Some(vma);
                }
                None if rejectors.binary_search(&target).is_ok() => {
                    seen.clear();
                    last_accessor = None;
                }
                None => {
                    let in_window = last_accessor.is_some_and(|prev| vma - prev <= WINDOW);
                    if in_window
                        && seen.contains(&Slot::Argc)
                        && seen.contains(&Slot::Argv)
                        && target >= *lo
                        && target < *hi
                    {
                        return Some((target, seen));
                    }
                    if !in_window {
                        seen.clear();
                        last_accessor = None;
                    }
                }
            }
            i += 5;
        }
    }
    None
}
