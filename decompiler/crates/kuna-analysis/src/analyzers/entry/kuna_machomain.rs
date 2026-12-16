//! (kuna) `machomain` — name the Mach-O `LC_MAIN` entry routine `main` and give
//! it the conventional `int main(int, char **)` prototype (P1 program prep).
//!
//! On a stripped Mach-O executable every function comes out `sub_<addr>`, and
//! the one an agent needs first — the program's entry — is indistinguishable
//! from the rest of the inventory: `kuna functions` lists 24 `sub_*` and no
//! `main`, so finding where the program starts means reading bodies. `LC_MAIN`
//! is a load command that survives `strip`, and `dyld` calls the address it
//! states (`__TEXT.vmaddr + entryoff`) as `main(argc, argv, envp, apple)`. Its
//! header comment calls `entryoff` the offset of `main()`, but the load command
//! holds only an address: the linker puts there whatever its entry symbol is.
//! The name is a fact only through the linker's default for that symbol:
//!
//! - Apple's `ld` takes `_main` when no `-e` names another
//!   (`apple-oss-distributions/ld64`, `src/ld/Options.cpp`,
//!   `Options::reconfigureDefaults`, the `LC_MAIN` case:
//!   `if ( fEntryName == NULL ) fEntryName = "_main";`);
//! - LLVM's `ld64.lld` does the same (`lld/MachO/Driver.cpp` at
//!   `llvmorg-21.1.8`, `link()`: `if (config->outputType == MH_EXECUTE)
//!   config->entry = symtab->addUndefined(args.getLastArgValue(OPT_e, "_main"),
//!   ...)`).
//!
//! So the pass names `main` only in an image whose `LC_BUILD_VERSION` lists one
//! of those two linkers (tool `LD`, 3, or `LLD`, 4: `mach-o/loader.h`). Go's
//! linker writes `LC_BUILD_VERSION` with no tools and points `LC_MAIN` at the
//! runtime's `_rt0_arm64_darwin`, not at `main`, so a Go image is refused on
//! that and, should another linker have linked it, on its Go sections. The
//! image does not record `-e`, so an entry linked with `-e` is named `main` all
//! the same: that is this pass's limit.
//!
//! Two things are applied together, because they come from the same fact:
//!
//! - the **name** `main`, through the `entry_names` overlay the commit boundary
//!   already consults for the ELF `_INIT_<i>`/`_DT_INIT` names, with its own
//!   source, [`NameSource::LcMainConvention`];
//! - the **prototype** `int main(int argc, char **argv)`, parked by that name.
//!
//! The prototype is the Mach-O analog of what [`super::kuna_entrymainproto`]
//! recovers on a PE, and it exists for the same reason: kuna reads a callee's
//! parameters out of the callee's OWN body, so a `main` that ignores its
//! arguments never reads `rdi`/`rsi` and is declared `void(void)`. On a PE the
//! arguments are recoverable only by reading the in-image CRT startup's call
//! site, which is why that pass is a byte scan for a named-accessor cluster.
//! Mach-O needs none of that: the C runtime that calls `main` lives in
//! `libdyld.dylib`, outside the image, and the ABI it uses is fixed. The two
//! passes are deliberately typed differently for that reason — `entrymainproto`
//! reports the widths its call site establishes and refuses to assert the C
//! library's declaration (the same shape carries `wmain`'s `wchar_t **`),
//! whereas the `LC_MAIN` entry of an image these linkers built with their
//! default is the POSIX `main`, so the real `int` / `char **` spelling is the
//! honest one and lets a string literal render through `argv[i]`.
//!
//! `envp` is deliberately NOT declared. `dyld` does pass it (and a fourth
//! `apple` pointer), but a three- or four-parameter `main` is unconventional
//! enough that the extra unused slots cost more in noise than they buy, and a
//! `main` that really reads `envp` still shows the third argument register in
//! its body.
//!
//! ## What it refuses
//!
//! - a non-Mach-O image, and any Mach-O that is not `MH_EXECUTE` (a dylib or
//!   bundle carries no `LC_MAIN`);
//! - an `LC_UNIXTHREAD`-only image (the pre-10.8 entry shape) — that entry is
//!   the crt's `start`, not `main`, so nothing is claimed;
//! - an entry VMA outside every executable section;
//! - an entry that ALREADY carries a name: a function symbol, an import stub
//!   or an export (the import resolver registers the export trie). A
//!   non-stripped Mach-O names it `_main` from its own `.symtab` and that name
//!   wins, exactly as the commit boundary's idempotent
//!   `find_function_across_scopes` probe arranges;
//! - an image that already defines a symbol spelled `main`, so the by-name
//!   prototype park can never land on a different function;
//! - an image whose `LC_BUILD_VERSION` lists neither `LD` nor `LLD`, or lists
//!   no tool at all (Go's linker), and an image with no `LC_BUILD_VERSION`
//!   (one built for macOS 10.13 or earlier records `LC_VERSION_MIN_MACOSX`,
//!   which names no tool);
//! - an image with a Go marker: a `__gopclntab` or `__go_buildinfo` section.

