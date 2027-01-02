//! The default program-prep pass list + the driver entry point the bootstrap
//! boundary calls.
//!
//! [`default_passes`] is the registry of enabled analyses, in stage order. Each
//! pass's [`AnalysisPass::id`](crate::pass::AnalysisPass::id) is its gate name;
//! the passes here are **bound to the real-ELF bootstrap path only** (the XML
//! `<binaryimage>` datatest path never calls [`run_default_analyses`]), so the
//! 675/675 datatest parity oracle is structurally untouched regardless of what
//! is enabled — see the downstream-compatibility note in
//! `docs/missing-analyses.md`.

use kuna_decomp::architecture::Architecture;
use kuna_decomp::kuna_symbolnamechars::symbolnamechars_mode;
use kuna_sleigh::translate::Translate;
use object::Object;

use crate::loadimage_object::ObjectLoadImage;
use crate::pass::{run_analyses, AnalysisCtx, AnalysisOutput, AnalysisPass};
use crate::sourcelang::Compiler;

pub use kuna_decomp::kuna_loadoptions::{LOAD_OBJC_ENV, LOAD_STRINGS_ENV};

/// Whether the load runs pass `id`: the `objc` and `strings` passes can be
/// skipped by the load's options.
fn load_pass_enabled(id: &str) -> bool {
    use kuna_decomp::kuna_loadoptions::{env, scoped};
    match id {
        "objc" => scoped(|o| o.load_objc).unwrap_or_else(env::load_objc),
        "strings" => scoped(|o| o.load_strings).unwrap_or_else(env::load_strings),
        _ => true,
    }
}

/// The default program-prep passes, in stage order.
///
/// These run at load time over the parsed ELF and produce an additive
/// [`AnalysisOutput`] the console commits into the engine. Adding a new analysis
/// is: implement [`AnalysisPass`] in a module under `analyzers/`, then add it here.
///
/// This is the back-compat entry: it builds the pass list as if the source
/// language were [`Compiler::Unknown`] (no Rust widening) on a non-PE image (no
/// MSVC-RTTI pass). The real bootstrap path uses [`passes_for`] with the detected
/// compiler + the parsed object's format.
pub fn default_passes() -> Vec<Box<dyn AnalysisPass>> {
    // A non-PE/non-Mach-O format (`Elf`): the back-compat entry never carries the
    // PE-only `rtti` pass nor the Mach-O-only `objc` pass. It DOES carry the
    // ELF and Mach-O `itaniumrtti` pass, which is default-off at the commit boundary, so
    // the committed facts are still byte-identical to before that pass.
    passes_for(Compiler::Unknown, object::BinaryFormat::Elf)
}

