//! (kuna) `machomain` — name the Mach-O `LC_MAIN` entry routine `main` and
//! declare the `int main(int, char **, char **, char **)` that `dyld` calls as
//! far as its body reads the arguments or hands them on (P1 program prep).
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
//!   ...)`);
//! - Zig's own linker does too (`src/link/MachO.zig`): the `macho_cfstring` and
//!   `macho_gotdata` fixtures it linked name their `LC_MAIN` entry `_main`.
//!
//! So the pass names `main` in an image whose `LC_BUILD_VERSION` lists one of
//! those linkers (tool `LD`, 3, `LLD`, 4, or Zig's 5). An image built for macOS
//! 10.13 or earlier has no `LC_BUILD_VERSION`: Apple's `ld` and `ld64.lld`
//! (`lld/MachO/Writer.cpp`, `LCMinVersion`) write the older `LC_VERSION_MIN_*`
//! command there, which names no tool, and the pass takes that command for
//! theirs. Go's
//! linker writes `LC_BUILD_VERSION` with no tools and points `LC_MAIN` at the
//! runtime's `_rt0_arm64_darwin`, not at `main`, so a Go image is refused on
//! that and, should another linker have linked it, on its Go sections. The
//! image does not record `-e`, so an entry linked with `-e` is named `main` all
//! the same: that is this pass's limit. The scan must finish: a load command
//! that does not read, or an `LC_BUILD_VERSION` whose tool list runs past it,
//! leaves the entry unnamed, since a tool a later command states is unknown.
//!
//! Two things are applied together, because they come from the same fact:
//!
//! - the **name** `main`, through the `entry_names` overlay the commit boundary
//!   already consults for the ELF `_INIT_<i>`/`_DT_INIT` names, with its own
//!   source, [`NameSource::LcMainConvention`];
//! - the **declaration** `int main(int argc, char **argv, char **envp, char
//!   **apple)`, by the entry's address through `AnalysisOutput::main_decl_at`,
//!   which `elfmain` uses for a symbol-named `main` too. It is a convention, not
//!   a fact about this function, so it locks no input: the drive locks only the
//!   `int` return, and a parameter the function's own analysis recovers takes
//!   its runtime name and type only where the inputs the body reads are exactly
//!   the first runtime arguments ([`kuna_decomp::kuna_elfmaindecl`]). The `-e
//!   _other` image's entry, `other(int argc)`, is declared `int main(int argc)`.
//!   Where the inputs read are not the first ones (`argv` without `argc`), or a
//!   call takes an argument the body only leaves in its register, the drive
//!   locks the declaration through the last argument read or handed on instead
//!   ([`kuna_decomp::kuna_mainargs`]).
//!
//! The declaration is the Mach-O analog of what [`super::kuna_entrymainproto`]
//! states on a PE, applied differently on purpose. A PE's `main` is a function
//! a source names, so that pass's declaration is locked; the `LC_MAIN` entry is
//! `main` only by the linker's default, so this one locks no input at first. kuna
//! reads a callee's parameters out of the callee's OWN body, so a `main` that
//! neither reads its arguments nor hands them to a call declares none: a declared
//! parameter is a locked input the analysis hands to the next call though the
//! body never reads it. Where the drive does lock them, a call keeps such an
//! argument only if its callee may take it. The `LC_MAIN` entry of an image these linkers built
//! with their default is the POSIX `main`, so the runtime's `int` / `char **`
//! are the honest types for what the body reads, and let a string literal
//! render through `argv[i]`.
//!
//! `envp` and `apple` are declared because `dyld` passes them, and a `main` that
//! ignores them is declared without them. Left out, a `main` that reads one reads
//! more runtime arguments than the declaration has, and none is named (`int
//! main(int a0,long a1,char **a2)`).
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
//! - an image that already defines a symbol spelled `main`, so two functions
//!   are never named alike;
//! - an image whose `LC_BUILD_VERSION` lists none of the three linkers, or
//!   lists no tool at all (Go's linker), and an image with neither an
//!   `LC_BUILD_VERSION` nor an `LC_VERSION_MIN_*`;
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