use kuna_decomp::dtype::type_metatype;
use kuna_decomp::fspec::PrototypePieces;
use object::read::{Object, ObjectSymbol};

use crate::kuna_namesource::NameSource;
use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase};

use super::{executable_sections, existing_function_addrs, in_executable_section};

/// The name the linker's default entry licenses: `_main`, spelled without the
/// Mach-O `_` prefix on purpose: the prefix is the assembler's C-symbol
/// decoration, and `kuna functions` is asked for the C name.
const MAIN: &str = "main";

/// LLVM's linker in `LC_BUILD_VERSION` (`mach-o/loader.h`:
/// `#define TOOL_LLD 4`), which `object` does not name.
const TOOL_LLD: u32 = 4;

/// The sections only Go's toolchain writes: the runtime's function table and
/// its build information.
const GO_SECTIONS: [&str; 2] = ["__gopclntab", "__go_buildinfo"];

/// (kuna) The Mach-O `LC_MAIN` entry naming + prototype pass (`machomain`).
pub struct MachoMainPass;

impl AnalysisPass for MachoMainPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "machomain"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        let Some(vma) = entry_main_vma(ctx.file, ctx.bytes) else {
            return out;
        };
        // The name rides the `entry_names` overlay, which the commit consults for
        // VMAs in `entries`. The entry oracle already discovers this address on
        // every image that carries `LC_MAIN`, but emitting it here too keeps the
        // name from silently evaporating if that oracle is off or filters it.
        out.entries.push(vma);
        out.entry_names.push((vma, MAIN.to_string()));
        out.entry_name_sources.push((vma, MAIN.to_string(), NameSource::LcMainConvention));
        if let Some(pieces) = main_prototype(ctx) {
            out.prototypes.push(pieces);
        }
        out
    }
}

/// The VMA `LC_MAIN` names, once every refusal in the module header has been
/// applied. `None` means this pass contributes nothing and the commit is
/// byte-identical to before.
fn entry_main_vma(file: &object::File, bytes: &[u8]) -> Option<u64> {
    if file.format() != object::BinaryFormat::MachO {
        return None;
    }
    let vma = super::macho_entry::macho_main_entry_vma(bytes)?;
    if !in_executable_section(&executable_sections(file), vma) {
        return None;
    }
    // A named entry has a better name coming from whatever named it, and an image
    // that already spells a symbol `main` would make the by-name prototype park
    // ambiguous.
    if existing_function_addrs(file, bytes).binary_search(&vma).is_ok() {
        return None;
    }
    if file.symbols().chain(file.dynamic_symbols()).any(|s| s.name() == Ok(MAIN)) {
        return None;
    }
    // The entry is `main` only by the linker's default entry symbol, which the
    // image states only by naming the linker.
    let linkers = build_versions(file);
    let named_linker = linkers.iter().any(|tools| {
        tools.as_ref().is_some_and(|tools| tools.iter().any(|&tool| tool == object::macho::TOOL_LD || tool == TOOL_LLD))
    });
    if !named_linker || go_marker(file, &linkers) {
        return None;
    }
    Some(vma)
}

/// The tools each `LC_BUILD_VERSION` of a thin Mach-O lists, one entry per
/// command: `None` for a command whose tool list runs past it. Empty off
/// Mach-O and for an image with no such command.
fn build_versions(file: &object::File) -> Vec<Option<Vec<u32>>> {
    match file {
        object::File::MachO32(macho) => build_versions_of(macho),
        object::File::MachO64(macho) => build_versions_of(macho),
        _ => Vec::new(),
    }
}