/// Build the program-prep pass list for a detected source-language [`Compiler`] and
/// the parsed object's `format`. This is the kuna analog of Ghidra's
/// source-language-gated AND loader-format-gated analyzer selection
/// (`SourceLanguageAnalyzer` records the IDs; `RttiAnalyzer.canAnalyze` gates on a
/// PE/Microsoft program). The gates here are:
/// - the no-return list widening (`noReturnFunctionConstraints.xml`'s
///   per-`<compiler>` arms: the `rustc` arm adds the Rust list, the `golang` arm
///   adds the Go list, plus the Go-only `gopclntab` pass),
/// - the MSVC RTTI / vftable pass (`rtti`), registered ONLY on a PE image (the
///   Microsoft C++ ABI is a PE concern — `BinaryFormat::Pe`), so a non-PE binary's
///   pass set is byte-identical to before this pass existed, and
/// - the Objective-C method-name pass (`objc`), registered ONLY on a Mach-O image
///   (the Objective-C runtime metadata is a Mach-O concern — `BinaryFormat::MachO`),
///   so a non-Mach-O binary's pass set is byte-identical to before this pass existed,
///   and
/// - the Itanium RTTI / vtable pass (`itaniumrtti`), registered ONLY on an ELF or
///   Mach-O image (the GCC/Clang C++ ABI), so a PE binary's pass set is
///   byte-identical to before this pass existed.
pub fn passes_for(compiler: Compiler, format: object::BinaryFormat) -> Vec<Box<dyn AnalysisPass>> {
    let mut passes: Vec<Box<dyn AnalysisPass>> = vec![
        // S1 loader: known no-return functions (exit/abort/…). Mirrors Ghidra's
        // default-on `NoReturnFunctionAnalyzer`. For a Rust binary, also match the
        // Rust wildcard list (panic/handle_alloc_error/rust_begin_unwind/…); for a
        // Go binary, also match the Golang list (runtime.gopanic/throw/goexit/…).
        // `for_compiler` selects the matching `<compiler>` arm
        // (noReturnFunctionConstraints.xml), base ELF list only otherwise.
        Box::new(crate::loader::noreturn::NoReturnKnownPass::for_compiler(compiler)),
        // S1 strings (StringLiteralPass): NUL-terminated ASCII string-literal
        // detection. Uses a 4-character ASCII minimum while retaining Ghidra's
        // length-5 minimum for the UTF-16 arm. Both require a NUL end and plant a
        // typelocked `char[N]` data symbol (`s_<addr>`)
        // at each detected `.rodata` string. ENABLED by default since the printer
        // change (the readonly-char-array literal route in
        // `p9_emit/printc.rs::op_ptrsub_ir`): a pointer to a readonly char-printable
        // array symbol now renders as the string LITERAL (Ghidra behavior), so the
        // data symbol and the literal coexist instead of the symbol name shadowing
        // it. See docs/history/analysis-port-log.md (the strings/printer increment).
        Box::new(crate::strings::StringLiteralPass::default()),
        // S1 library prototypes: seed common libc signatures (puts(char*), …) so
        // call arguments get typed. Mirrors Ghidra's `ApplyDataArchiveAnalyzer`.
        // THIS is what renders string literals in kuna: typing a call argument
        // `char *` lets the printer's pointer-char-constant path read the readonly
        // bytes via the StringManager and emit `puts("Username: ")`.
        Box::new(crate::protos::LibProtoPass),
        // S1 measured libc signature extension (`libcsigs`): the remaining ~200 libc
        // prototypes the 27-entry base table does not carry, ranked out of the frozen
        // decbench C corpus and reduced from the platform headers. Applied only to
        // names the image IMPORTS (see the module docs — a defined `error` is the
        // image's own function). Registered always.
        Box::new(crate::protos::kuna_libcsigs::LibcSigsPass),
        // S1 libgcc DI-mode contracts (`libgccsigs`): `long long __divdi3(long long,
        // long long)` on SPARC32 BE ELF. Registered always; the COMMIT is gated by
        // `--option libgccsigs on|off` (default off) via `analysis_pass_enabled`.
        Box::new(crate::protos::kuna_libgcc::LibgccSigsPass),
        // S1 built-in Win32 API signatures (`win32sigs`): the Windows half of the
        // `.gdt` stand-in, which nothing in the tree carried. PE/COFF only, and
        // keyed by ENTRY ADDRESS rather than by name -- a PE import is TWO
        // FunctionSymbols (the IAT slot and the `FF 25` thunk veneer) and the
        // global by-name query answers with the slot, which is not the address a
        // direct `call` resolves to. Registered always.
        Box::new(crate::protos::kuna_win32sigs::Win32SigsPass),
        // S1 entry discovery: find function entry points for stripped targets —
        // ELF e_entry, DT_INIT/DT_FINI + INIT_ARRAY/FINI_ARRAY pointer tables,
        // `.eh_frame` FDE pcBegin starts, the x86-64 `_start`→`main` libc-start
        // idiom, and conservative prologue byte patterns. Fuses Ghidra's
        // EntryPointAnalyzer/ExternalEntryFunctionAnalyzer/FunctionStartAnalyzer
        // + the GccExceptionAnalyzer `.eh_frame` FDE oracle into one additive pass
        // (the commit boundary's `out.entries` arm names + adds each discovered VMA,
        // idempotent against the funcsym stream). After LibProtoPass so prototypes
        // are seeded first. Always-on, like noreturn/libproto.
        Box::new(crate::entry::EntryDiscoveryPass),
        // S1 `.eh_frame` LSDA landing-pad discovery (`eh_frame_full`): the
        // GccExceptionAnalyzer full `.gcc_except_table` markup. For each FDE, follow
        // the CIE `L` augmentation to its LSDA pointer in `.gcc_except_table`,
        // decode the call-site table, and emit each exception-handler landing pad
        // (catch/cleanup block, reached only by the unwinder) as a discovered
        // function entry — net-new code targets `EntryDiscoveryPass`'s FDE-pcBegin /
        // prologue / libc-start oracles never see (a landing pad sits mid-function).
        // Registered always (the facts are computed + stashed at load), but the
        // commit is GATED by `--option eh_frame_full on` (default-OFF,
        // output-changing: it ADDS entries) via `engine.rs::analysis_pass_enabled`.
        // A default run therefore commits nothing here and the discovery set is
        // byte-identical to the FDE-pcBegin-only behavior. After EntryDiscoveryPass
        // (this is the deeper `.eh_frame` markup). The DW_CFA_* call-frame
        // instructions are NOT recovered — kuna's S5/S7 frame analysis already
        // recovers the stack frame from the code, so CFI is inherited, not rebuilt.
        Box::new(crate::entry::EhFrameLsdaPass),
        // (kuna `unwindstarts`) S1 Mach-O `__unwind_info` function-start discovery:
        // the linker-built second-level pages of `__TEXT,__unwind_info` list every
        // function the unwinder can describe, by start offset. The section survives
        // the `strip` that drops `LC_FUNCTION_STARTS`, so on a stripped App-Store app
        // whose only starts are `LC_MAIN`/exports it recovers the whole `__text`.
        // Registered always (the facts are cheap and stashed at load), COMMIT gated
        // by `--option unwindstarts on|off` (default-OFF, output-changing: it ADDS
        // entries) via `engine.rs::analysis_pass_enabled`, so a default run is
        // byte-identical and an image carrying `LC_FUNCTION_STARTS` gains nothing
        // (unwind starts are a strict subset there). After EntryDiscoveryPass.
        Box::new(crate::entry::kuna_unwindinfo::UnwindInfoStartsPass),
        // (kuna `entrymainproto`) S1 the declarations Windows and its C runtimes
        // state for `main`, `wmain`, `WinMain`, `wWinMain` and `DllMain`. Emitted by
        // name on every GUI or console PE; the commit applies each to the function
        // that carries the name, whichever source named it.
        Box::new(crate::entry::kuna_entrymainproto::EntryMainProtoPass),
        // (kuna `machomain`) S1 Mach-O `LC_MAIN` entry naming + prototype:
        // `LC_MAIN`'s `entryoff` is the linker's entry symbol, which Apple's `ld`,
        // LLVM's `ld64.lld` and Zig's default to `_main`. Where the image's version
        // command is one of theirs and no Go marker is present, the pass
        // names that routine `main` and declares it `int main(int, char **, ...)` as
        // far as its body reads or hands on the arguments, so a stripped Mach-O
        // stops reporting its program entry as one more `sub_<addr>` in an
        // inventory of them. The image does not record `-e`, so an entry
        // linked with it is named `main` all the same (the module doc's limit).
        // Registered always (the pass self-gates on a Mach-O `MH_EXECUTE` carrying
        // `LC_MAIN` whose entry is unnamed and whose linker is one of those, so it
        // emits nothing anywhere else). After EntryDiscoveryPass, whose commit
        // consults the `entry_names` overlay this pass writes and installs the
        // function the prototype is parked on.
        Box::new(crate::entry::kuna_machomain::MachoMainPass),
        // (kuna `armlibcmain`) S1 non-PIE ARM `_start`->`main`: the arm of entry
        // oracle 4 that reads the value crt1 hands `__libc_start_main` out of the
        // image (a literal-pool word, or a statically filled `.got` slot) instead
        // of out of the `R_ARM_RELATIVE` table a non-PIE executable does not
        // carry, so a stripped ARM binary stops attributing its whole body to
        // whichever entry precedes it. Registered always (the pass self-gates on a
        // 32-bit ARM ELF with an A32 `_start` and a PLT stub named
        // `__libc_start_main`, so it emits nothing anywhere else). After
        // EntryDiscoveryPass, whose commit consults the `entry_names`
        // overlay this pass writes.
        Box::new(crate::entry::kuna_armlibcmain::ArmLibcMainPass),
        // (kuna `elfmain`) S1 ELF libc-start `main` naming + prototype: entry
        // oracle 4 already decodes the value crt1 hands `__libc_start_main`, but
        // address-only, so a stripped ELF reports its own starting point as one
        // more `sub_<addr>` with whatever prototype reading its body alone
        // produces. This pass applies the two things the C runtime's contract
        // states about that address -- the name `main` and the declaration
        // `int main(int argc, char **argv, char **envp)`. Registered always
        // (the pass self-gates on an ELF that names `__libc_start_main` whose
        // recovered `main` is unnamed, so it emits nothing anywhere else),
        // COMMIT gated by `--option elfmain on|off` via
        // `engine.rs::analysis_pass_enabled`. After
        // ArmLibcMainPass, whose entry + name it parks the prototype on for the
        // non-PIE ARM32 shape oracle 4 cannot see.
        Box::new(crate::entry::kuna_elfmain::ElfMainPass),
        // S1 widened ARM Cortex-M vector-table discovery (`cortexmvectors`): the
        // reset/exception handler seeds and the whole-image Thumb region paint of a
        // hardware vector table the always-on oracle 6 signature rejects (an A-only
        // .isr_vector in a read-only PT_LOAD, a CCM/TCM stack word, or a reset word
        // that is not `e_entry`). Registered always (the facts are computed +
        // stashed at load), COMMIT gated by `--option cortexmvectors on`
        // (default-OFF, output-changing: it ADDS entries) via
        // `engine.rs::analysis_pass_enabled`. Emits nothing when the shipped
        // signature already matched, on a non-ARM object, or when no widened table
        // is present. After EntryDiscoveryPass (it is the widened arm of its
        // oracle 6).
        Box::new(crate::entry::kuna_cortexmvectors::CortexMVectorsPass),
        // S1 `.eh_frame` FDE-interior entry suppression (`fdeinterior`): report the
        // FDE bodies that describe exactly one function, so the commit boundary can
        // reject a discovered entry that lands in the MIDDLE of one. kuna's function
        // symbols carry no extent, so every discovery oracle is free to start a
        // `sub_<addr>` inside a body it cannot see — `eh_frame_full`'s landing pads,
        // `aif`'s gap starts and the prologue patterns all do it on ordinary C++
        // output. Registered always (the facts are computed + stashed at load).
        // PPC32 ELF symbol bounds inform only the PC-read check. LAST of the entry passes: it
        // constrains what the others emit, and the suppression is applied to the
        // fully merged entry set (the deferred Listing consumers included).
        Box::new(crate::entry::kuna_fdeinterior::FdeInteriorPass),
        // S1 `.pdata` RUNTIME_FUNCTION-interior entry suppression
        // (`pdatainterior`): the PE half of `fdeinterior`, reporting on the same
        // `fde_bodies` channel. An x64 PE's exception directory records
        // `[BeginAddress, EndAddress)` per function, which is the extent kuna's
        // extent-free `FunctionSymbol` never carried, so an entry strictly inside
        // one is a point inside a function rather than a function. Inert on ELF, on
        // ARM/ARM64 PE (whose 8-byte records carry no `EndAddress`) and on any
        // image with no exception directory.
        Box::new(crate::entry::kuna_pdatainterior::PdataInteriorPass),
        // NB: the full byte-pattern function-start pass (`funcstart_patterns`) is
        // NOT registered here. It is a DEFERRED pass, run at the commit point by
        // [`run_deferred_entry_passes`] where its (default-OFF) gate is finally in
        // effect, rather than swept at load on every binary and discarded. See
        // `entry::FuncStartPatternPass`. The multi-entry `.cold` fragment pass
        // (`coldentry`) is deferred the same way, because it decodes through the
        // engine `Translate`, which has no program image until the commit point.
        // S1 ARM/Thumb decode-mode markers: paint the SLEIGH `TMode` context
        // variable from ARM mapping symbols (`$t`/`$a`) + the STT_FUNC odd-address
        // (LSB=1 ⇒ Thumb) convention, so Thumb code decodes as Thumb. The kuna
        // analog of ARM's `ARM_ElfExtension.evaluateElfSymbol` + the later
        // `ArmSymbolAnalyzer`. ARM-only: the pass returns an empty output on every
        // other language (its `canAnalyze == processor==ARM` gate), and the
        // commit boundary additionally swallows a "TMode not registered" error, so
        // this is a strict no-op for every non-ARM binary (the parity gates are
        // structurally untouched). Always-on, like noreturn/libproto/entry.
        Box::new(crate::loader::arm_markers::ArmMarkerPass),
        // (kuna `armfuncmode`) `TMode=0` at each even function symbol of an ARM
        // image without mapping symbols, so a Thumb paint stops at the next A32
        // function.
        Box::new(crate::loader::kuna_armfuncmode::ArmFuncModePass),
        // S1 MIPS `$gp` recovery: seed `t9 = func_entry` as a tracked register
        // value at each MIPS function entry (the PIC `jalr t9` ABI convention), so
        // a PIC prologue's `addu gp,gp,t9` folds to the real `$gp` and
        // `$gp`-relative GOT/`.sdata` loads resolve. The kuna analog of Ghidra's
        // `MipsAddressAnalyzer` (the `assumeT9EntryAddress` default-on path). Unlike
        // ARM markers this is a register-VALUE seed (TrackedSet/TrackedContext), not
        // a decode-mode context bit. MIPS-only: the pass returns an empty output on
        // every other language (its `canAnalyze == processor==MIPS` gate), and the
        // commit boundary additionally swallows a "t9 not found" error, so this is a
        // strict no-op for every non-MIPS binary (the parity gates are structurally
        // untouched). Always-on, like noreturn/libproto/entry/arm_markers.
        Box::new(crate::loader::mips_markers::MipsMarkerPass),
        // S1 MIPS16 ISA_MODE decode-mode markers: paint the SLEIGH `ISA_MODE`
        // context variable at each MIPS16e/microMIPS function entry (marked by the
        // STT_FUNC LSB-set address OR `st_other & 0xf0` = STO_MIPS_MIPS16/MICROMIPS)
        // so the body decodes in the alternate ISA instead of being misdecoded as
        // MIPS32. The exact MIPS analog of ARM's `$t`/STT_FUNC-LSB → `TMode`
        // painting (arm_markers) — a decode-mode context BIT, not a register value
        // like `mips_gp`'s `t9`. The kuna analog of Ghidra's
        // `MIPS_ElfExtension.applyIsaMode`. MIPS-only: the pass returns an empty
        // output on every other language (its `processor==MIPS` gate), and the
        // commit boundary additionally swallows an "ISA_MODE not registered" error
        // (the same context-paint arm the ARM `TMode` paints use), so this is a
        // strict no-op for every non-MIPS binary (the parity gates are structurally
        // untouched). Always-on, like arm_markers/mips_gp.
        Box::new(crate::loader::mips_markers::MipsIsaModePass),
        // PPC32 ELF relocation metadata; self-gated like the register passes.
        Box::new(crate::loader::kuna_ppc32_imports::PicSlotsPass),
        // PPC64 ELFv2 `r12 = entry` at global entries; self-gated like mips_gp.
        Box::new(crate::loader::kuna_ppc64r12::Ppc64GlobalEntryPass),
        // S1 DWARF: recover function/global names and TYPED function signatures
        // from `.debug_*` sections (the kuna analog of Ghidra's `DWARFAnalyzer`).
        // Registered AFTER LibProtoPass so for any name both emit, the DWARF
        // (real source) prototype wins (last-write in set_function_prototype_pieces).
        // Skips cleanly on a non-DWARF binary. Subtask-3 (DW_OP_fbreg stack-local
        // ScopeLocal map) is a deferred engine change — see dwarf docs.
        // S1 demangled C++ signatures (`cppsig`): read the class type for `this`
        // and the declared parameter types straight off a mangled symbol (the kuna
        // analog of Ghidra's `DemangledFunction.applyTo` / the GNU demangler's
        // "Apply Function Signatures"). Registered BEFORE `DwarfPass` so that
        // wherever both reach a function the DWARF (ground truth) prototype
        // overwrites the demangled (declaration) one — the two are complementary,
        // DWARF on an unstripped binary and the mangled symbol on a stripped one.
        // Registered always (the facts are computed + stashed at load, in two
        // certainty tiers), the COMMIT gated by `--option cppsig proven|inferred`
        // via `engine.rs::analysis_pass_enabled` + `commit_analysis_output`.
        Box::new(crate::demangle::kuna_cppsig::CppSigPass),
        Box::new(crate::dwarf::DwarfPass),
        // S1 named libc/POSIX aggregate types (`libctypes`): the signatures
        // `LibProtoPass`/`LibcSigsPass` carry, with their aggregate slots spelled
        // by name (`FILE *`, `stat *`, `DIR *`, `option *`) instead of the
        // width-stable `void *`, plus the stdio names neither table carries
        // (`__uflow` and friends). Merged after those two, so its prototypes are
        // committed last and win for every name it restates.
        //
        // Registered after `DwarfPass` ON PURPOSE, and this is load-bearing: the
        // pass INTERNS a named shell per aggregate as it builds the signatures,
        // and a `Rc<Datatype>` pointee is captured by value. `TypeFactory`
        // completion re-keys a struct into a NEW `Rc` (`set_fields_struct`), so a
        // pointer minted against an empty shell keeps pointing at the empty shell
        // even after DWARF completes the same name. Running second, the pass sees
        // the platform's real `struct stat` already interned and points at THAT
        // (`kuna_libctypes::named_aggregate`); the names DWARF did not define it
        // mints itself. The order also keeps the prototype precedence right — a
        // DWARF-defined function outranks a table entry.
        //
        // The pass SELF-GATES on the `libctypes` env bridge rather than on the
        // commit boundary, because with the gate off not one of those shells may
        // exist, interned or not.
        Box::new(crate::protos::kuna_libctypes::LibcTypesPass),
        // S1 Windows API declarations (`wintypes`): the SDK's prototypes,
        // typedefs and records for a PE's imports. After `Win32SigsPass`, whose
        // signature it replaces at each address, and after the debug-info
        // passes, whose records it uses in place of its own. Gates itself on the
        // load-time setting like `LibcTypesPass`: off builds no type.
        Box::new(crate::protos::kuna_wintypes::WinTypesPass),
        // S1 DWARF source lines: parse `.debug_line` and surface each
        // instruction's `file:line` as a `Comment::user2` on the decompiled
        // output (the kuna analog of Ghidra's `DWARFLineInfoCommentScript`).
        // Default-OFF (`--option dwarf_lines on`): it CHANGES the output (adds
        // comment lines), so unlike the names/types `dwarf` pass it is opt-in.
        // Registered after `DwarfPass` (it reuses the same `.debug_*` sections).
        Box::new(crate::dwarf::DwarfLinesPass),
        // S1 call-fixups: tag each function whose name matches a cspec call-fixup
        // `<target>` (e.g. the `-pg` `mcount`/`__fentry__` profiling stubs) so the
        // engine replaces the CALL with the fixup body. The kuna analog of Ghidra's
        // default-on `CallFixupAnalyzer` (the install half; the flow-repair half is
        // engine-internal at this tier — see callfixup docs). After LibProtoPass
        // (the fixup tags the *callee* function, independent of prototype seeding).
        // Always-on, like noreturn/libproto/entry.
        Box::new(crate::callfixup::CallFixupPass),
        // (kuna `kernelbug`) A Linux kernel image's `__bug_table`; inert elsewhere.
        Box::new(crate::kernelbug::KernelBugPass),
        // (kuna `blobs`) Embedded images and archives, committed unless `blobs off`.
        Box::new(crate::blobs::BlobPass),
        // (kuna `thunkentry`) An MSVC incremental-link table's stubs and targets.
        Box::new(crate::listing::kuna_thunkentry::IncrementalLinkPass),
        // (kuna) The MSVC x87 one-operand intrinsics take ST0 and return in ST0.
        Box::new(crate::protos::kuna_x87intrinsics::X87IntrinsicPass),

        // S1 address tables (AddrTablePass) is implemented + tested but **disabled
        // by default**, matching Ghidra's `AddressTableAnalyzer.setDefaultEnablement(false)`.
        // It scans .rodata/.data for a run of consecutive pointer-width values that
        // all land inside an executable section (an absolute address/jump table) and
        // emits Data symbols + a readonly range. It is OFF because (a) Ghidra ships
        // it off (parity); (b) a pointer-run scanner over-accepts — any coincidental
        // run of in-range aligned values reads as a "table" (real false-positive
        // risk), and the relocation guard that defends it is weak on non-PIE EXEC
        // (absolute .text pointers carry no relocation). NOTE this is NOT switch
        // recovery (that is the INHERITED S2 engine machinery, p2_lift/jumptable.rs)
        // and NOT the roadmap-#9 post-typing refinement (that is an engine S2 feedback
        // change behind the Override::queryMultistageJumptable hook) — it is only the
        // application-layer absolute-pointer-table discovery. See docs/history/analysis-port-log.md.
        // Box::new(crate::addrtable::AddrTablePass { min_run: 2 }),

        // S1 scalar/operand reference markup (OperandRefsPass) is implemented +
        // tested but **gated off by default** AND runs DEFERRED (not in this
        // load-time list) — the kuna analog of Ghidra's `ScalarOperandAnalyzer` /
        // `ElfScalarOperandAnalyzer`. Like the Listing/xref tier (PR6), it must run
        // at the deferred commit point (`read symbols`) rather than at load: it
        // linear-decodes the executable sections via the engine `Translate`, and the
        // program loadimage is only attached to the engine's `Sleigh` AFTER this
        // load-time pass list runs (`set_loader` in `bootstrap_from_object`), so a
        // load-time decode finds no bytes. It is therefore driven from
        // [`run_operand_refs`] in `commit_pending_analysis`, gated on
        // `analysis_operand_refs` (`--option operand_refs on`). OFF by default
        // because (a) Ghidra ships the producing analyzer `setDefaultEnablement` =
        // `!isElf` (disabled for every ELF) and the ELF subclass only *removes* bad
        // `.got`/`.plt` refs kuna never creates; (b) its one useful product (a
        // `.rodata` string typed as `char*`) is already delivered by the always-on
        // `strings` + libproto/S5 typing for the common case; (c) a per-instruction
        // immediate scan over-accepts. See docs/history/analysis-port-buildplan.md §1.2.

        // `AggressiveInstructionFinderAnalyzer` (AIF) is NOT a pure-`ctx` pass here:
        // it is a *Listing/xref consumer* (`aif`, the sound substitute the
        // buildplan §1.3 prescribed, gated off-by-default like upstream's
        // `setDefaultEnablement(false)`). It speculatively decodes the undefined gaps
        // the Listing left, which needs the live SLEIGH decoder, so it is driven by
        // `aif::run_aif` inside `run_listing_consumers` (below), not from this
        // load-time pure-ctx list. The `AggressiveInstructionFinderPass` `AnalysisPass`
        // impl exists only for the `aif` gate identity (its `run` is a no-op). See
        // `aif/mod.rs` + docs/history/analysis-port-log.md.
    ];

    // (kuna, NOVEL) S1 Itanium (GCC/Clang) RTTI + vtable recovery
    // (ItaniumRttiPass): on an ELF, discover every `_ZTI…` typeinfo object from the
    // dynamic relocations that name a `__cxxabiv1` typeinfo vtable (the anchor that
    // survives `strip --strip-all` on a shared object), demangle each `_ZTS…` type
    // name, read the inheritance graph, and walk the `_ZTV…` sub-vtables the
    // typeinfo objects are pointed at from — emitting `<C>::typeinfo` /
    // `<C>::typeinfo_name` / `<C>::vtable` / `<C>::vtable_for_<Base>` labels and one
    // `<C>::vfunc_<i>` function symbol per virtual slot. Ghidra has NO Itanium RTTI
    // analyzer (its `RttiAnalyzer` is MSVC-only and its GCC class recovery is
    // script-tier), so this is a kuna capability rather than a port. ELF and
    // Mach-O (fixup slots resolved first); every other target's pass set is
    // byte-identical (the pass ALSO self-gates in `run`). DEFAULT-OFF: its
    // facts are computed at load but committed only when `--option itaniumrtti on`
    // (`engine.rs::analysis_pass_enabled` reads `arch.analysis_itaniumrtti`, default
    // false), so a default run is byte-identical.
    if matches!(format, object::BinaryFormat::Elf | object::BinaryFormat::MachO) {
        passes.push(Box::new(crate::rtti::kuna_itaniumrtti::ItaniumRttiPass));
    }

    // S1 ELF GOT data imports (ElfGotImportPass): name each undefined-symbol
    // `GLOB_DAT` slot for its import and paint it `externref`, the ELF analog of a
    // Mach-O `__got` slot, so `importdata` renders a read through it as the import.
    // Committed only when `importdata` is on.
    if format == object::BinaryFormat::Elf {
        passes.push(Box::new(crate::loader::kuna_elfgotimports::ElfGotImportPass));
    }

    // S1 Mach-O data-import slots (MachODataImportPass): name each symbol-pointer
    // slot holding a data import (type metadata, a witness table, a class object)
    // for its import and paint it `externref`, so `importdata` renders a read
    // through it as the import. Committed only when `importdata` is on.
    if format == object::BinaryFormat::MachO {
        passes.push(Box::new(crate::loader::kuna_machodataslots::MachODataImportPass));
    }

    // S1 Go pclntab function-name recovery (GoPclntabPass): when the binary is Go
    // (`detect_compiler == Go`, via `.go.buildinfo`/`.note.go.buildid` — the same
    // gate the Go no-return list uses), parse the embedded `pclntab` and emit a
    // `SymFact { kind: Function }` per Go function, so `main.main`/`runtime.*`/
    // package functions render NAMED instead of `sub_<addr>`. The kuna analog of
    // Ghidra's `GolangSymbolAnalyzer` (name-recovery half). Go-only: registered
    // ONLY for `Compiler::Go`, so every non-Go binary's pass set is byte-identical
    // to before (the no-op is structural, not a runtime check). The existing
    // symbol commit arm installs the facts idempotently (a real `.symtab` name still wins, so only a *stripped*
    // Go binary's `sub_<addr>` functions take the recovered name).
    if compiler.is_golang() {
        // (kuna `fatstr`) The Go arm of the string-record pass: the same
        // (ptr, len) record shape rustc emits, with the slots widened to the
        // Go data image (.data/.noptrdata). FIRST in the Go block so
        // `gopclntab` keeps its appended-last contract. Committed under the
        // same `fatstr` mode gate as the rustc arm.
        passes.push(Box::new(crate::strings::kuna_strrecords::StrRecordPass::go()));
        // (kuna `gonoreturn`) BEFORE `gopclntab`, preserving that pass's
        // appended-last contract: apply the vendored Go no-return list to the
        // pclntab's own function list, so a STRIPPED Go binary (no .symtab for
        // `noreturn_known` to scan) still gets its runtime.panic*/throw/goexit
        // facts. Go-only: a structural no-op on every other binary.
        passes.push(Box::new(crate::pclntab::kuna_gonoreturn::GoNoReturnPass));
        // (kuna `gotypes`) The runtime-type harvest — BEFORE `gopclntab`,
        // preserving that pass's appended-last contract.
        passes.push(Box::new(crate::gotypes::GoTypesPass));
        passes.push(Box::new(crate::pclntab::GoPclntabPass));
    }
    // (kuna `fatstr`) Rust-only: length-bounded string facts from static
    // `(ptr, len)` records (`strings::kuna_strrecords`), the analysis-side half
    // of the fatstr option. Registered ONLY for `Compiler::Rustc`, so every
    // non-Rust binary's pass set is byte-identical to before; committed under
    // the `fatstr` mode gate (`Architecture::fat_str`), so `--option fatstr
    // off` drops the facts at the read-symbols boundary.
    if compiler.is_rust() {
        passes.push(Box::new(crate::strings::kuna_strrecords::StrRecordPass::rust()));
        // (kuna `panicloc`) The panic `Location` records, typed and named.
        passes.push(Box::new(crate::strings::kuna_panicloc::PanicLocationPass));
    }

    // S1 PE/Mach-O import-slot call binding (PeImportCallPass): paint
    // `Varnode::externref` over PE IAT slots and typed Mach-O lazy/non-lazy
    // symbol-pointer entries so `ActionDeindirect` resolves `call [slot]` to the
    // FunctionSymbol already registered at that VA. The Win32 no-return API list
    // remains strictly PE/COFF.
    if matches!(
        format,
        object::BinaryFormat::Pe | object::BinaryFormat::Coff | object::BinaryFormat::MachO
    ) {
        passes.push(Box::new(crate::loader::kuna_peimportcall::PeImportCallPass));
    }

    // S1 arm64e `__auth_ptr` call binding (AuthPtrCallPass): name each chained
    // bind slot of `__auth_ptr` after its import and paint it `externref`, the
    // `peimportcall` facts for the one Mach-O import table the indirect-symbol
    // walk does not cover.
    if format == object::BinaryFormat::MachO {
        passes.push(Box::new(crate::loader::kuna_authptrcall::AuthPtrCallPass));
    }

    // S1 stripped-stub naming (StubBindsPass): a `__stubs` entry whose
    // indirect-symbol entry is `LOCAL|ABS` is named after the chained bind on
    // the slot it jumps through. Committed only when `stubbinds` is on.
    if format == object::BinaryFormat::MachO {
        passes.push(Box::new(crate::loader::kuna_stubbinds::StubBindsPass));
    }

    // S1 MSVC RTTI / vftable recovery (RttiPass): on a Windows PE, parse the
    // CompleteObjectLocator → RTTI3/2/1 → RTTI0 graph in `.rdata`/`.data`, demangle
    // each `.?A…@@` class name, and emit `<Class>::vftable` / `<Class>::RTTI_*`
    // labels + the recovered class names (`Box`/`Shape`). The kuna analog of
    // Ghidra's `RttiAnalyzer` (a Microsoft-PE analyzer). PE-only: registered ONLY
    // for `BinaryFormat::Pe`, so every non-PE binary's pass set is byte-identical to
    // before (the no-op is structural, not a runtime check — and the pass ALSO
    // self-gates on PE in `run`). DEFAULT-OFF: its facts are computed at load but
    // committed only when `--option rtti on` (`engine.rs::analysis_pass_enabled`
    // reads `arch.analysis_rtti`, default false), so a default run is byte-identical
    // and bound to the real-PE path (the XML datatest oracle is untouched).
    if format == object::BinaryFormat::Pe {
        passes.push(Box::new(crate::rtti::RttiPass));
    }


    // S1 Mach-O Core Foundation constant strings (CFStringPass): when the binary
    // is a Mach-O, read each `__cfstring` entry's resolved char pointer and emit
    // the string so a `CFSTR("...")` reference renders the literal instead of
    // `dat_<addr>`. Registered ONLY for a Mach-O target (structural no-op
    // elsewhere). Default-on (`--option cfstrings`): the output is committed only
    // when the gate is on (`engine.rs::analysis_pass_enabled`), so `off` is
    // byte-identical to a build without the pass.
    if format == object::BinaryFormat::MachO {
        passes.push(Box::new(crate::cfstring::CFStringPass));
    }

    // S1 Mach-O Objective-C metadata recovery (ObjcMetadataPass): when the binary
    // is a Mach-O, walk the `__objc_*` metadata (classlist → class_t → class_ro_t
    // → method_list_t) and rename each IMP function `-[Class sel]` / `+[Class sel]`
    // (the FID-precedent label-gated rename) + emit `_OBJC_CLASS_$_<name>` /
    // selector symbols. The kuna analog of Ghidra's ObjcTypeMetadataAnalyzer
    // (name-recovery half). Registered ONLY for a Mach-O binary, so every non-Mach-O
    // target's pass set is byte-identical to before (the gate is structural, like
    // the Go pclntab pass). Default-OFF (`--option objc`, the fid precedent): its
    // facts are computed at LOAD but COMMITTED only when the `objc` gate is on
    // (`engine.rs::analysis_pass_enabled`), so a default run is byte-identical.
    // Selectors are plain ASCII — no demangler needed. x86-64, no-chained-fixups
    // path (the arm64 + LC_DYLD_CHAINED_FIXUPS resolver is the deferred PR-O0/O2).
    if format == object::BinaryFormat::MachO {
        passes.push(Box::new(crate::objc::ObjcMetadataPass));
    }

    // (kuna) Swift runtime-metadata recovery (SwiftMetadataPass): on a Swift
    // image (the `sourcelang` detector saw its `swift5_*` sections, mangled
    // symbols or runtime imports) in one of the two formats Swift ships in,
    // read the reflection sections and name the metadata accessors, vtable and
    // override implementations, protocol witnesses and the descriptor records
    // themselves. Default-OFF (`--option swiftmetadata`, the objc precedent);
    // an image without the sections produces nothing.
    if compiler == Compiler::Swift && matches!(format, object::BinaryFormat::MachO | object::BinaryFormat::Elf) {
        passes.push(Box::new(crate::swift::SwiftMetadataPass));
    }

    // S1 PE PDB metadata recovery (PdbPass): on a Windows PE, read the CodeView
    // fingerprint (`{guid, age, path}`), locate the external `.pdb` (tier-1: the
    // `kuna_pdb_path` env var, the fid `kuna_fid_db` precedent), fingerprint-gate
    // it (the supplied `.pdb`'s guid/age must match the PE's CodeView record — never
    // apply a wrong/stale PDB, the FID full-hash-match discipline), and on a match
    // walk the global symbols (S_PUB32/S_GPROC32) to RENAME each stripped FUN_*/sub_*
    // function to its real name (`out.fid_names`, the label-gated rename) + emit the
    // function symbol (`out.symbols`). The kuna analog of Ghidra's
    // PdbUniversalAnalyzer (name-recovery half). PE-only: registered ONLY for
    // `BinaryFormat::Pe`, so every non-PE binary's pass set is byte-identical to
    // before (the gate is structural, and the pass ALSO self-gates on PE in `run`).
    // DEFAULT-OFF: its facts are computed at load but committed only when `--option
    // pdb on` (`engine.rs::analysis_pass_enabled` reads `arch.analysis_pdb`, default
    // false) AND a fingerprint-matching `.pdb` is supplied via `kuna_pdb_path`, so a
    // default run is byte-identical and bound to the real-PE path (the XML datatest
    // oracle is untouched). Types/typed-locals/lines are the deferred PR-P2/P3.
    if format == object::BinaryFormat::Pe {
        passes.push(Box::new(crate::pdb::PdbPass));
        // S1 PDB-procedure-interior entry suppression (`pdbinterior`): the same
        // `.pdb`'s S_GPROC32/S_LPROC32 code lengths reported on `pdb_bodies`, for
        // the frameless leaves `.pdata` has no record of. Committed with `pdb`.
        passes.push(Box::new(crate::pdb::kuna_pdbinterior::PdbInteriorPass));
        passes.push(Box::new(crate::kuna_cvftrace::CvfTracePass));
        passes.push(Box::new(crate::kuna_cvftrace::CvfTraceLinesPass));
    }

    passes
}