/// Zig's linker there, which numbers itself after LLVM's.
const TOOL_ZIG: u32 = 5;

/// The commands an image built for an older system states its version in,
/// where a later one has `LC_BUILD_VERSION`.
const VERSION_MIN: [u32; 4] = [
    object::macho::LC_VERSION_MIN_MACOSX,
    object::macho::LC_VERSION_MIN_IPHONEOS,
    object::macho::LC_VERSION_MIN_TVOS,
    object::macho::LC_VERSION_MIN_WATCHOS,
];

/// The sections only Go's toolchain writes: the runtime's function table and
/// its build information.
const GO_SECTIONS: [&str; 2] = ["__gopclntab", "__go_buildinfo"];

/// (kuna) The Mach-O `LC_MAIN` entry naming + declaration pass (`machomain`).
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
            out.main_decl_at.push((vma, pieces));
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
    // A named entry has a better name coming from whatever named it, and in an
    // image that already spells a symbol `main` a second `main` would be ambiguous.
    if existing_function_addrs(file, bytes).binary_search(&vma).is_ok() {
        return None;
    }
    if file.symbols().chain(file.dynamic_symbols()).any(|s| s.name() == Ok(MAIN)) {
        return None;
    }
    // The entry is `main` only by the linker's default entry symbol, which the
    // image states only by its linker's own command, in a scan that finished.
    let linker = linker_commands(file)?;
    if !linker.defaults_to_main() || go_marker(file, &linker) {
        return None;
    }
    Some(vma)
}

/// What a thin Mach-O's version commands say of the linker that wrote it.
#[derive(Default)]
struct LinkerCommands {
    /// The tools each `LC_BUILD_VERSION` lists, one entry per command.
    build_tools: Vec<Vec<u32>>,
    /// Whether an `LC_VERSION_MIN_*` is there.
    version_min: bool,
}

impl LinkerCommands {
    /// Whether the linker is one whose default entry symbol is `_main`.
    fn defaults_to_main(&self) -> bool {
        if self.build_tools.is_empty() {
            return self.version_min;
        }
        self.build_tools.iter().flatten().any(|tool| [object::macho::TOOL_LD, TOOL_LLD, TOOL_ZIG].contains(tool))
    }
}

/// `file`'s [`LinkerCommands`], the tools read as `object`'s
/// [`object::macho::BuildToolVersion`] records. `None` when the scan does not
/// finish: a load command that does not read, or an `LC_BUILD_VERSION` whose
/// tool list runs past it. Empty off Mach-O.
fn linker_commands(file: &object::File) -> Option<LinkerCommands> {
    match file {
        object::File::MachO32(macho) => linker_commands_of(macho),
        object::File::MachO64(macho) => linker_commands_of(macho),
        _ => Some(LinkerCommands::default()),
    }
}

fn linker_commands_of<'data, Mach, R>(macho: &object::read::macho::MachOFile<'data, Mach, R>) -> Option<LinkerCommands>
where
    Mach: object::read::macho::MachHeader,
    R: object::ReadRef<'data>,
{
    let endian = macho.endian();
    let mut commands = macho.macho_load_commands().ok()?;
    let mut out = LinkerCommands::default();
    while let Some(command) = commands.next().ok()? {
        out.version_min |= VERSION_MIN.contains(&command.cmd());
        if command.cmd() != object::macho::LC_BUILD_VERSION {
            continue;
        }
        let version = command.data::<object::macho::BuildVersionCommand<Mach::Endian>>().ok()?;
        // `ntools` tool records follow the fixed part.
        let rest = command.raw_data().get(std::mem::size_of::<object::macho::BuildVersionCommand<Mach::Endian>>()..)?;
        let (tools, _) = object::pod::slice_from_bytes::<object::macho::BuildToolVersion<Mach::Endian>>(
            rest,
            version.ntools.get(endian) as usize,
        )
        .ok()?;
        out.build_tools.push(tools.iter().map(|tool| tool.tool.get(endian)).collect());
    }
    Some(out)
}