fn build_versions_of<'data, Mach, R>(macho: &object::read::macho::MachOFile<'data, Mach, R>) -> Vec<Option<Vec<u32>>>
where
    Mach: object::read::macho::MachHeader,
    R: object::ReadRef<'data>,
{
    use object::Endian;
    let endian = macho.endian();
    let Ok(mut commands) = macho.macho_load_commands() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while let Ok(Some(command)) = commands.next() {
        if command.cmd() != object::macho::LC_BUILD_VERSION {
            continue;
        }
        let Ok(version) = command.data::<object::macho::BuildVersionCommand<Mach::Endian>>() else {
            out.push(None);
            continue;
        };
        // `ntools` (tool, version) word pairs follow the fixed part.
        let head = std::mem::size_of::<object::macho::BuildVersionCommand<Mach::Endian>>();
        let count = version.ntools.get(endian) as usize;
        let tools = command
            .raw_data()
            .get(head..)
            .and_then(|rest| rest.get(..count.checked_mul(8)?))
            .map(|rest| {
                rest.chunks_exact(8)
                    .map(|pair| endian.read_u32([pair[0], pair[1], pair[2], pair[3]]))
                    .collect()
            });
        out.push(tools);
    }
    out
}

/// Whether the image carries a Go marker: an `LC_BUILD_VERSION` that lists no
/// tool (Go's linker writes it so), or a section only Go writes.
fn go_marker(file: &object::File, linkers: &[Option<Vec<u32>>]) -> bool {
    use object::read::ObjectSection;
    linkers.iter().any(|tools| tools.as_ref().is_some_and(Vec::is_empty))
        || file.sections().any(|section| section.name().is_ok_and(|name| GO_SECTIONS.contains(&name)))
}