/// Build the Listing/xref tier's seed set from a parsed object: the union of
/// the real funcsym entries (`entry::existing_function_addrs`, the code behind
/// each PowerPC64 ELFv1 descriptor symbol), the code word of every other
/// validated ELFv1 descriptor (a stripped image keeps those of local functions
/// whose address is taken) and the discovered entry points
/// (`entry::collect_entries`), restricted to executable sections, sorted and
/// deduped (design §3.1).
///
/// `collect_entries` filters its own entries and a descriptor's code word lies in
/// executable code, but a funcsym may point at a non-exec address, so the
/// `in_executable_section` gate applies to all three.
///
/// Container-derived seeds for callers without a selected decoder. The live
/// driver uses `listing_seeds_for_language` so explicit decoder overrides also
/// govern the entry addresses it follows.
pub fn listing_seeds(file: &object::File, bytes: &[u8]) -> Vec<u64> {
    listing_seeds_for_language(file, bytes, None)
}

fn listing_seeds_for_language(
    file: &object::File,
    bytes: &[u8],
    language: Option<&str>,
) -> Vec<u64> {
    let execs = crate::entry::executable_sections(file);
    let entries = match language {
        Some(language) => crate::entry::collect_entries_for_language(file, bytes, language),
        None => crate::entry::collect_entries(file, bytes),
    };
    let mut seeds: Vec<u64> = crate::entry::existing_function_addrs(file, bytes)
        .into_iter()
        .chain(crate::loader::elfv1::Descriptors::code_words(file))
        .chain(entries)
        .filter(|&vma| crate::entry::in_executable_section(&execs, vma))
        .collect();
    seeds.sort_unstable();
    seeds.dedup();
    seeds
}

/// The **deferred entry-discovery** passes — kept OUT of [`passes_for`] for the
/// same reason as [`listing_consumer_passes`]: their `--option <id> on|off` gate
/// is set by the CLI *after* `load file`, so running them at load pays their full
/// cost on every binary and throws the result away whenever the gate is off.
///
/// Today that is `funcstart_patterns` alone, whose whole-image sweep over the
/// vendored `<patternpairs>` corpus is the most expensive load-time pass on a
/// large image and is discarded on every default run. Deferring an entry pass is
/// output-neutral: the commit boundary's entry arm is idempotent by address and
/// resolves each name from the fully merged `entry_names`, so where a pass's
/// entries land in the merge order does not change what is installed.
///
/// `coldentry`, `pemain` and the half of `elfmain` that reads `_start` are here
/// because they decode, and the decoder has its image only after the load-time list
/// has run.
fn deferred_entry_passes() -> Vec<Box<dyn AnalysisPass>> {
    vec![
        // (kuna `pemain`) `WinMain`/`wWinMain`/`DllMain` read off the arguments the
        // entry point's startup passes them; decodes, so it waits for the image.
        Box::new(crate::entry::kuna_guimain::GuiMainPass),
        Box::new(crate::entry::FuncStartPatternPass),
        Box::new(crate::entry::kuna_coldentry::ColdEntryPass),
        // (kuna `pemain`) S1 PE user-entry naming: the function the in-image C
        // runtime startup calls (MSVC `invoke_main`, MinGW `__tmainCRTStartup`) is
        // named `main`/`wmain`/`WinMain`/`wWinMain`, so a stripped PE stops
        // reporting its program entry as one more `sub_<addr>`. Registered always
        // (the pass self-gates on a PE whose recovered entry is unnamed). Deferred
        // because a startup linked into the image is read through the decoder.
        Box::new(crate::entry::kuna_pemain::PeMainPass),
        // (kuna `elfmain`) The same for a stripped ELF whose C runtime is linked
        // in, where the load-time half of the pass has no name to go by.
        Box::new(crate::entry::kuna_elfmain::ElfStartupMainPass),
    ]
}

/// Run the [`deferred_entry_passes`] over the stashed image at the commit point,
/// keyed by [`AnalysisPass::id`] (the same per-pass-split shape as
/// [`run_default_analyses_per_pass`], so the console applies the identical
/// `analysis_pass_enabled` filter). Only the passes `enabled` accepts by id run.
///
/// The object view is built exactly as [`run_default_analyses_per_pass`] builds
/// it, `relocrebase` rebasing included: a relocatable object is laid out
/// synthetically by the loader, so a pass reading the raw view would emit
/// pre-link, section-relative entries in an address space the engine does not
/// have. A parse failure yields an empty list (additive, never fails).
pub fn run_deferred_entry_passes(
    bytes: &[u8],
    image: &ObjectLoadImage,
    arch: &Architecture,
    enabled: &dyn Fn(&str) -> bool,
) -> Vec<(&'static str, AnalysisOutput)> {
    run_deferred_entry_passes_without_image(
        bytes,
        arch,
        image_on_disk_path(image),
        enabled,
    )
}