/// Whether the image carries a Go marker: an `LC_BUILD_VERSION` that lists no
/// tool (Go's linker writes it so), or a section only Go writes.
fn go_marker(file: &object::File, linker: &LinkerCommands) -> bool {
    use object::read::ObjectSection;
    linker.build_tools.iter().any(Vec::is_empty)
        || file.sections().any(|section| section.name().is_ok_and(|name| GO_SECTIONS.contains(&name)))
}

/// `int main(int argc, char **argv, char **envp, char **apple)`: what `dyld`
/// calls the entry with, which names and types only what the entry's body reads
/// or hands on.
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
        intypes: vec![int4, std::rc::Rc::clone(&charpp), std::rc::Rc::clone(&charpp), charpp],
        innames: ["argc", "argv", "envp", "apple"].map(str::to_string).to_vec(),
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

    /// Zig's linker (tool 5) takes `_main` for the default entry as well.
    #[test]
    fn claims_the_entry_zig_linked() {
        let zig = fixture("macho_cfstring");
        let tool = first_tool_offset(&zig);
        assert_eq!(zig[tool..tool + 4], TOOL_ZIG.to_le_bytes());
        let mut bytes = lc_main_fixture("c-x86_64-stripped");
        let tool = first_tool_offset(&bytes);
        bytes[tool..tool + 4].copy_from_slice(&TOOL_ZIG.to_le_bytes());
        assert_eq!(claim_bytes("tool ZIG", &bytes), Some(0x100000350));
    }

    /// An image built for macOS 10.13 or earlier states `LC_VERSION_MIN_MACOSX`
    /// and no `LC_BUILD_VERSION`, and its entry is claimed; one with neither
    /// command is refused, and so is one with a Go section.
    #[test]
    fn claims_the_entry_of_an_older_system_image() {
        let bytes = lc_main_fixture("c-x86_64-stripped");
        let command = first_tool_offset(&bytes) - 24;
        let restated = |cmd: u32| {
            let mut patched = bytes.clone();
            patched[command..command + 4].copy_from_slice(&cmd.to_le_bytes());
            patched
        };
        for cmd in VERSION_MIN {
            let mut patched = restated(cmd);
            assert_eq!(claim_bytes("version min", &patched), Some(0x100000350), "{cmd:#x}");
            let at = patched.windows(16).position(|w| w == b"__unwind_info\0\0\0").expect("the section name");
            patched[at..at + 16].copy_from_slice(b"__gopclntab\0\0\0\0\0");
            assert_eq!(claim_bytes("version min, Go", &patched), None, "{cmd:#x}");
        }
        assert_eq!(claim_bytes("neither command", &restated(object::macho::LC_SOURCE_VERSION)), None);
    }

    /// Only a scan that finishes licenses the name: the Apple-linked image is
    /// refused when its last load command, after its `LC_BUILD_VERSION`, does
    /// not read (its size set to 0), though `LC_MAIN` still states the entry,
    /// and when its `LC_BUILD_VERSION` counts more tool records than it holds.
    #[test]
    fn refuses_an_unfinished_linker_scan() {
        let name = "c-x86_64-stripped";
        let bytes = lc_main_fixture(name);
        let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let tool = first_tool_offset(&bytes);
        let mut last = 32;
        for _ in 1..word(&bytes, 16) {
            last += word(&bytes, last + 4) as usize;
        }
        assert!(last > tool, "the last load command follows LC_BUILD_VERSION");
        let mut broken = bytes.clone();
        broken[last + 4..last + 8].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(super::super::macho_entry::macho_main_entry_vma(&broken), Some(0x100000350), "LC_MAIN still reads");
        assert_eq!(claim_bytes("a command that does not read", &broken), None);
        let mut overlong = bytes.clone();
        overlong[tool - 4..tool].copy_from_slice(&64u32.to_le_bytes());
        assert_eq!(claim_bytes("a tool count past the command", &overlong), None);
        assert_eq!(claim_bytes(name, &bytes), Some(0x100000350), "the image itself is claimed");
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