/// `int main(int argc, char **argv)` — the declaration `LC_MAIN` licenses.
fn main_prototype(ctx: &AnalysisCtx) -> Option<PrototypePieces> {
    let (_addr_size, word_size) = ctx.arch.data_org();
    let types = ctx.arch.types();
    let ptr = types.get_size_of_pointer();
    let int4 = types.get_base(4, type_metatype::TYPE_INT).ok()?;
    let ch = types.get_type_char(types.get_size_of_char()).ok()?;
    let charp = types.get_type_pointer(ptr, ch, word_size).ok()?;
    let charpp = types.get_type_pointer(ptr, charp, word_size).ok()?;
    Some(PrototypePieces {
        name: MAIN.to_string(),
        outtype: Some(std::rc::Rc::clone(&int4)),
        intypes: vec![int4, charpp],
        innames: vec!["argc".to_string(), "argv".to_string()],
        first_var_arg_slot: -1,
        output_storage: None,
        input_storage: Vec::new(),
        kuna_library_names: None,
        kuna_library_table: false,
        void_prototype_source: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
        std::fs::read(&path).unwrap_or_else(|_| panic!("read fixture {path}"))
    }

    fn claim(name: &str) -> Option<u64> {
        claim_bytes(name, &fixture(name))
    }

    fn claim_bytes(name: &str, bytes: &[u8]) -> Option<u64> {
        let file = object::File::parse(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        entry_main_vma(&file, bytes)
    }

    /// A file of `tests/fixtures/macho-lc-main` (its README holds each build).
    fn lc_main_fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/../../../tests/fixtures/macho-lc-main/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&path).unwrap_or_else(|_| panic!("read fixture {path}"))
    }

    /// The offset of the first tool word of `bytes`' one `LC_BUILD_VERSION`
    /// (a 64-bit little-endian Mach-O).
    fn first_tool_offset(bytes: &[u8]) -> usize {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let mut at = 32;
        for _ in 0..word(16) {
            if word(at) == object::macho::LC_BUILD_VERSION {
                assert_eq!(word(at + 20), 1, "one tool");
                return at + 24;
            }
            at += word(at + 4) as usize;
        }
        panic!("no LC_BUILD_VERSION");
    }

    /// The headline: a stripped Mach-O executable's `LC_MAIN` entry is claimed,
    /// at the address the load command states. LLVM's `ld64.lld` linked this
    /// image (`LC_BUILD_VERSION` tool `LLD`, 4).
    #[test]
    fn claims_the_lc_main_entry_of_a_stripped_executable() {
        let bytes = fixture("macho_stripped_main");
        let tool = first_tool_offset(&bytes);
        assert_eq!(bytes[tool..tool + 4], TOOL_LLD.to_le_bytes());
        assert_eq!(claim("macho_stripped_main"), Some(0x1000005b0));
    }

    /// Apple's `ld` (tool `LD`, 3) names its default entry `_main` too, so its
    /// stripped image's `LC_MAIN` entry is claimed.
    #[test]
    fn claims_the_entry_apple_ld_linked() {
        let bytes = lc_main_fixture("c-x86_64-stripped");
        let tool = first_tool_offset(&bytes);
        assert_eq!(bytes[tool..tool + 4], object::macho::TOOL_LD.to_le_bytes());
        assert_eq!(claim_bytes("c-x86_64-stripped", &bytes), Some(0x100000350));
    }

    /// The limit: an image linked with `-e _other` states `other` in `LC_MAIN`
    /// and records no `-e`, so its entry is claimed as `main` all the same.
    #[test]
    fn an_entry_linked_with_e_is_claimed_all_the_same() {
        let name = "c-x86_64-entry-other-stripped";
        assert_eq!(claim_bytes(name, &lc_main_fixture(name)), Some(0x100000340));
    }

    /// Go's linker points `LC_MAIN` at the runtime's `_rt0_arm64_darwin` and
    /// lists no tool: neither the stripped image nor its named twin is claimed.
    #[test]
    fn refuses_a_go_image() {
        for name in ["go-arm64-stripped", "go-arm64"] {
            let bytes = lc_main_fixture(name);
            assert_eq!(super::super::macho_entry::macho_main_entry_vma(&bytes), Some(0x10006eca0), "{name}");
            assert_eq!(claim_bytes(name, &bytes), None, "{name}");
        }
    }

    /// A linker that is neither Apple's nor LLVM's states no default entry: the
    /// Apple-linked image with its tool rewritten to `CLANG` (1) is refused, and
    /// so is one whose `LC_BUILD_VERSION` lists no tool.
    #[test]
    fn refuses_any_other_linker() {
        let mut bytes = lc_main_fixture("c-x86_64-stripped");
        let tool = first_tool_offset(&bytes);
        bytes[tool..tool + 4].copy_from_slice(&object::macho::TOOL_CLANG.to_le_bytes());
        assert_eq!(claim_bytes("tool CLANG", &bytes), None);
        let mut bytes = lc_main_fixture("c-x86_64-stripped");
        bytes[tool - 4..tool].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(claim_bytes("no tools", &bytes), None);
    }

    /// A Go section refuses the image whatever linked it: the Apple-linked
    /// image with its `__unwind_info` section renamed to each Go section.
    #[test]
    fn refuses_a_go_section_whatever_the_linker() {
        let bytes = lc_main_fixture("c-x86_64-stripped");
        let at = bytes.windows(16).position(|w| w == b"__unwind_info\0\0\0").expect("the section name");
        for go in GO_SECTIONS {
            let mut patched = bytes.clone();
            patched[at..at + 16].fill(0);
            patched[at..at + go.len()].copy_from_slice(go.as_bytes());
            assert_eq!(claim_bytes(go, &patched), None, "{go}");
        }
    }

    /// The guard that keeps this from overwriting better knowledge: the very same
    /// image with its symbol table intact names that address `_main` itself, and
    /// a named entry is left alone.
    #[test]
    fn defers_to_an_entry_that_already_carries_a_symbol() {
        assert_eq!(claim("macho_imports"), None, "the named twin must be refused");
        assert_eq!(claim("macho_imports_arm64"), None, "arch-independent refusal");
    }

    /// Structurally inert off Mach-O: an ELF executable and a PE both contribute
    /// nothing, which is why no ELF/PE parity assertion can move.
    #[test]
    fn contributes_nothing_off_mach_o() {
        assert_eq!(claim("cet_pie_x86_64"), None, "ELF");
        assert_eq!(claim("msvc_rtti_x64.exe"), None, "PE");
    }
}