pub fn run_deferred_entry_passes_without_image(
    bytes: &[u8],
    arch: &Architecture,
    image_path: Option<&std::path::Path>,
    enabled: &dyn Fn(&str) -> bool,
) -> Vec<(&'static str, AnalysisOutput)> {
    let Ok(raw) = crate::loadimage_object::parse_object(bytes) else {
        return Vec::new();
    };
    let view = crate::loader::kuna_relocrebase::rebased_view(&raw, bytes);
    let (file, bytes) = crate::loader::kuna_relocrebase::select(raw, bytes, &view);
    let ctx = AnalysisCtx {
        file: &file,
        bytes,
        image: None,
        arch,
        listing: None,
        image_path,
    };
    let mut split: Vec<(&'static str, AnalysisOutput)> = deferred_entry_passes()
        .iter()
        .filter(|pass| enabled(pass.id()))
        .map(|pass| {
            let mut out = pass.run(&ctx);
            if let Some(view) = &view {
                crate::loader::kuna_relocrebase::retain_in_image(&mut out, view);
            }
            (pass.id(), out)
        })
        .collect();
    sanitize_all_names(&mut split);
    split
}

/// The Listing/xref-tier **consumer** passes — those that read the built Listing
/// (`ctx.listing`) instead of (or in addition to) the parsed object. They are
/// kept OUT of [`passes_for`] because they only run when the Listing has been
/// built, which (per the build-timing fix) happens at the deferred commit point
/// (`read symbols`), not at load — see [`run_listing_consumers`].
///
/// The consumers are the discovered-no-return analyzer (`noreturn_disc`, the kuna
/// analog of Ghidra's `FindNoReturnFunctionsAnalyzer`), the structural no-return
/// propagation analyzer (`noreturn_propagate`, the kuna analog of angr's CFGFast
/// call-graph no-return propagation), and the FID fingerprint matcher (`fid`, the
/// kuna analog of Ghidra's FID identification analyzer — re-identify a stripped
/// function by full-hash fingerprint). Each is gated by its own
/// `--option <id> on|off` flag before it runs; the commit-time gate in
/// `engine.rs::analysis_pass_enabled` remains as a defensive boundary.
fn listing_consumer_passes(arch: &Architecture) -> Vec<(bool, Box<dyn AnalysisPass>)> {
    vec![
        (
            arch.analysis_noreturn_disc,
            Box::new(crate::noreturn_disc::NoReturnDiscoveredPass),
        ),
        (
            arch.analysis_noreturn_propagate,
            Box::new(crate::noreturn_propagate::NoReturnPropagatePass),
        ),
        (arch.analysis_fid, Box::new(crate::fid::FidPass)),
        // (kuna `itaniumrtti`) Constructor/destructor names from vptr stores: the
        // vtable half runs at load, this half needs the Listing's data edges.
        (
            arch.analysis_itaniumrtti,
            Box::new(crate::rtti::kuna_itaniumctors::ItaniumCtorsPass),
        ),
        (arch.analysis_flirt, Box::new(crate::flirt::FlirtPass)),
        // (kuna `vftableshape`) MSVC vftables without RTTI: the candidates are
        // the tables code materializes, so it reads the Listing. PE only.
        (
            arch.analysis_vftableshape,
            Box::new(crate::rtti::kuna_vftableshape::VftableShapePass),
        ),
        // (kuna `formatstring static`) The load-time format-string resolver: a
        // Listing consumer like the rest, because the call edges are what it
        // walks. `full` runs it too — the decompile-time loop then covers only
        // the sites it declined.
        (
            arch.analysis_formatstring.resolves_at_load(&arch.archid)
                || (arch.analysis_formatstring
                    != kuna_decomp::kuna_formatstring::FormatStringMode::Off
                    && kuna_decomp::kuna_armfloatargs::applies(arch)),
            Box::new(crate::formatstring::kuna_fmtstatic::FormatStringStaticPass),
        ),
    ]
}

fn dispatch_if_enabled<T>(enabled: bool, run: impl FnOnce() -> T) -> Option<T> {
    enabled.then(run)
}

/// (kuna `crtnames`) The static C runtime names among `entries` and what they call,
/// for a run that builds no Listing.
pub fn run_crt_names(bytes: &[u8], arch: &Architecture, entries: Vec<u64>) -> AnalysisOutput {
    match crate::loadimage_object::parse_object(bytes) {
        Ok(file) if crate::fid::kuna_crtnames::applies(&file) => {
            let exec: Vec<(u64, u64)> = crate::entry::executable_sections(&file)
                .iter()
                .map(|(start, end, _)| (*start, *end))
                .collect();
            crate::fid::kuna_crtnames::run(arch, bytes, entries, &exec, true)
        }
        _ => AnalysisOutput::default(),
    }
}

/// Build the Listing/xref tier and run the Listing **consumer** passes over it,
/// returning each consumer's output keyed by its [`AnalysisPass::id`] (the same
/// per-pass-split shape as [`run_default_analyses_per_pass`]).
///
/// This is the deferred half of the build-timing fix (PR6). The non-Listing
/// passes run at load (`run_default_analyses_per_pass`), but the Listing build is
/// gated on `--option listing on`, a flag the live CLI sets *after* `load file`
/// (before `read symbols`). So the Listing — and any pass that reads it — must be
/// built/run at the deferred commit point, when the flag is finally in effect.
/// The console calls this from `commit_pending_analysis` (reached at `read
/// symbols`), gated on `arch.analysis_listing` or `arch.analysis_fast_funcdisc`;
/// it parses `bytes`, builds the Listing with funcsym names +
/// Known-no-return/call-fixup seed metadata, and either runs the enabled
/// [`listing_consumer_passes`] passes or emits the fast discovery inventory.
///
/// A parse failure (or no exec ranges) yields an empty list (additive, never
/// fails). Bound to the real-object path: the XML datatest path never calls this, so
/// the parity oracles are structurally untouched.
///
/// `noreturn_seeds`/`callfixup_seeds` are the addresses the load-time Known
/// no-return / call-fixup passes flagged (so the Listing's `DiscoveredFunction`s
/// carry `has_no_return`/`call_fixup`, letting the consumer skip already-modeled
/// callees and seed the fixpoint's terminal set faithfully).
///
/// `committed_entries` is the function-entry set the load-time passes have already
/// agreed on at this point (the caller's merged `entries`), used as additional walk
/// roots under the same `funcstart_patterns` gate as the prologue starts. Without it
/// the walk is rooted only in what [`listing_seeds`] can recompute from the object,
/// so every standalone entry oracle's finding is invisible to the recursive
/// descent.
///
/// `plan` is the walk's thread plan (`kuna --jobs N`, see
/// [`crate::listing::kuna_pdecode`]). It is built once, by the caller, and reused
/// across every rebuild below, so the callback generations and the ARM re-seeds
/// pay for the engine recipe, the image share and the context snapshot once.
#[allow(clippy::too_many_arguments)]
pub fn run_listing_consumers(
    bytes: &[u8],
    _image: &ObjectLoadImage,
    arch: &Architecture,
    translate: &dyn Translate,
    noreturn_seeds: &[u64],
    callfixup_seeds: &[u64],
    committed_entries: &[u64],
    cold_entries: &[u64],
    plan: &crate::listing::WalkPlan,
) -> Vec<(&'static str, AnalysisOutput)> {
    run_listing_consumers_without_image(
        bytes, arch, translate, noreturn_seeds, callfixup_seeds, committed_entries, cold_entries,
        plan,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_listing_consumers_without_image(
    bytes: &[u8],
    arch: &Architecture,
    translate: &dyn Translate,
    noreturn_seeds: &[u64],
    callfixup_seeds: &[u64],
    committed_entries: &[u64],
    cold_entries: &[u64],
    plan: &crate::listing::WalkPlan,
) -> Vec<(&'static str, AnalysisOutput)> {
    run_listing_consumers_replaying(
        bytes, arch, translate, noreturn_seeds, callfixup_seeds, committed_entries, cold_entries,
        plan, None,
    )
}

/// [`run_listing_consumers`], with `frames_replay` standing in for the
/// `armframes` search: a `--jobs` worker passes the parent's
/// [`AnalysisOutput::arm_frames`] record and builds only its final Listing.
#[allow(clippy::too_many_arguments)]
pub fn run_listing_consumers_replaying(
    bytes: &[u8],
    arch: &Architecture,
    translate: &dyn Translate,
    noreturn_seeds: &[u64],
    callfixup_seeds: &[u64],
    committed_entries: &[u64],
    cold_entries: &[u64],
    plan: &crate::listing::WalkPlan,
    frames_replay: Option<&crate::aif::kuna_framereplay::ArmFrameReplay>,
) -> Vec<(&'static str, AnalysisOutput)> {
    run_listing_consumers_replaying_observed(
        bytes, arch, translate, noreturn_seeds, callfixup_seeds, committed_entries, cold_entries,
        plan, frames_replay, None,
    )
}

/// The ARM32 literal pools the instructions of `listing` prove
/// ([`pool_extents`](crate::listing::kuna_poolextents::pool_extents)), none for
/// another processor.
fn arm_pool_extents(listing: &crate::listing::Listing, arch: &Architecture) -> Vec<(u64, u64)> {
    if !listing.has_assembly() || !crate::loadimage_object::is_arm32_language(&arch.archid) {
        return Vec::new();
    }
    let Some(code_space) = arch.manage().get_default_code_space() else { return Vec::new() };
    let mode = crate::aif::kuna_poolentry::DecodeMode { arch, code_space: std::rc::Rc::clone(code_space) };
    crate::listing::kuna_poolextents::pool_extents(
        listing,
        &|at, operands| crate::aif::kuna_poolentry::literal_target(at, operands, &mode),
        &crate::aif::kuna_poolentry::wide,
    )
}

/// Observe the final accepted Listing once, without enabling a consumer or applying its output.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn run_listing_consumers_replaying_observed(
    bytes: &[u8],
    arch: &Architecture,
    translate: &dyn Translate,
    noreturn_seeds: &[u64],
    callfixup_seeds: &[u64],
    committed_entries: &[u64],
    cold_entries: &[u64],
    plan: &crate::listing::WalkPlan,
    frames_replay: Option<&crate::aif::kuna_framereplay::ArmFrameReplay>,
    observer: Option<&mut dyn FnMut(&object::File<'_>, &crate::listing::Listing)>,
) -> Vec<(&'static str, AnalysisOutput)> {
    let Ok(file) = crate::loadimage_object::parse_object(bytes) else {
        return Vec::new();
    };
    // A relocatable object is laid out synthetically by the loader, so every
    // address this raw `object` view reports is a *pre-link*, section-relative
    // one — a different address space than the Listing decodes in. Seeding the
    // walk with them invents a phantom entry beside each real function
    // (`sub_60` for a symbol at `.text`+0x60, which the loader placed at
    // `0x400060`). Declining costs nothing: this tier exists to find functions an
    // image has no symbol for, and a pre-link object always carries the symbol
    // table the linker is about to consume — which the loader already registers,
    // rebased. See `reloc_object::is_synthetically_laid_out`.
    if crate::loader::reloc_object::is_synthetically_laid_out(&file) {
        return Vec::new();
    }
    let mut seeds = listing_seeds_for_language(&file, bytes, Some(arch.get_description()));
    let mut vouched: std::collections::BTreeSet<u64> = seeds.iter().copied().collect();
    vouched.extend(cold_entries.iter().copied());
    // (kuna) The fast inventory walk leaves out the functions a Go pclntab
    // names, where the `gopclntab` pass ran and commits them: the pass set
    // follows the load-time verdict, not a later `sourcelang` force.
    // See `pclntab::function_entries`.
    if arch.analysis_fast_funcdisc
        && !arch.analysis_listing
        && arch.source_lang_detected == kuna_decomp::kuna_sourcelang::SourceLang::Go
    {
        let go = crate::pclntab::function_entries(&file);
        seeds.retain(|seed| go.binary_search(seed).is_err());
    }
    if !arch.kuna_seeded_entries.is_empty() {
        let execs = crate::entry::executable_sections(&file);
        let seeded: Vec<u64> = arch
            .kuna_seeded_entries
            .iter()
            .copied()
            .filter(|&vma| crate::entry::in_executable_section(&execs, vma))
            .collect();
        vouched.extend(seeded.iter().copied());
        seeds.extend(seeded);
        seeds.sort_unstable();
        seeds.dedup();
    }
    let bracket_evidence = std::cell::OnceCell::new();
    let bracket = |exec: &[(u64, u64)]| {
        Some(bracket_evidence.get_or_init(|| crate::aif::kuna_aifbracket::BracketEvidence::from_object(&file, exec)))
    };
    // (kuna, recursive-descent discovery) When the prologue-pattern pass is active
    // (`funcstart_patterns`, default-ON for non-x86-64 on `decompile-all`, DIV-20),
    // seed the recursive-descent walk with its `<patternpairs>` function starts too — not
    // just the entry oracles. On a STRIPPED ARM binary the entry oracles seed only the ELF
    // entry, so the walk discovers ~nothing; seeded with the prologue starts it explores
    // the CALL graph out of every discovered function and finds call-only targets that
    // have no recognizable prologue (Ghidra's disassembler-driven recursive descent).
    // betaflight STM32F405: the walk grows 1 -> 1470 discovered functions (Ghidra 1822).
    // Gated by the same flag, so x86-64 (funcstart_patterns off) is unchanged.
    if arch.analysis_listing && arch.analysis_funcstart_patterns {
        let execs = crate::entry::executable_sections(&file);
        let patterns = crate::entry::full_pattern_starts(&file);
        let pattern_set: std::collections::BTreeSet<u64> = patterns.iter().copied().collect();
        vouched.extend(committed_entries.iter().copied().filter(|vma| !pattern_set.contains(vma)));
        seeds.extend(
            patterns
                .into_iter()
                .filter(|&vma| crate::entry::in_executable_section(&execs, vma)),
        );
        // (kuna `armdiscseed`) ...and with the entries the LOAD-TIME oracles already
        // committed, which `listing_seeds` cannot see. It rebuilds the seed set from
        // `collect_entries`, so an entry recovered by a standalone pass beside that
        // function -- `armlibcmain`'s non-PIE ARM `main`, `cortexmvectors`' handlers,
        // `eh_frame_full`'s landing pads, `machomain`'s `LC_MAIN` -- was never a root
        // of the walk. On a stripped non-PIE ARM executable that is the whole program:
        // `main` is the only oracle that reaches the body, `_start` hands it to
        // `__libc_start_main` through a literal-pool word rather than a `bl`, and the
        // walk therefore stopped at crt1 while `kuna xrefs` (which seeds off the
        // committed inventory) followed the same call graph and found 41 more
        // functions than `kuna functions` reported.
        seeds.extend(
            committed_entries
                .iter()
                .copied()
                .filter(|&vma| crate::entry::in_executable_section(&execs, vma)),
        );
        seeds.sort_unstable();
        seeds.dedup();
    }
    // (kuna `coldentry`) The extra entries of a multi-entry `.cold` fragment are
    // roots on every architecture: nothing else makes them walk functions, so
    // without them `noreturn_propagate` never concludes their no-return.
    if !cold_entries.is_empty() {
        let execs = crate::entry::executable_sections(&file);
        seeds.extend(
            cold_entries
                .iter()
                .copied()
                .filter(|&vma| crate::entry::in_executable_section(&execs, vma)),
        );
        seeds.sort_unstable();
        seeds.dedup();
    }
    let seed_names = funcsym_names(&file);
    let funcsym_seeds = crate::entry::existing_function_addrs(&file, bytes);
    // Every consumer that reads an `Insn`'s disassembly text — the
    // `listing_consumer_passes`, `tailcallentry` and `poolentry` below — is itself
    // gated on `analysis_listing`. When only `fast_funcdisc` asked for this Listing
    // there is no text reader left (AIF's fingerprint re-decodes the two addresses
    // it needs), so the walk skips capturing text: a second SLEIGH parse per
    // instruction. See `listing::decode::decode_one`.
    //
    // The reference model has the same two gated readers and nothing else —
    // `noreturn_disc` (a `listing_consumer_passes` pass) and `tailcallentry` —
    // so a `fast_funcdisc`-only build skips it too. It is not a rounding error
    // on a large image: the walk files an edge per control-flow successor of
    // every instruction, a fall-through included, so a 94 MB `.text` produced 23
    // million edges spread over two `BTreeMap<u64, Vec<Reference>>` that nothing
    // then read.
    let detail = crate::listing::ListingDetail {
        assembly: arch.analysis_listing,
        refs: arch.analysis_listing,
    };
    let mut listing = crate::listing::Listing::build_with_meta_planned_without_image(
        &file,
        arch,
        translate,
        &seeds,
        &funcsym_seeds,
        &seed_names,
        detail,
        plan,
    );
    if arch.analysis_fast_funcdisc
        && matches!(file.architecture(), object::Architecture::I386 | object::Architecture::X86_64)
    {
        // One initial walk plus at most four accepted callback generations. The
        // witness needs two; four retains nested-registration headroom without
        // allowing the old nine-full-walk worst case.
        const MAX_CALLBACK_ROUNDS: usize = 4;
        const MAX_CALLBACK_ROOTS: usize = 1024;
        let mut callback_roots = 0usize;
        let mut examined = std::collections::BTreeSet::new();
        for _ in 0..MAX_CALLBACK_ROUNDS {
            let Some(code_space) = arch.manage().get_default_code_space() else { break };
            let candidates: Vec<u64> =
                crate::listing::kuna_callbackentry::stack_callback_candidates(&listing)
                    .into_iter()
                    .filter(|target| examined.insert(*target))
                    .collect();
            if candidates.is_empty() {
                break;
            }
            let accepted = crate::aif::validate_referenced_targets(
                &listing,
                translate,
                std::rc::Rc::clone(code_space),
                listing.exec_ranges(),
                candidates,
            );
            if accepted.is_empty() {
                break;
            }
            let remaining = MAX_CALLBACK_ROOTS.saturating_sub(callback_roots);
            if remaining == 0 {
                break;
            }
            let before = seeds.len();
            let accepted: Vec<u64> = accepted.into_iter().take(remaining).collect();
            vouched.extend(accepted.iter().copied());
            seeds.extend(accepted);
            seeds.sort_unstable();
            seeds.dedup();
            let added = seeds.len() - before;
            if added == 0 {
                break;
            }
            callback_roots += added;
            listing = crate::listing::Listing::build_with_meta_planned_without_image(
                &file,
                arch,
                translate,
                &seeds,
                &funcsym_seeds,
                &seed_names,
                detail,
                plan,
            );
        }
    }
    // (kuna `thunkentry`, `ptrrange`, `addrtakenentry`) Where the walk's own
    // function set is committed (`funcdisc_recursive`, `fast_funcdisc`).
    let walk_committed = (arch.analysis_listing && arch.analysis_funcstart_patterns)
        || arch.analysis_fast_funcdisc;
    // (kuna `ptrrange`) The functions of a pointer table a call is given both
    // ends of, such as a C runtime's initializers, re-seed the walk.
    // See `listing/kuna_ptrrange.rs`.
    if walk_committed {
        if let Some(ranges) = crate::listing::kuna_ptrrange::PointerRanges::new(&file) {
            for _ in 0..crate::listing::kuna_ptrrange::MAX_ROUNDS {
                let found = ranges.entries(&listing);
                if found.is_empty() {
                    break;
                }
                vouched.extend(found.iter().copied());
                seeds.extend(found);
                seeds.sort_unstable();
                seeds.dedup();
                listing = listing.resume(
                    &file, arch, translate, &seeds, &funcsym_seeds, &seed_names, detail, plan,
                );
            }
        }
    }
    // (kuna `addrtakenentry`) Code whose address the program takes and no flow
    // reaches re-seeds the walk, which resumes from the Listing it already has.
    // See `aif/kuna_addrtakenentry.rs`.
    if arch.analysis_addrtakenentry && walk_committed {
        let evidence = crate::aif::kuna_addrtakenentry::AddrTaken::new(&file, bytes);
        if let (Some(evidence), Some(code_space)) = (evidence, arch.manage().get_default_code_space()) {
            for _ in 0..crate::aif::kuna_addrtakenentry::MAX_ROUNDS {
                let accepted = evidence.accept(&listing, translate, std::rc::Rc::clone(code_space));
                vouched.extend(accepted.iter().copied());
                let before = seeds.len();
                seeds.extend(accepted);
                seeds.sort_unstable();
                seeds.dedup();
                if seeds.len() == before {
                    break;
                }
                listing = listing.resume(
                    &file, arch, translate, &seeds, &funcsym_seeds, &seed_names, detail, plan,
                );
            }
        }
    }
    let mut frame_aif: Option<crate::aif::kuna_entrychecks::CheckedAif> = None;
    let mut frame_pointers = None;
    let mut inventory_context_paints = Vec::new();
    let mut retained_entries = Vec::new();
    let mut frames_recovered = false;
    let mut frame_record = None;
    // Recover validated LR-saving ARM/Thumb frames in gaps before fingerprinting,
    // keeping every entry the frameless inventory would report unless the
    // frame-expanded Listing contradicts it. A `--jobs` worker replays the
    // parent's recovery and builds only its final Listing.
    if arch.analysis_listing && arch.analysis_funcstart_patterns && arch.analysis_armframes {
        if let Some(code_space) = arch.manage().get_default_code_space() {
            let memo = std::rc::Rc::new(crate::listing::kuna_decodememo::DecodeMemo::new(listing.exec_ranges()));
            let mut frame_cache = match frames_replay {
                Some(_) => None,
                None => Some(crate::aif::raw_arm_frames(
                    &crate::kuna_imageview::ObjectView::new(&file),
                    &listing,
                    arch,
                    translate,
                    std::rc::Rc::clone(code_space),
                    listing.exec_ranges(),
                    false,
                    Some(&memo),
                )),
            };
            frames_recovered = frames_replay.map_or_else(
                || frame_cache.as_ref().is_some_and(|cache| !cache.roots.is_empty()),
                |replay| replay.recovered,
            );
            if frames_recovered {
                let independent_seeds = seeds.clone();
                let original = listing;
                let build = |frames: &std::collections::BTreeSet<u64>,
                             pointers: Option<&Vec<u64>>,
                             aif: Option<&crate::aif::kuna_entrychecks::CheckedAif>,
                             memo: Option<&crate::listing::kuna_decodememo::DecodeMemo>| {
                    let mut seeds: Vec<u64> = independent_seeds.iter().copied().chain(frames.iter().copied())
                        .chain(pointers.into_iter().flatten().copied())
                        .chain(aif.iter().flat_map(|checked| checked.entries.iter().copied())).collect();
                    seeds.sort_unstable();
                    seeds.dedup();
                    let mut modes = crate::listing::kuna_framemode::FrameModes::preserving(
                        &frames.iter().copied().chain(aif.iter()
                            .flat_map(|checked| checked.entries.iter().copied())).collect::<Vec<_>>(),
                        &original,
                    );
                    if arch.input_arm_isa_override { modes.retain_decoded_modes(); }
                    let listing = crate::listing::Listing::build_tracking_frames_without_image(
                        &file, arch, translate, &seeds, &funcsym_seeds,
                        &seed_names, detail, plan, Some(&mut modes), memo,
                    );
                    (seeds, listing, modes)
                };
                if let Some(replay) = frames_replay {
                    let frames = replay.frames.iter().copied().collect();
                    frame_pointers = Some(replay.pointers.clone());
                    frame_aif = replay.aif.as_ref().map(crate::aif::kuna_framereplay::AifReplay::checked);
                    let frame_context = translate.context_scope();
                    let modes;
                    (seeds, listing, modes) = build(&frames, frame_pointers.as_ref(), frame_aif.as_ref(), None);
                    retained_entries.clone_from(&replay.retained);
                    inventory_context_paints = modes.decoded_paints();
                    if let Some(context) = frame_context {
                        context.commit();
                    }
                } else {
                    let frame_cache = frame_cache.as_mut().unwrap();
                    let prior = crate::aif::kuna_frameretain::prior_inventory(
                        &file, &original, &seeds,
                        |seeds| crate::listing::Listing::build_with_meta_planned_without_image(
                            &file, arch, translate, seeds, &funcsym_seeds, &seed_names, detail, plan,
                        ),
                        arch, translate, code_space, bracket(original.exec_ranges()), &memo,
                    );
                    let mut frames: std::collections::BTreeSet<u64> = frame_cache.roots.iter().copied().collect();
                    prior.restore(&mut frames, frame_cache);
                    let mut rejected = std::collections::BTreeSet::new();
                    loop {
                        let frame_context = translate.context_scope();
                        let modes;
                        (seeds, listing, modes) =
                            build(&frames, frame_pointers.as_ref(), frame_aif.as_ref(), Some(&memo));
                        let mut replacements = crate::aif::arm_frame_prefixes(
                            frame_cache, &original, &listing, &frames, &[], frame_context.as_ref(),
                            arch, translate, std::rc::Rc::clone(code_space),
                        );
                        replacements.retain(|&root, &mut prefix| !prior.shields(root, prefix, frame_cache));
                        let stale = if replacements.is_empty() {
                            let mut stale = modes.stale().clone();
                            stale.extend(crate::aif::kuna_frameflow::entered(&listing, &frames));
                            stale
                        } else { std::collections::BTreeSet::new() };
                        if !replacements.is_empty() || !stale.is_empty() {
                            rejected.extend(stale);
                            frames.retain(|root| !replacements.contains_key(root) && !rejected.contains(root));
                            frames.extend(replacements.into_values().filter(|root| !rejected.contains(root)));
                            frame_aif = None;
                            frame_pointers = None;
                            continue;
                        }
                        if frame_pointers.is_none() {
                            let probe = translate.context_scope();
                            let found = crate::aif::code_pointer_table_seeds(
                                &file, &listing, translate, std::rc::Rc::clone(code_space),
                                listing.exec_ranges(),
                            );
                            drop(probe);
                            let added = !found.is_empty();
                            frame_pointers = Some(found);
                            if added {
                                continue;
                            }
                        }
                        if arch.analysis_aif.enabled() && frame_aif.is_none() {
                            let probe = translate.context_scope();
                            if let Some(scope) = &probe { let _ = scope.protect_variable(b"TMode"); }
                            let pointers = if arch.analysis_ptrentry {
                                crate::aif::kuna_ptrentry::pointer_entry_seeds(
                                    &file, &listing, translate, std::rc::Rc::clone(code_space),
                                    listing.exec_ranges(),
                                )
                            } else { Vec::new() };
                            let mut checked = crate::aif::kuna_entrychecks::run(
                                &listing, Some(&original), arch, translate,
                                std::rc::Rc::clone(code_space), pointers, bracket(listing.exec_ranges()),
                                Some(&memo),
                            );
                            drop(probe);
                            checked.entries.retain(|root| !rejected.contains(root));
                            let added = !checked.entries.is_empty();
                            frame_aif = Some(checked);
                            if added {
                                continue;
                            }
                        }
                        let found: std::collections::BTreeSet<u64> = frame_aif.iter()
                            .flat_map(|checked| checked.entries.iter().chain(&checked.pool_entries)
                                .chain(&checked.pointer_entries))
                            .copied().collect();
                        let refuted: std::collections::BTreeSet<u64> = frame_aif.iter()
                            .flat_map(|checked| checked.straight_line.iter().copied())
                            .chain(rejected.iter().copied()).collect();
                        retained_entries = prior.retained(
                            &found, &refuted, &listing, translate, std::rc::Rc::clone(code_space),
                        );
                        inventory_context_paints = modes.decoded_paints();
                        if let Some(context) = frame_context {
                            context.commit();
                        }
                        frame_record = Some(crate::aif::kuna_framereplay::ArmFrameReplay {
                            recovered: true,
                            frames: frames.iter().copied().collect(),
                            pointers: frame_pointers.clone().unwrap_or_default(),
                            aif: frame_aif.as_ref().map(crate::aif::kuna_framereplay::AifReplay::of),
                            retained: retained_entries.clone(),
                        });
                        break;
                    }
                }
            } else if frames_replay.is_none() {
                frame_record = Some(crate::aif::kuna_framereplay::ArmFrameReplay::default());
            }
        }
    }
    if arch.analysis_listing && arch.analysis_funcstart_patterns && !frames_recovered {
        if let Some(code_space) = arch.manage().get_default_code_space() {
            let raw = crate::aif::raw_thumb_prologue_seeds(
                &file, &listing, translate, std::rc::Rc::clone(code_space), listing.exec_ranges(),
            );
            if !raw.is_empty() {
                let before = seeds.len();
                seeds.extend(raw);
                seeds.sort_unstable();
                seeds.dedup();
                if seeds.len() != before {
                    listing = crate::listing::Listing::build_with_meta_planned_without_image(
                        &file, arch, translate, &seeds, &funcsym_seeds,
                        &seed_names, detail, plan,
                    );
                }
            }
        }
    }
    // (kuna, Stage-3 ARM discovery) Code-pointer-table gap seeding — the
    // reference-based (vtable / callback / Cortex-M ISR-handler) mirror of Ghidra's
    // `ArmThumbFunctionTableScript` / angr's `_seg_list` pointer scan. After Stages
    // 1-2 have covered the statically-reachable + canonical-LR-prologue population,
    // scan every allocated section for 4-byte code pointers (Thumb bit set) into an
    // UNDEFINED gap whose target BOTH begins with a stack-frame prologue AND passes
    // `check_valid_subroutine`, and RE-SEED the walk with the survivors so it expands
    // each into a full function + discovers its callees. The corroborating pointer
    // reference is what safely admits a non-LR-push prologue (`SUB SP` / `PUSH {..}`
    // no-LR / `VPUSH`) that the LR-only Stage-2 matcher structurally skips; the triple
    // guard (gap-only + prologue + valid-subroutine) keeps precision at ~100% and never
    // chases the angr-over-discovery trap (crazyflie's misread descriptor table).
    // Gated by the same `funcstart_patterns` flag (ARM-only inside
    // `code_pointer_table_seeds`), so x86-64 (funcstart_patterns off) is byte-identical
    // and every non-ARM binary is a strict no-op. Measured recovery (real, ground-truth
    // functions, zero false starts): cf2 +3, usart-stdio +1, betaflight +8.
    if arch.analysis_listing && arch.analysis_funcstart_patterns && frame_pointers.is_none() {
        if let Some(code_space) = arch.manage().get_default_code_space() {
            let ptr = crate::aif::code_pointer_table_seeds(
                &file,
                &listing,
                translate,
                std::rc::Rc::clone(code_space),
                listing.exec_ranges(),
            );
            if !ptr.is_empty() {
                vouched.extend(ptr.iter().copied());
                let before = seeds.len();
                seeds.extend(ptr);
                seeds.sort_unstable();
                seeds.dedup();
                if seeds.len() != before {
                    listing = crate::listing::Listing::build_with_meta_planned_without_image(
                        &file,
                        arch,
                        translate,
                        &seeds,
                        &funcsym_seeds,
                        &seed_names,
                        detail,
                        plan,
                    );
                }
            }
        }
    }
    // (kuna, ARM discovery Stage 3b) `ptrentry` — pointer-referenced entries. Stage
    // 3 above already collects every Thumb code pointer and then rejects the target
    // unless it opens with a stack-frame prologue AND is longer than two
    // instructions; those two predicates drop 1,632 of the 1,671 pointer-class
    // entry-recall misses the arm-entry-granularity proposal measured (93.3% of the
    // missed entries have no frame prologue; 41% are <= 8-byte leaves). This pass
    // re-admits them behind a *containment* precision model — no referencing word
    // may be instruction bytes or share the target's discovered function, which is
    // the `ldr pc,[pc,r]` switch-table shape — plus a terminating-routine validity
    // check with no length floor. See `aif::kuna_ptrentry`.
    //
    // Its accepted targets are emitted as an additive `entries` fact and are
    // deliberately NOT re-seeded into the walk (unlike Stages 2-3): measured, the
    // re-seed drops 734 already-recovered entries through the walk's tail-call
    // absorption. Being purely additive is what makes "never removes an entry" a
    // property of the wiring. ARM-only inside `pointer_entry_seeds`, so every
    // non-ARM object is a strict no-op.
    vouched.extend(frame_pointers.iter().flatten().copied());
    let mut ptrentry_out: Vec<u64> = Vec::new();
    if let Some(checked) = &frame_aif {
        ptrentry_out.clone_from(&checked.pointer_entries);
    } else if arch.analysis_listing && arch.analysis_ptrentry {
        if let Some(code_space) = arch.manage().get_default_code_space() {
            ptrentry_out = crate::aif::kuna_ptrentry::pointer_entry_seeds(
                &file,
                &listing,
                translate,
                std::rc::Rc::clone(code_space),
                listing.exec_ranges(),
            );
        }
    }
    let mut fast_pointer_seeds = Vec::new();
    if arch.analysis_fast_funcdisc {
        if let Some(code_space) = arch.manage().get_default_code_space() {
            fast_pointer_seeds = crate::fast_funcdisc::pointer_table_seeds(
                &file,
                &listing,
                translate,
                std::rc::Rc::clone(code_space),
            );
        }
    }

    // The Aggressive Instruction Finder gap-walk (`aif`) is NOT a pure-`ctx`
    // pass: it speculatively decodes undecoded gap bytes, so it needs the live
    // SLEIGH decoder (the upstream builds its own `PseudoDisassembler`). Drive it
    // here with the same `translate`/code-space the Listing build held. Its option
    // is checked before this speculative work; the output keeps the `aif` id for
    // the defensive commit gate. A no-op (empty `entries`) when there is no code
    // space. Where the walk's functions are committed, its accepted entries are
    // walked like any other root (the frame path above seeds them into its
    // rebuild), so the functions they call join the inventory and the consumers
    // below read their code.
    let mut gap_walk = None;
    let mut guessed = std::collections::BTreeSet::new();
    if arch.analysis_listing && arch.analysis_aif.enabled() {
        if let Some(code_space) = arch.manage().get_default_code_space() {
            let walked = frame_aif.is_some();
            let mut checked = frame_aif.unwrap_or_else(|| crate::aif::kuna_entrychecks::run(
                &listing, None, arch, translate, std::rc::Rc::clone(code_space), ptrentry_out.clone(),
                bracket(listing.exec_ranges()), None,
            ));
            crate::entry::drop_inside_sized_bodies(&file, &mut checked.entries);
            if !walked && walk_committed {
                // A function a Go pclntab names is committed already, and so is
                // everything it calls.
                let named = if arch.source_lang_detected == kuna_decomp::kuna_sourcelang::SourceLang::Go {
                    crate::pclntab::function_entries(&file)
                } else {
                    Vec::new()
                };
                let before = seeds.len();
                guessed.extend(checked.entries.iter().copied().filter(|entry| {
                    named.binary_search(entry).is_err() && listing.function_at(*entry).is_none()
                }));
                seeds.extend(guessed.iter().copied());
                seeds.sort_unstable();
                seeds.dedup();
                // The code the gap walk found to be a block of another function is
                // walked for what it calls, and is no function itself.
                let mut blocks: std::collections::BTreeSet<u64> = checked.blocks.iter().copied()
                    .filter(|at| seeds.binary_search(at).is_err() && listing.function_at(*at).is_none())
                    .collect();
                if seeds.len() != before || !blocks.is_empty() {
                    let mut roots = seeds.clone();
                    roots.extend(blocks.iter().copied());
                    roots.sort_unstable();
                    use crate::listing::kuna_armwalkmode::{misread_callees, misread_entries};
                    let misread = if crate::loadimage_object::is_arm32_language(&arch.archid) {
                        misread_entries(&listing, arch, code_space, guessed.iter().copied())
                    } else {
                        Vec::new()
                    };
                    listing = listing.resume(
                        &file, arch, translate, &roots, &funcsym_seeds, &seed_names, detail, plan,
                    );
                    blocks.retain(|&at| !listing.is_called(at));
                    listing.forget_functions(&blocks);
                    if !misread.is_empty() {
                        listing.forget_functions(&misread_callees(&listing, arch, code_space, misread, &seeds));
                    }
                }
            }
            gap_walk = Some(checked);
        }
    }
    // (kuna) The code after another function's `finally` block is none, whichever
    // oracle proposed it: that function goes on there (`kuna_pushedjump`).
    let after_blocks = match arch.manage().get_default_code_space() {
        Some(space) => crate::listing::kuna_callbackentry::after_blocks(&listing, arch, space),
        None => Default::default(),
    };
    listing.forget_functions(&after_blocks);
    // Seed the function model's no-return / call-fixup flags from the load-time
    // Known passes so the consumer skips already-modeled callees and the fixpoint
    // treats a Known-no-return callee as terminal. A name its function's body
    // disproves seeds nothing (`listing/kuna_returningname.rs`).
    let mut known = AnalysisOutput::default();
    if arch.analysis_listing && arch.analysis_noreturn_known {
        known.returning_names = crate::listing::kuna_returningname::returning_names(
            &file, bytes, &listing, noreturn_seeds, || arm_pool_extents(&listing, arch),
        );
    }
    let noreturn_seeds: Vec<u64> =
        noreturn_seeds.iter().copied().filter(|at| !known.returning_names.contains(at)).collect();
    let mut listing = listing.with_noreturn_seeds(&noreturn_seeds, callfixup_seeds);
    // It comes first: a merge drops the no-return facts of the outputs before it.
    let mut out: Vec<(&'static str, AnalysisOutput)> = vec![("noreturn_known", known)];
    if !after_blocks.is_empty() {
        let interior_entries = after_blocks.into_iter().collect();
        out.push(("afterblock", AnalysisOutput { interior_entries, ..Default::default() }));
    }
    // (kuna `crtnames`) Name the static C runtime before the consumers run, so
    // they read it like an import.
    if arch.analysis_crtnames && crate::fid::kuna_crtnames::applies(&file) {
        let entries = listing.functions().map(|(&entry, _)| entry).chain(committed_entries.iter().copied())
            .chain(gap_walk.iter().flat_map(|checked| checked.entries.iter().copied()))
            .chain(fast_pointer_seeds.iter().copied())
            .collect();
        // Neither gap walk ran, so the functions only a pointer reaches are missing.
        let follow = gap_walk.is_none() && !arch.analysis_fast_funcdisc;
        let crt = crate::fid::kuna_crtnames::run(arch, bytes, entries, listing.exec_ranges(), follow);
        let noreturn: Vec<u64> = crt.noreturn.iter().map(|fact| fact.addr).collect();
        listing = listing.with_noreturn_seeds(&noreturn, &[]).with_library_names(crt.crt_names.clone());
        out.push(("crtnames", crt));
    }
    let ctx = AnalysisCtx {
        file: &file,
        bytes,
        image: None,
        arch,
        listing: Some(&listing),
        image_path: None,
    };
    if arch.analysis_listing {
        out.extend(listing_consumer_passes(arch).into_iter().filter_map(|(enabled, pass)| {
            let id = pass.id();
            dispatch_if_enabled(enabled, || (id, pass.run(&ctx)))
        }));
    }

    if let Some(checked) = gap_walk {
        let mut aif_out = AnalysisOutput::default();
        aif_out.entries = checked.entries;
        if !checked.pool_entries.is_empty() {
            let mut pool_out = AnalysisOutput::default();
            pool_out.entries = checked.pool_entries;
            out.push(("poolentry", pool_out));
        }
        out.push(("aif", aif_out));
    }

    // (kuna, Listing-tier tail-call split) The recursive-descent walk has no notion of a
    // tail call: `walk.rs` makes a new function only at a CALL target and treats every
    // other flow target as a same-function successor, so a routine reached only by a
    // tail `B` is absorbed into its caller and never becomes a function. This consumer
    // reads the COMPLETED walk and admits such a target on a containment model. It is
    // run after every re-walk stage so it sees the richest Listing, and its output is a
    // pure `entries` fact — the Listing is never rebuilt, which is what makes "this
    // option can never remove an entry" a property of the wiring (the walk's
    // instruction closure is invariant under the split; see
    // `listing/kuna_tailcallentry.rs`).
    if arch.analysis_listing && arch.analysis_tailcallentry {
        let mut tce_out = AnalysisOutput::default();
        tce_out.entries =
            crate::listing::kuna_tailcallentry::tail_call_entries(&file, &listing, &guessed, &vouched);
        out.push(("tailcallentry", tce_out));
    }

    // (kuna `sizedend`) A function that ends in a call the walk does not know to be
    // no-return runs on, in the walk, into the code after it, and a function there
    // that nothing calls directly is absorbed. The symbol table states where the
    // first one ends; this starts a function past its end and padding, reading the
    // completed walk and emitting entries only. See `listing/kuna_sizedend.rs`.
    if arch.analysis_listing && arch.analysis_sizedend {
        let mode = arch
            .manage()
            .get_default_code_space()
            .map(|space| crate::aif::kuna_poolentry::DecodeMode { arch, code_space: std::rc::Rc::clone(space) });
        let entries = crate::listing::kuna_sizedend::sized_end_entries(&file, &listing, &|at, operands| {
            crate::aif::kuna_poolentry::literal_target(at, operands, mode.as_ref()?)
        });
        out.push(("sizedend", AnalysisOutput { entries, ..Default::default() }));
    }

    // (kuna `calltable`) Call tables add their targets as entries; a discovered
    // entry on a switch case that nothing calls is not a function.
    if arch.analysis_listing && arch.analysis_calltable && listing.has_refs() {
        let tables = crate::listing::kuna_calltable::scan(&file, &listing, arch, translate, &guessed);
        let mut ct_out = AnalysisOutput::default();
        ct_out.entries = tables.entries;
        ct_out.case_entries = tables.case_entries;
        out.push(("calltable", ct_out));
    }

    // (kuna `callerreads`) Where each direct call returns to, for the decompile
    // step to read a `void` function's callers from.
    if arch.analysis_listing && listing.has_refs() {
        let mut cr_out = AnalysisOutput::default();
        cr_out.call_returns = crate::listing::kuna_callerreads::call_returns(&listing);
        out.push(("callerreads", cr_out));
    }

    // (kuna `poolextents`) The ARM32 literal pools the Listing's trusted
    // instructions prove, for the flow walk's `funcboundflow` bound. See
    // `listing/kuna_poolextents.rs`.
    if arch.analysis_listing {
        let arm_pool_extents = arm_pool_extents(&listing, arch);
        if !arm_pool_extents.is_empty() {
            out.push(("poolextents", AnalysisOutput { arm_pool_extents, ..Default::default() }));
        }
    }

    // (kuna `thunkentry`) The targets of the walk's jump thunks join the walk's own
    // function set wherever that set is committed. See `listing/kuna_thunkentry.rs`.
    let thunk_targets = if walk_committed {
        crate::listing::kuna_thunkentry::thunk_entries(&file, &listing)
    } else {
        Vec::new()
    };

    // (kuna, recursive-descent discovery) Promote the walk's discovered functions — the
    // CALL targets it followed from the (prologue-seeded) roots — to committed function
    // entries. This is the commit step that turns the `walk.rs` two-level worklist
    // recursive descent into actual functions (Ghidra's disassembler-driven
    // CreateFunctionCmd analog); the commit arm names them `sub_<addr>` and dedups against
    // the already-committed set. Gated by `funcdisc_recursive` → the same
    // `analysis_funcstart_patterns` flag, so x86-64 (funcstart_patterns off) is byte-identical.
    if arch.analysis_listing && arch.analysis_funcstart_patterns {
        let mut rd_out = AnalysisOutput::default();
        rd_out.entries =
            listing.functions().map(|(&vma, _)| vma).chain(thunk_targets.iter().copied()).collect();
        rd_out.entries.sort_unstable();
        out.push(("funcdisc_recursive", rd_out));
    }
    if !ptrentry_out.is_empty() {
        let mut pe_out = AnalysisOutput::default();
        pe_out.entries = ptrentry_out;
        out.push(("ptrentry", pe_out));
    }
    if arch.analysis_fast_funcdisc {
        let mut fast_out = AnalysisOutput::default();
        fast_out.entries = listing
            .functions()
            .map(|(&vma, _)| vma)
            .chain(fast_pointer_seeds)
            .chain(thunk_targets)
            .collect();
        fast_out.entries.sort_unstable();
        fast_out.entries.dedup();
        out.push(("fast_funcdisc", fast_out));
    }
    // (kuna `flowmode`) The proven ARM code whose mode the context database
    // disagrees with after the walk. The commit paints it after every other
    // decode-mode paint, so those still reach all other code as before.
    let mode_paints = listing.decode_mode_paints();
    if !mode_paints.is_empty() {
        let mut mode_out = AnalysisOutput::default();
        mode_out.context_paints = mode_paints;
        out.push(("flowmode", mode_out));
    }
    if !inventory_context_paints.is_empty() || !retained_entries.is_empty() || frame_record.is_some() {
        let mut modes = AnalysisOutput::default();
        modes.inventory_context_paints = inventory_context_paints;
        modes.entries = retained_entries;
        modes.arm_frames = frame_record;
        out.push(("armframes", modes));
    }
    // (kuna) Pushed code the walk took for a function's own, before an entry found
    // since split off the jump to it, is a function after all.
    if let Some(space) = arch.manage().get_default_code_space().filter(|_| !listing.pushed_code().is_empty()) {
        let mut entries: std::collections::BTreeSet<u64> =
            committed_entries.iter().copied().chain(listing.functions().map(|(&vma, _)| vma)).collect();
        entries.extend(out.iter().flat_map(|(_, o)| o.entries.iter().copied()));
        for at in out.iter().flat_map(|(_, o)| o.case_entries.iter().chain(&o.interior_entries)) {
            entries.remove(at);
        }
        let left_out = crate::listing::kuna_callbackentry::left_out(&listing, arch, space, &entries);
        if !left_out.is_empty() {
            out.push(("afterblock", AnalysisOutput { entries: left_out, ..Default::default() }));
        }
    }
    // (kuna `falseentry`) Every entry another function's code runs into, or that
    // the entry before it branches to locally, is that function's code. Read off
    // the finished partition and every entry stream above, so the commit drops
    // it whichever oracle proposed it. See `listing/kuna_falseentry.rs`.
    if arch.analysis_listing && arch.analysis_funcstart_patterns {
        if let Some(code_space) = arch.manage().get_default_code_space() {
            let mut candidates: std::collections::BTreeSet<u64> =
                committed_entries.iter().copied().chain(listing.functions().map(|(&vma, _)| vma)).collect();
            let mut no_return = std::collections::BTreeSet::new();
            let mut pools = Vec::new();
            for (id, o) in &out {
                candidates.extend(o.entries.iter().copied());
                no_return.extend(o.noreturn.iter().map(|f| f.addr));
                pools.extend(o.arm_pool_extents.iter().copied());
                if matches!(*id, "ptrentry" | "calltable" | "sizedend") {
                    vouched.extend(o.entries.iter().copied());
                }
            }
            let verdict = crate::listing::kuna_falseentry::scan(
                &file, &listing, arch, translate, code_space, &candidates, &vouched, &pools, &no_return,
            );
            if !verdict.interior.is_empty() {
                let mut fe_out = AnalysisOutput::default();
                fe_out.interior_entries = verdict.interior.into_keys().collect();
                fe_out.entries = verdict.entries.into_iter().collect();
                out.push(("falseentry", fe_out));
            }
        }
    }
    if let Some(observer) = observer {
        observer(&file, &listing);
    }
    sanitize_all_names(&mut out);
    out
}

/// Build an [`AnalysisCtx`] and run the **deferred** scalar/operand reference-markup
/// pass ([`crate::operand_refs::OperandRefsPass`]), returning its output keyed by
/// the pass id (`"operand_refs"`).
///
/// Like the Listing tier (PR6), this pass must run at the deferred commit point
/// rather than at load: it linear-decodes the executable sections through the
/// engine `Translate`, and the program loadimage is only attached to the engine's
/// `Sleigh` *after* the load-time pass list runs (`set_loader` in
/// `bootstrap_from_object`). A load-time decode would find no bytes (every decode
/// fails). The console calls this from `commit_pending_analysis` (reached at `read
/// symbols`, after `set_loader`), gated on `arch.analysis_operand_refs`
/// (`--option operand_refs on`). `ctx.listing` is `None` — the pass does its own
/// linear decode, independent of the Listing tier (which never populates the data
/// references this pass needs; see `docs/history/listing-tier-design.md` §2.2).
///
/// A parse failure yields an empty output (additive, never fails). Bound to the
/// real-ELF path: the XML datatest path never calls this, so the parity oracles
/// are structurally untouched.
pub fn run_operand_refs(
    bytes: &[u8],
    arch: &Architecture,
) -> AnalysisOutput {
    let Ok(raw) = crate::loadimage_object::parse_object(bytes) else {
        return AnalysisOutput::default();
    };
    // (kuna `relocrebase`, GH-289) This pass scans section bytes and emits
    // address-keyed string/readonly facts, so it takes the same rebased view the
    // load-time list does — otherwise turning it on for a `.o` would reintroduce
    // pre-link addresses at the deferred commit.
    let view = crate::loader::kuna_relocrebase::rebased_view(&raw, bytes);
    let (file, bytes) = crate::loader::kuna_relocrebase::select(raw, bytes, &view);
    let ctx = AnalysisCtx {
        file: &file,
        bytes,
        image: None,
        arch,
        listing: None,
        image_path: None,
    };
    let mut out = crate::operand_refs::OperandRefsPass.run(&ctx);
    if let Some(view) = &view {
        crate::loader::kuna_relocrebase::retain_in_image(&mut out, view);
    }
    out.sanitize_names(symbolnamechars_mode());
    out
}

/// (kuna `widestrings32`) The 4-byte string width alone, for a run with
/// `operand_refs` off: the same linear decode [`run_operand_refs`] does, for the
/// operand targets and table uses the facts weigh, without that pass's own facts.
/// Takes the same rebased view of a relocatable object.
pub fn run_wide_strings32(bytes: &[u8], arch: &Architecture) -> AnalysisOutput {
    run_deferred_object_pass(bytes, arch, crate::operand_refs::wide_strings32_alone)
}

/// Read the original image only after the console has applied the line option.
pub fn run_dwarf_lines(bytes: &[u8], arch: &Architecture) -> AnalysisOutput {
    run_deferred_object_pass(bytes, arch, |ctx| crate::dwarf::DwarfLinesPass.run(ctx))
}

fn run_deferred_object_pass(
    bytes: &[u8],
    arch: &Architecture,
    run: impl FnOnce(&AnalysisCtx<'_>) -> AnalysisOutput,
) -> AnalysisOutput {
    let Ok(raw) = crate::loadimage_object::parse_object(bytes) else {
        return AnalysisOutput::default();
    };
    let view = crate::loader::kuna_relocrebase::rebased_view(&raw, bytes);
    let (file, bytes) = crate::loader::kuna_relocrebase::select(raw, bytes, &view);
    let ctx = AnalysisCtx {
        file: &file,
        bytes,
        image: None,
        arch,
        listing: None,
        image_path: None,
    };
    let mut out = run(&ctx);
    if let Some(view) = &view {
        crate::loader::kuna_relocrebase::retain_in_image(&mut out, view);
    }
    out
}

/// The on-disk path of a load image, for
/// [`AnalysisCtx::image_path`](crate::pass::AnalysisCtx::image_path).
///
/// The load image already carries the name it was opened under (the `LoadImage`
/// `filename` member, which the bootstrap sets to the path the user named), so
/// the single derivation point is here rather than a new argument on every
/// driver entry. `None` when that name does not resolve to an existing file —
/// an in-memory or synthesized image (a test harness, a Ghidra-provided program)
/// has no companion files to find, and a pass must not probe the working
/// directory on the strength of a name that is not a path.
pub fn image_on_disk_path(image: &ObjectLoadImage) -> Option<&std::path::Path> {
    use kuna_sleigh::loadimage::LoadImage;
    let name = image.get_file_name();
    let path = std::path::Path::new(name);
    path.is_file().then_some(path)
}

/// Extract `(addr, name)` for every text/function symbol in the object — the name
/// overlay the Listing seeds its `DiscoveredFunction`s with, so a discovered
/// callee resolves to its real name (e.g. the static `die` wrapper) instead of
/// `sub_<addr>`. `addr` is the code the symbol names, as in the funcsym seeds
/// (`entry::symbol_code`), so an ELFv1 `.name` code symbol drops out where its
/// descriptor symbol names the same code. ASCII/UTF-8 names only (a non-UTF-8 name
/// is skipped).
fn funcsym_names(file: &object::File) -> Vec<(u64, String)> {
    use object::read::{Object, ObjectSymbol};
    use object::SymbolKind;
    let descriptors = crate::loader::elfv1::Descriptors::read(file);
    let mut out: Vec<(u64, String)> = Vec::new();
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        if sym.kind() != SymbolKind::Text {
            continue;
        }
        let addr = crate::entry::symbol_code(file, &descriptors, sym.address());
        if addr == 0 {
            continue;
        }
        if let Ok(name) = sym.name() {
            if !name.is_empty() {
                out.push((addr, name.to_string()));
            }
        }
    }
    let named: std::collections::HashSet<(u64, String)> = out.iter().cloned().collect();
    out.retain(|(addr, name)| !name.strip_prefix('.').is_some_and(|plain| named.contains(&(*addr, plain.to_string()))));
    out
}

/// Parse `bytes` as an object file, build an [`AnalysisCtx`], and run every
/// [`default_passes`] pass, returning the merged [`AnalysisOutput`].
///
/// This keeps `object::File` an internal concern of `kuna-analysis` (the crate
/// that already depends on `object`): the console hands in the image bytes, the
/// opened [`ObjectLoadImage`], and the resolved [`Architecture`], and gets back
/// flat facts to commit. A parse failure yields an empty output (the analyses
/// are additive and never fail — the funcsym stream is committed separately).
pub fn run_default_analyses(
    bytes: &[u8],
    image: &ObjectLoadImage,
    arch: &Architecture,
    translate: &dyn Translate,
) -> AnalysisOutput {
    let Ok(raw) = crate::loadimage_object::parse_object(bytes) else {
        return AnalysisOutput::default();
    };
    // (kuna `relocrebase`, GH-289) A relocatable object is laid out synthetically
    // by the loader, so the raw view's addresses are pre-link ones. Re-present it
    // in the loaded image's address space before any pass reads it; `None` (a
    // linked image, or the gate off) keeps the raw view byte for byte.
    let view = crate::loader::kuna_relocrebase::rebased_view(&raw, bytes);
    let (file, bytes) = crate::loader::kuna_relocrebase::select(raw, bytes, &view);
    // Source-language detection runs once, before pass selection, and shapes the
    // pass list (the kuna analog of `SourceLanguageAnalyzer` running early and
    // gating the language-specific analyzers).
    let compiler = crate::sourcelang::effective_compiler(&file, bytes);
    // Listing/xref tier (design §1.3): built once, before the pass loop, only
    // when `--option listing on` (default-off ⇒ `None` ⇒ no decode work, byte
    // -identical to today). Owned here so it outlives the pass loop, borrowed
    // read-only by every consumer pass via `ctx.listing`.
    let seeds = listing_seeds_for_language(&file, bytes, Some(arch.get_description()));
    let listing = arch
        .analysis_listing
        .then(|| crate::listing::Listing::build_without_image(&file, arch, translate, &seeds));
    let ctx = AnalysisCtx {
        file: &file,
        bytes,
        image: Some(image),
        arch,
        listing: listing.as_ref(),
        image_path: image_on_disk_path(image),
    };
    let format = file.format();
    let mut out = run_analyses(&ctx, &passes_for(compiler, format));
    if let Some(view) = &view {
        crate::loader::kuna_relocrebase::retain_in_image(&mut out, view);
    }
    out.sanitize_names(symbolnamechars_mode());
    out
}

/// Like [`run_default_analyses`], but keep each pass's output keyed by its
/// [`AnalysisPass::id`] instead of merging.
///
/// This is the per-run-gating entry: the console stashes the per-pass split at
/// load and commits only the **enabled** passes' facts at `read symbols` (after
/// the per-pass `--option <id> on|off` flags have been applied). The id is the
/// pass's `id()` string, which doubles as its settable-option name (`kuna-decomp/phases.d/`
/// + `KUNA_OPTION_NAMES`). A parse failure yields an empty list (additive, never
/// fails). Pairs preserve pass order so the commit order is deterministic.
pub fn run_default_analyses_per_pass(
    bytes: &[u8],
    image: &ObjectLoadImage,
    arch: &Architecture,
    translate: &dyn Translate,
) -> Vec<(&'static str, AnalysisOutput)> {
    collect_per_pass(bytes, image, arch, translate, false)
}

/// Keep the line pass's place in merge order. The console retains the image
/// until it knows whether the user requested source comments.
pub fn prepare_console_analyses(
    bytes: &[u8],
    image: &ObjectLoadImage,
    arch: &Architecture,
    translate: &dyn Translate,
) -> Vec<(&'static str, AnalysisOutput)> {
    collect_per_pass(bytes, image, arch, translate, true)
}

fn collect_per_pass(
    bytes: &[u8],
    image: &ObjectLoadImage,
    arch: &Architecture,
    translate: &dyn Translate,
    defer_lines: bool,
) -> Vec<(&'static str, AnalysisOutput)> {
    let Ok(raw) = crate::loadimage_object::parse_object(bytes) else {
        return Vec::new();
    };
    // (kuna `relocrebase`, GH-289) See `run_default_analyses`: a relocatable
    // object is re-presented in the loaded image's address space so every pass
    // below produces an already-rebased fact. `None` ⇒ the raw pre-link view.
    let view = crate::loader::kuna_relocrebase::rebased_view(&raw, bytes);
    let (file, bytes) = crate::loader::kuna_relocrebase::select(raw, bytes, &view);
    let compiler = crate::sourcelang::effective_compiler(&file, bytes);
    // Listing/xref tier (design §1.3): built once, before the pass loop, only
    // when `arch.analysis_listing` (i.e. `--option listing on`). Default-off ⇒
    // `.then(...)` is `None` ⇒ no decode work, `ctx.listing == None`, and the
    // real-ELF bootstrap is byte-identical to today. The `Listing` is owned here
    // (same lifetime shape as `file`), outlives the pass loop, and is borrowed
    // read-only by every consumer pass via `ctx.listing`.
    let seeds = listing_seeds_for_language(&file, bytes, Some(arch.get_description()));
    let listing = arch
        .analysis_listing
        .then(|| crate::listing::Listing::build_without_image(&file, arch, translate, &seeds));
    let ctx = AnalysisCtx {
        file: &file,
        bytes,
        image: Some(image),
        arch,
        listing: listing.as_ref(),
        image_path: image_on_disk_path(image),
    };
    let format = file.format();
    let ambiguous = crate::loader::kuna_mipsabi::ambiguous_imports(&file);
    let mut split: Vec<(&'static str, AnalysisOutput)> = passes_for(compiler, format)
        .iter()
        .filter(|pass| load_pass_enabled(pass.id()))
        .map(|pass| {
            if defer_lines && pass.id() == "dwarf_lines" {
                return (pass.id(), AnalysisOutput::default());
            }
            let mut out = pass.run(&ctx);
            out.exclude_ambiguous_mips_imports(&ambiguous);
            if let Some(view) = &view {
                crate::loader::kuna_relocrebase::retain_in_image(&mut out, view);
            }
            (pass.id(), out)
        })
        .collect();
    sanitize_all_names(&mut split);
    split
}

/// (kuna `symbolnamechars`, GH-340) Sanitize every recovered NAME in a per-pass
/// split, reading the gate once for the whole batch.
///
/// A pass's name is binary-supplied just like a `.symtab` one -- a DWARF
/// `DW_AT_name`, a Go `pclntab` entry, a PDB public symbol -- and reaches emitted
/// C through the same printer, so it is sanitized at the same mint rather than
/// downstream. See [`AnalysisOutput::sanitize_names`].
fn sanitize_all_names(split: &mut [(&'static str, AnalysisOutput)]) {
    let mode = symbolnamechars_mode();
    if mode == kuna_decomp::kuna_symbolnamechars::NameChars::Off {
        return;
    }
    for (_, out) in split.iter_mut() {
        out.sanitize_names(mode);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    /// The names the walk's seeds take sit at the code their symbols name: a Thumb symbol's
    /// value without its mode bit, and an ELFv1 descriptor symbol's code word, where the
    /// descriptor's name stands for its `.name` code symbol.
    #[test]
    fn seed_names_sit_at_the_code_their_symbols_name() {
        let names = |name: &str| {
            let bytes = std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
            funcsym_names(&object::File::parse(&*bytes).unwrap())
        };
        let thumb = names("arm_static_thumb_so_o2_le32");
        assert!(thumb.contains(&(0x1fc, "thumb_first".into())) && thumb.contains(&(0x204, "arm_export".into())), "{thumb:x?}");
        for image in ["elfv1_export_roots_be.so", "elfv1_export_roots_le.so"] {
            let elfv1 = names(image);
            assert!(elfv1.contains(&(0x268, "caller".into())) && elfv1.contains(&(0x298, "pointer".into())), "{image}: {elfv1:x?}");
        }
        let dotted = names("elfv1_symbol_extent_be.so");
        assert!(dotted.contains(&(0x10cc, "dotted".into())) && !dotted.iter().any(|n| n.1 == ".dotted"), "{dotted:x?}");
    }

    use super::*;
    use crate::pass::AnalysisPass;
    use kuna_base::address::Address;
    use kuna_base::error::{KunaError, KunaResult};
    use kuna_sleigh::globalcontext::ContextInternal;
    use kuna_sleigh::loadimage::LoadImage;
    use kuna_sleigh::sleigh::Sleigh;

    struct DummyImage;

    impl LoadImage for DummyImage {
        fn get_file_name(&self) -> &str {
            "dummy"
        }

        fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
            Err(KunaError::data_unavail("dummy"))
        }

        fn get_arch_type(&self) -> Vec<u8> {
            Vec::new()
        }

        fn adjust_vma(&mut self, _adjust: i64) {}
    }

    fn test_arch() -> Architecture {
        let sleigh = Sleigh::new(Box::new(DummyImage), Box::new(ContextInternal::new()));
        Architecture::new("test:LE:32", sleigh)
    }

    fn ids(passes: &[Box<dyn AnalysisPass>]) -> Vec<&'static str> {
        passes.iter().map(|p| p.id()).collect()
    }

    /// The format every existing pass-set test uses as its base. It was chosen
    /// because `rtti` is PE-gated and `objc` is Mach-O-gated, so an ELF carried
    /// neither; since `itaniumrtti` it is no longer format-*neutral* — an ELF
    /// carries exactly that one format-gated pass, which the tests below account
    /// for explicitly.
    const NON_PE: object::BinaryFormat = object::BinaryFormat::Elf;

    #[test]
    fn disabled_dispatch_does_not_invoke_consumer() {
        let calls = Cell::new(0);
        let output = dispatch_if_enabled(false, || {
            calls.set(calls.get() + 1);
            7
        });
        assert_eq!(output, None);
        assert_eq!(calls.get(), 0);

        let output = dispatch_if_enabled(true, || {
            calls.set(calls.get() + 1);
            7
        });
        assert_eq!(output, Some(7));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn listing_consumer_schedule_pairs_each_pass_with_its_option() {
        let mut arch = test_arch();
        arch.analysis_noreturn_disc = false;
        arch.analysis_noreturn_propagate = true;
        arch.analysis_fid = false;
        arch.analysis_itaniumrtti = true;
        arch.analysis_formatstring = kuna_decomp::kuna_formatstring::FormatStringMode::Off;

        let schedule: Vec<(&str, bool)> = listing_consumer_passes(&arch)
            .into_iter()
            .map(|(enabled, pass)| (pass.id(), enabled))
            .collect();

        assert_eq!(
            schedule,
            vec![
                ("noreturn_disc", false),
                ("noreturn_propagate", true),
                ("fid", false),
                ("itaniumrtti", true),
                ("flirt", false),
                ("vftableshape", false),
                ("formatstring", false)
            ]
        );

        // `static` asks for the load-time resolver on x86 and `full` on every
        // target; `off` never does.
        use kuna_decomp::kuna_formatstring::FormatStringMode::{Full, Off, Static};
        for (archid, mode, want) in [
            ("x86:LE:64:default:gcc", Static, true),
            ("x86:LE:64:default:gcc", Full, true),
            ("x86:LE:64:default:gcc", Off, false),
            ("AARCH64:LE:64:v8A:default", Static, false),
            ("AARCH64:LE:64:v8A:default", Full, true),
        ] {
            arch.archid = archid.to_string();
            arch.analysis_formatstring = mode;
            let enabled = listing_consumer_passes(&arch)
                .into_iter()
                .find(|(_, pass)| pass.id() == "formatstring")
                .map(|(enabled, _)| enabled);
            assert_eq!(enabled, Some(want), "{archid} {}", mode.as_str());
        }
    }

    /// `passes_for(Unknown, non-PE)` MUST be exactly today's `default_passes()`
    /// contents — the no-Rust default must never silently drop a pass (the guard the
    /// sourcelang brief calls for).
    #[test]
    fn unknown_matches_default_passes() {
        assert_eq!(ids(&passes_for(Compiler::Unknown, NON_PE)), ids(&default_passes()));
        // Both must still carry the always-on analysis passes.
        let want = ["noreturn_known", "libproto"];
        for id in want {
            assert!(
                ids(&default_passes()).contains(&id),
                "default_passes must include {id}"
            );
        }
    }

    /// Compilers with no language pack select the same pass set. Go carries its
    /// two Go-only passes (the next test), and Rust appends `fatstrrecords`
    /// (the `&str`-record string pass) then `panicloc` (the panic `Location`
    /// records) — exactly two passes, at the end, so the base set is
    /// byte-identical underneath.
    #[test]
    fn non_go_compilers_have_same_pass_ids() {
        let base = ids(&passes_for(Compiler::Gcc, NON_PE));
        for c in [Compiler::Clang, Compiler::Unknown] {
            assert_eq!(ids(&passes_for(c, NON_PE)), base, "{c:?} pass ids must match the base set");
        }
        // Swift adds its metadata pass after the base (the next test but one).
        let swift = ids(&passes_for(Compiler::Swift, NON_PE));
        assert_eq!(&swift[..base.len()], &base[..], "Swift set is the base set + extras");
        let rust = ids(&passes_for(Compiler::Rustc, NON_PE));
        assert_eq!(&rust[..base.len()], &base[..], "Rust set is the base set + extras");
        assert_eq!(&rust[base.len()..], &["fatstrrecords", "panicloc"], "Rust appends the record and Location passes");
        // No compiler without a string-record arm carries the record pass
        // (Go carries it too — the next test), and only Rust the Location pass.
        for c in [Compiler::Gcc, Compiler::Clang, Compiler::Swift, Compiler::Unknown, Compiler::Go] {
            let set = ids(&passes_for(c, NON_PE));
            assert!(c == Compiler::Go || !set.contains(&"fatstrrecords"), "{c:?} must not carry fatstrrecords");
            assert!(!set.contains(&"panicloc"), "{c:?} must not carry panicloc");
        }
    }

    /// The Go pass set is exactly the base set plus the four Go-arm passes:
    /// `fatstrrecords` (the string-record pass's Go arm), then `gonoreturn`
    /// (the pclntab no-return list), then `gotypes` (the runtime-type
    /// harvest), then `gopclntab` (the function-name recovery, keeping its
    /// appended-last contract); no other compiler carries the Go-only ones.
    #[test]
    fn go_adds_only_the_four_go_passes() {
        let base = ids(&passes_for(Compiler::Gcc, NON_PE));
        let go = ids(&passes_for(Compiler::Go, NON_PE));
        assert_eq!(&go[..base.len()], &base[..], "Go set is the base set + extras");
        assert_eq!(go.last(), Some(&"gopclntab"), "Go appends the gopclntab pass last");
        assert_eq!(go.get(go.len() - 2), Some(&"gotypes"), "gotypes precedes gopclntab");
        assert_eq!(go.get(go.len() - 3), Some(&"gonoreturn"), "gonoreturn precedes gotypes");
        assert_eq!(go.get(go.len() - 4), Some(&"fatstrrecords"), "the record pass opens the Go block");
        assert_eq!(go.len(), base.len() + 4, "Go adds exactly four passes");
        // No non-Go compiler carries the Go-only passes.
        for c in [Compiler::Gcc, Compiler::Rustc, Compiler::Clang, Compiler::Swift, Compiler::Unknown] {
            let set = ids(&passes_for(c, NON_PE));
            assert!(!set.contains(&"gopclntab"), "{c:?} must not carry gopclntab");
            assert!(!set.contains(&"gonoreturn"), "{c:?} must not carry gonoreturn");
            assert!(!set.contains(&"gotypes"), "{c:?} must not carry gotypes");
        }
    }

    /// The MSVC RTTI pass (`rtti`) is registered ONLY on a PE image — never on a
    /// non-PE one — so a non-PE pass set is byte-identical to before the pass
    /// existed (the parity-safety contract).
    #[test]
    fn rtti_pass_is_pe_gated() {
        // PE: the rtti pass is appended (after any compiler-specific extras; the
        // `pdb` pass follows it, so rtti is no longer strictly last).
        let pe = ids(&passes_for(Compiler::Clang, object::BinaryFormat::Pe));
        assert!(pe.contains(&"rtti"), "PE pass set must carry the rtti pass");
        // Non-PE: never carried, for every format + compiler.
        for fmt in [object::BinaryFormat::Elf, object::BinaryFormat::MachO, object::BinaryFormat::Coff] {
            for c in [Compiler::Gcc, Compiler::Clang, Compiler::Go, Compiler::Unknown] {
                assert!(
                    !ids(&passes_for(c, fmt)).contains(&"rtti"),
                    "{c:?}/{fmt:?} must not carry rtti"
                );
            }
        }
    }

    /// `image_on_disk_path` reports a load image's path only when that name is
    /// really a file: a synthesized image name must not make a companion-file
    /// search (the `pdb` sidecar tiers) probe the working directory.
    #[test]
    fn image_on_disk_path_needs_a_real_file() {
        let bin = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pdb_prog.exe");
        let bytes = std::fs::read(bin).expect("read the PE fixture");
        let real = ObjectLoadImage::from_bytes(bin, &bytes).expect("load the PE");
        assert_eq!(image_on_disk_path(&real), Some(std::path::Path::new(bin)));

        let synthetic = ObjectLoadImage::from_bytes("ghidra_program", &bytes)
            .expect("the same bytes under a name that is not a path");
        assert_eq!(image_on_disk_path(&synthetic), None);
    }

    /// The Itanium RTTI pass (`itaniumrtti`) is registered ONLY on an ELF or
    /// Mach-O image, the two formats of the GCC/Clang C++ ABI, as the Microsoft
    /// ABI is a PE one, so a PE or COFF pass set is byte-identical to before it existed.
    /// It precedes the Go `gopclntab` pass so that pass keeps its "appended last"
    /// contract on a Go ELF.
    #[test]
    fn itaniumrtti_pass_is_elf_and_macho_gated() {
        for c in [Compiler::Gcc, Compiler::Clang, Compiler::Go, Compiler::Unknown] {
            for fmt in [object::BinaryFormat::Elf, object::BinaryFormat::MachO] {
                assert!(
                    ids(&passes_for(c, fmt)).contains(&"itaniumrtti"),
                    "{c:?}/{fmt:?} must carry itaniumrtti"
                );
            }
            for fmt in [object::BinaryFormat::Pe, object::BinaryFormat::Coff] {
                assert!(
                    !ids(&passes_for(c, fmt)).contains(&"itaniumrtti"),
                    "{c:?}/{fmt:?} must not carry itaniumrtti"
                );
            }
        }
        // It never displaces `gopclntab` from the end of a Go ELF's pass list.
        let go = ids(&passes_for(Compiler::Go, object::BinaryFormat::Elf));
        assert_eq!(go.last(), Some(&"gopclntab"));
    }

    /// The import-slot binding pass (`peimportcall`) is registered only where a
    /// loader exposes typed import-pointer slots: PE/COFF and Mach-O.
    #[test]
    fn peimportcall_pass_is_pe_coff_macho_gated() {
        for c in [Compiler::Gcc, Compiler::Clang, Compiler::Go, Compiler::Unknown] {
            for fmt in [
                object::BinaryFormat::Pe,
                object::BinaryFormat::Coff,
                object::BinaryFormat::MachO,
            ] {
                assert!(
                    ids(&passes_for(c, fmt)).contains(&"peimportcall"),
                    "{c:?}/{fmt:?} must carry peimportcall"
                );
            }
            for fmt in [object::BinaryFormat::Elf, object::BinaryFormat::Wasm] {
                assert!(
                    !ids(&passes_for(c, fmt)).contains(&"peimportcall"),
                    "{c:?}/{fmt:?} must not carry peimportcall"
                );
            }
        }
    }

    /// Debug metadata passes stay PE-only; PDB names precede CVF names.
    #[test]
    fn pdb_pass_is_pe_gated() {
        let pe = ids(&passes_for(Compiler::Clang, object::BinaryFormat::Pe));
        assert!(pe.contains(&"pdb"), "PE pass set must carry the pdb pass");
        assert_eq!(
            pe[pe.len() - 4..],
            ["pdb", "pdbinterior", "cvftrace", "cvftrace_lines"],
            "PDB metadata precedes CVF metadata"
        );
        // A PE carries BOTH the rtti and pdb metadata passes (rtti then pdb).
        let rtti_i = pe.iter().position(|&p| p == "rtti");
        let pdb_i = pe.iter().position(|&p| p == "pdb");
        assert!(rtti_i < pdb_i, "rtti precedes pdb on a PE");
        // Non-PE: never carried, for every format + compiler.
        for fmt in [object::BinaryFormat::Elf, object::BinaryFormat::MachO, object::BinaryFormat::Coff] {
            for c in [Compiler::Gcc, Compiler::Clang, Compiler::Go, Compiler::Unknown] {
                let set = ids(&passes_for(c, fmt));
                assert!(!set.contains(&"pdb"), "{c:?}/{fmt:?} must not carry pdb");
                assert!(!set.contains(&"pdbinterior"), "{c:?}/{fmt:?} must not carry pdbinterior");
                assert!(!set.contains(&"cvftrace"), "{c:?}/{fmt:?} must not carry cvftrace");
                assert!(!set.contains(&"cvftrace_lines"), "{c:?}/{fmt:?} must not carry cvftrace_lines");
            }
        }
    }

    /// The `objc` pass is registered ONLY for a Mach-O binary (the Mach-O-format
    /// gate, like `gopclntab`'s Go gate): a Mach-O target carries it and every
    /// other format omits it.
    #[test]
    fn objc_pass_registered_only_for_macho() {
        let elf = ids(&passes_for(Compiler::Clang, object::BinaryFormat::Elf));
        let macho = ids(&passes_for(Compiler::Clang, object::BinaryFormat::MachO));
        assert!(!elf.contains(&"objc"), "ELF must not carry the objc pass");
        assert!(macho.contains(&"objc"), "Mach-O must carry the objc pass");
        // Compare the format-neutral base after dropping each format's gated
        // additions: `elfgotimports` for ELF and `peimportcall`, `authptrcall`,
        // `stubbinds`, `cfstrings`, `objc` and `machodataslots` for Mach-O. Both carry `itaniumrtti`.
        let elf_neutral: Vec<&str> = elf
            .iter()
            .copied()
            .filter(|&p| p != "elfgotimports")
            .collect();
        let macho_neutral: Vec<&str> = macho
            .iter()
            .copied()
            .filter(|&p| !matches!(p, "peimportcall" | "authptrcall" | "stubbinds" | "cfstrings" | "objc" | "machodataslots"))
            .collect();
        assert_eq!(
            macho_neutral, elf_neutral,
            "Mach-O and ELF must share the same format-neutral pass base"
        );
        assert_eq!(macho.last(), Some(&"objc"), "objc is appended last");
        // No non-Mach-O format carries it.
        for f in [object::BinaryFormat::Elf, object::BinaryFormat::Pe, object::BinaryFormat::Coff] {
            assert!(!ids(&passes_for(Compiler::Clang, f)).contains(&"objc"), "{f:?} must not carry objc");
        }
    }

    /// The Swift metadata pass is registered only for a Swift image in one of
    /// the two formats Swift ships in (Mach-O, ELF), after every format block,
    /// and for no other compiler or format.
    #[test]
    fn swiftmetadata_pass_registered_for_swift_macho_and_elf_only() {
        for f in [object::BinaryFormat::MachO, object::BinaryFormat::Elf] {
            let swift = ids(&passes_for(Compiler::Swift, f));
            assert_eq!(swift.last(), Some(&"swiftmetadata"), "{f:?}: swiftmetadata is appended last");
            let base = ids(&passes_for(Compiler::Clang, f));
            assert_eq!(&swift[..base.len()], &base[..], "{f:?}: the Swift set is the base set + swiftmetadata");
            assert_eq!(swift.len(), base.len() + 1);
        }
        for f in [object::BinaryFormat::Pe, object::BinaryFormat::Coff] {
            assert!(!ids(&passes_for(Compiler::Swift, f)).contains(&"swiftmetadata"), "{f:?} must not carry swiftmetadata");
        }
        for c in [Compiler::Gcc, Compiler::Clang, Compiler::Rustc, Compiler::Go, Compiler::Unknown] {
            assert!(!ids(&passes_for(c, NON_PE)).contains(&"swiftmetadata"), "{c:?} must not carry swiftmetadata");
        }
    }

    /// The arch-marker passes are registered (always-on): ARM `TMode` painting,
    /// MIPS `$gp` (`t9`) recovery, and MIPS16 `ISA_MODE` painting. All gate
    /// internally on their architecture, so listing them here is safe on every
    /// binary.
    #[test]
    fn arch_marker_passes_registered() {
        let d = ids(&default_passes());
        assert!(d.contains(&"arm_markers"), "arm_markers must be registered");
        assert!(d.contains(&"mips_gp"), "mips_gp must be registered");
        assert!(d.contains(&"mips_isa"), "mips_isa must be registered");
    }
}
