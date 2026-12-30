//! (kuna) `elfmain` — name the ELF routine crt1 hands to `__libc_start_main`
//! `main`, and declare it `int main(int argc, char **argv, char **envp)`
//! (P1 program prep).
//!
//! kuna already finds this address. Entry-discovery oracle 4 decodes the
//! `_start` → `__libc_start_main(main, …)` idiom on x86-64, AArch64, ARM and
//! RISC-V and seeds the recovered VMA as a function entry — but address-only, so
//! on a stripped ELF the program's own starting point arrives in the inventory
//! as one more `sub_<addr>`, with whatever prototype reading its body alone
//! produces. On `fmt` built `-O2` and stripped that is
//! `unsigned long sub_26a0(int a0,char **a1)`: the two slots exist because this
//! `main` happens to read them, their widths are right, and everything an agent
//! actually wants — which function this is, that `a0` counts the strings `a1`
//! points at, that the value handed back is the process exit status — is absent.
//!
//! The container states all of it. The C runtime's contract is that the first
//! argument to `__libc_start_main` is `main`, and what that runtime then calls
//! is `main(argc, argv, envp)`. So this pass applies two things that come
//! from the same fact, exactly as its Mach-O counterpart
//! [`super::kuna_machomain`] applies them from `LC_MAIN`:
//!
//! - the **name** `main`, through the `entry_names` overlay the commit boundary
//!   already consults for the `_INIT_<i>`/`_DT_INIT` names;
//! - the **prototype** `int main(int argc, char **argv, char **envp)`, parked
//!   by that name.
//!
//! The return type is the half body-driven recovery can never supply: `main`'s
//! value is consumed by `__libc_start_main`, outside the image, so kuna types it
//! from the widest register write it can see and prints `unsigned long`. The
//! parameters are the half it supplies only by accident — a `main` that ignores
//! its arguments reads neither argument register and is declared `void(void)`,
//! and one that reads only `argc` declares one anonymous slot.
//!
//! ## Why three parameters and not two
//!
//! glibc's `__libc_start_main` calls `main(argc, argv, envp)`, and the third
//! argument is declared here even though most programs ignore it. The two-
//! argument form is not a smaller version of the same claim — because the
//! prototype is applied LOCKED, declaring two parameters asserts that there is
//! no third one, and on a `main` that does read `envp` that assertion deletes a
//! live parameter: the entry value stops being an input, the read becomes an
//! uninitialised local, and the emitted C passes that undefined local on. The
//! in-repo ARM fixture `armlibcmain_le32` @0x103dc is one — it forwards its
//! third argument register straight to `__printf_chk` — and the two-argument
//! form rendered `unsigned int v4; // r2` with no assignment anywhere, still
//! passed as `__printf_chk(2,"…",v4,0)`.
//!
//! Nothing readable at load time separates the two cases. That fixture's `main`
//! never touches `r2`: it sets up `r0`/`r1`, branches to `__printf_chk`, and the
//! only evidence that `r2` carries a value is the CALLEE's signature. A body
//! walk looking for a read of the third argument register sees nothing there and
//! nothing in a `main` that truly ignores `envp`, so it cannot tell them apart —
//! and the two mistakes are not symmetric. An `envp` the program ignores is one
//! unused parameter in a declaration that is true of every hosted C program;
//! an `envp` dropped from a program that uses it is wrong output. So the
//! declaration the C runtime actually makes is the one applied on the stripped
//! path. An image that keeps its symbol table is declared differently (see
//! below): only as many parameters as its own analysis recovers.
//!
//! ## What the lock costs
//!
//! The lock cuts the other way too. A `main` whose body reads an argument
//! register PAST the third keeps that read only while the signature is
//! body-driven: an undefined register read has nowhere else to go, so recovery
//! makes it a parameter and fills in the slots before it to reach it. Declaring
//! the three real ones takes that away, and the value goes one of two ways --
//! dropped from the call site it was being handed to, or, when the body stores
//! it, declared as a local that nothing assigns. The in-repo fixture
//! `elfmainextra_x86_64` @0x1026 shows both at once, and the corpus says how
//! often: 27 of the 610 stripped decbench ELFs whose `main` this pass names
//! recover more than three parameters from the body.
//!
//! None of those extra slots is a real parameter -- the runtime passes three.
//! On the two loudest cases, openssh `sftp` -O2 @0x5250 and shadow `login` -O2
//! @0x3d20, the unstripped twin's DWARF declares `int main(int argc, char
//! **argv)` for both, and the `r8`/`r9` the body forwards to a variadic call
//! site is an undefined read on the path kuna sees. So the lock does not delete
//! a parameter that exists; it stops rendering an undefined read as one. Both
//! shapes are pinned (`tests/stages/kuna-elfmain.xml` #5-#8,
//! `tests/cli/elf-main-extra-register-args.json`), so whichever way call-site
//! argument recovery fixes them, it shows up as a test move.
//!
//! ## Where the address comes from
//!
//! [`super::libc_start_main_target`] — oracle 4 itself, unchanged, so this pass
//! never decodes an instruction of its own and can never disagree with the entry
//! the discovery set already contains. Its ARM arm is written around the
//! `R_ARM_RELATIVE` that relocates crt1's GOT slot, which a non-PIE ARM32
//! executable does not carry; [`super::kuna_armlibcmain`] is the arm that reads
//! that value out of the image instead, and it already names its result `main`.
//! This pass therefore consults it as a second source **for the prototype only**
//! — the entry and the name stay that pass's own.
//!
//! Oracle 4 does not read an i386 `_start`, and its x86-64 arm matches an
//! argument-setup encoding and a following `call`, which is evidence enough to
//! add a function entry but not to assert that the function is the C `main`. The
//! C runtime's own name is, and a stripped static image does not have it. On
//! x86 and x86-64, [`ElfStartupMainPass`] decodes `_start` where either is
//! missing and takes `main` from what it passes: the address of a function in
//! front of the initial stack's `argc` and `argv` ([`super::kuna_startupargs`]).
//!
//! ## What it refuses
//!
//! - a non-ELF image (Mach-O is `machomain`'s, PE is
//!   [`super::kuna_entrymainproto`]'s);
//! - any other image with no symbol spelled `__libc_start_main`, whose `main`
//!   (if it names one) may be a bare-metal routine called with nothing in its
//!   argument registers;
//! - a recovered address equal to `_start` itself, or outside every executable
//!   section;
//! - an address that already carries a function symbol other than `main`,
//!   whose name stays.
//!
//! ## An image that names its own `main`
//!
//! An executable that keeps its symbol table names the function `main` from its
//! own `.symtab`, and that name wins, but the declaration did not come with it:
//! the in-tree `elfmainnamed_x86_64` fixture prints `unsigned int main(int
//! a0,struct_0 *a1)`, with `score(a1->field_0x8)` where its source says
//! `score(argv[1])`. crt1 references `main` by name and the static linker
//! resolves it to the image's defined `main`, so in an image that names
//! `__libc_start_main` that function IS the routine the runtime calls, whether
//! or not oracle 4 can read `_start` (it has no i386 or MIPS arm).
//!
//! The declaration must not change what the analysis finds, only name and type
//! it, and nothing readable here says how many parameters that is: a `main` that
//! passes `argc` and `argv` straight to its first call reads them only through
//! that call, and a declared parameter is a locked input the analysis hands to
//! the next call even where the body never reads it. So the pass parks the full
//! declaration through `AnalysisOutput::main_decl_at` (by ADDRESS, a Thumb
//! symbol's mode bit cleared), the commit keeps it off the symbol
//! (`Architecture::elfmain_main_decl`), and the drive applies it inside `main`'s
//! own analysis ([`kuna_decomp::kuna_elfmaindecl`]): only the `int` return is
//! locked, and a recovered parameter takes its runtime name and type only when
//! the inputs the body reads in parameter storage are exactly the first k runtime
//! arguments. A prototype any other stream parks on `main` (DWARF) is used instead.
//! Refused where the image spells `main` at two addresses or as anything but a
//! defined function, where oracle 4 decodes a different address, and on
//! anything but an executable (`ET_EXEC`, or an `ET_DYN` with a program
//! interpreter or `DF_1_PIE`), so a `.so` that exports `main` is left alone.
//!
//! Like every other analysis pass the facts are computed at LOAD and COMMITTED
//! only when the gate is on, so `--option elfmain off` restores the
//! `sub_<addr>` / width-only form exactly.

use kuna_decomp::dtype::type_metatype;
use kuna_decomp::fspec::PrototypePieces;
use object::read::{Object, ObjectSymbol};

use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase};

use super::kuna_startupargs::{elf_main, Startup};
use super::{executable_sections, existing_function_addrs, in_executable_section};

/// The name the C runtime's contract licenses for `__libc_start_main`'s first
/// argument.
const MAIN: &str = "main";

/// The C runtime entry whose presence says the image's `_start` is a crt1.
const LIBC_START_MAIN: &[u8] = b"__libc_start_main";

/// (kuna) The ELF libc-start `main` naming + prototype pass (`elfmain`).
///
/// Registered like every other analysis pass and computed at LOAD; the commit
/// boundary applies the name and the one prototype only when
/// `--option elfmain on` (the default) lets this pass's output through the gate.
pub struct ElfMainPass;

impl AnalysisPass for ElfMainPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "elfmain"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        let Some((vma, source)) = main_claim(ctx.file, ctx.bytes) else {
            return out;
        };
        if source == Source::Decoded {
            // The name rides the `entry_names` overlay, which the commit consults
            // for VMAs in `entries`. Oracle 4 already discovers this address, but
            // emitting it here too keeps the name from silently evaporating if
            // that oracle is off or filters it.
            out.entries.push(vma);
            out.entry_names.push((vma, MAIN.to_string()));
        }
        if let Some(pieces) = main_prototype(ctx) {
            // An image's own `main` takes the declaration by address, under any
            // the image states itself; the name this pass or `armlibcmain`
            // installs takes it by that name, so the entry stays that pass's.
            match source {
                Source::Symbol => out.main_decl_at.push((vma, pieces)),
                Source::Decoded | Source::ArmLibcMain => out.prototypes.push(pieces),
            }
        }
        out
    }
}

/// The half of `elfmain` that decodes `_start`, for a stripped x86 image that
/// names no runtime or whose `_start` oracle 4 does not read (i386). It runs at
/// the commit, when the decoder is ready, and only where [`ElfMainPass`] claims
/// nothing.
pub struct ElfStartupMainPass;

impl AnalysisPass for ElfStartupMainPass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "elfmain"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        if let Some(vma) = startup_main(ctx) {
            out.entries.push(vma);
            out.entry_names.push((vma, MAIN.to_string()));
            out.prototypes.extend(main_prototype(ctx));
        }
        out
    }
}

/// The `main` the code at the entry point passes to the C runtime, under the same
/// refusals as [`main_claim`].
fn startup_main(ctx: &AnalysisCtx) -> Option<u64> {
    use object::Architecture as A;
    let (file, bytes) = (ctx.file, ctx.bytes);
    if file.format() != object::BinaryFormat::Elf
        || !matches!(file.architecture(), A::X86_64 | A::I386)
        || !is_executable(file, bytes)
        || scan_runtime_names(file).1 != MainSymbol::Absent
        || main_claim(file, bytes).is_some()
    {
        return None;
    }
    let execs = executable_sections(file);
    let entry = file.entry();
    // A GOT slot's pointer: what its relocation makes it, or the word the linker
    // left in an image that is not relocated.
    let relocated = super::relative_targets(file);
    let pointer = |slot: u64| {
        relocated.get(&slot).copied().or_else(|| {
            let (base, bytes) = super::section_bytes_containing(file, slot)?;
            let width = if file.is_64() { 8 } else { 4 };
            let word = bytes.get((slot - base) as usize..)?.get(..width)?;
            Some(word.iter().rev().fold(0, |value, &byte| value << 8 | u64::from(byte)))
        })
    };
    let startup = Startup {
        translate: ctx.arch.translate(),
        code_space: ctx.arch.manage().get_default_code_space()?,
        wide: file.is_64(),
        entry,
        local: &|at| in_executable_section(&execs, at),
        slot: &|_| None,
    };
    let vma = elf_main(&startup, &pointer)?;
    (vma != entry && existing_function_addrs(file, bytes).binary_search(&vma).is_err()).then_some(vma)
}

/// Where the address of the claimed `main` came from, which decides who names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// Oracle 4's decode of `_start`; this pass names it.
    Decoded,
    /// [`super::kuna_armlibcmain`], which names it.
    ArmLibcMain,
    /// The image's own symbol `main`.
    Symbol,
}

/// The VMA crt1 hands `__libc_start_main`, once every refusal in the module
/// header has been applied, with where it came from. `None` means this pass
/// contributes nothing and the commit is byte-identical to before.
fn main_claim(file: &object::File, bytes: &[u8]) -> Option<(u64, Source)> {
    if file.format() != object::BinaryFormat::Elf {
        return None;
    }
    // One pass over the symbol names, cheaper than the decode below.
    let (names_runtime, main_symbol) = scan_runtime_names(file);
    if !names_runtime {
        return None;
    }
    let entry = file.entry();
    let decoded = match super::libc_start_main_target(file, entry) {
        Some(vma) => Some((vma, Source::Decoded)),
        // The non-PIE ARM32 shape oracle 4's relocation cross-check cannot see.
        // That pass emits the entry and the name; only the prototype is added
        // here, parked on the `main` it installs.
        None => super::kuna_armlibcmain::main_vma(file, bytes).map(|vma| (vma, Source::ArmLibcMain)),
    };
    let (vma, source) = match main_symbol {
        MainSymbol::Ambiguous => return None,
        // The link resolved crt1's reference to `main` to this symbol, so it is
        // the routine `__libc_start_main` calls whether or not the decode above
        // could read `_start`; a decode that names a different address is
        // conflicting evidence, and nothing is claimed.
        MainSymbol::At(symbol) => match decoded {
            Some((vma, _)) if vma != symbol => return None,
            // A shared object can export a function spelled `main`
            // (an LD_PRELOAD shim, a plugin) that no runtime calls as the C
            // program entry, so the symbol case is an executable's alone.
            _ if !is_executable(file, bytes) => return None,
            _ => (symbol, Source::Symbol),
        },
        MainSymbol::Absent => decoded?,
    };
    if vma == 0 || vma == entry & !1 {
        return None;
    }
    if !matches!(main_symbol, MainSymbol::At(_)) {
        if !in_executable_section(&executable_sections(file), vma) {
            return None;
        }
        // A named entry has a better name coming from whatever named it.
        if existing_function_addrs(file, bytes).binary_search(&vma).is_ok() {
            return None;
        }
    }
    Some((vma, source))
}

/// Is this ELF an executable rather than a shared library -- an `ET_EXEC`, or
/// an `ET_DYN` that is a PIE executable (it carries a program interpreter or
/// declares `DF_1_PIE`)? A plain `ET_DYN` shared object is not, so a `.so` that
/// happens to export `main` is left alone.
fn is_executable(file: &object::File, bytes: &[u8]) -> bool {
    match file.kind() {
        object::ObjectKind::Executable => true,
        // A PIE executable is an `ET_DYN` that carries a program interpreter or
        // declares `DF_1_PIE`; a plain shared object has neither.
        object::ObjectKind::Dynamic => has_interp_or_pie(bytes),
        _ => false,
    }
}

/// `e_type == ET_EXEC`, a `PT_INTERP` program header (a PIE executable has a
/// program interpreter; a shared library does not), or a dynamic section whose
/// `DT_FLAGS_1` sets `DF_1_PIE` (a static-pie, which has no interpreter). A small
/// manual ELF walk over the image bytes, so a `.so` exporting `main` is rejected.
fn has_interp_or_pie(bytes: &[u8]) -> bool {
    let rd16 = |b: &[u8], off: usize, le: bool| -> Option<u16> {
        let v = b.get(off..off + 2)?;
        Some(if le { u16::from_le_bytes([v[0], v[1]]) } else { u16::from_be_bytes([v[0], v[1]]) })
    };
    let rd32 = |b: &[u8], off: usize, le: bool| -> Option<u32> {
        let v = b.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([v[0], v[1], v[2], v[3]])
        } else {
            u32::from_be_bytes([v[0], v[1], v[2], v[3]])
        })
    };
    let rd64 = |b: &[u8], off: usize, le: bool| -> Option<u64> {
        let v = b.get(off..off + 8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(v);
        Some(if le { u64::from_le_bytes(a) } else { u64::from_be_bytes(a) })
    };
    const ET_EXEC: u16 = 2;
    const PT_INTERP: u32 = 3;
    const PT_DYNAMIC: u32 = 2;
    const DT_FLAGS_1: u64 = 0x6fff_fffb;
    const DF_1_PIE: u64 = 0x0800_0000;
    (|| {
        if bytes.get(0..4)? != b"\x7fELF" {
            return None;
        }
        let is64 = *bytes.get(4)? == 2;
        let le = *bytes.get(5)? == 1;
        if rd16(bytes, 16, le)? == ET_EXEC {
            return Some(true);
        }
        let (phoff, phentsz_off, phnum_off) =
            if is64 { (rd64(bytes, 32, le)? as usize, 54, 56) } else { (rd32(bytes, 28, le)? as usize, 42, 44) };
        let phentsz = rd16(bytes, phentsz_off, le)? as usize;
        let phnum = rd16(bytes, phnum_off, le)? as usize;
        for i in 0..phnum {
            let base = phoff.checked_add(i.checked_mul(phentsz)?)?;
            match rd32(bytes, base, le)? {
                PT_INTERP => return Some(true),
                // A static-pie has no interpreter; its `DT_FLAGS_1` says `DF_1_PIE`.
                PT_DYNAMIC => {
                    let (off, filesz, ent) = if is64 {
                        (rd64(bytes, base + 8, le)? as usize, rd64(bytes, base + 32, le)? as usize, 16)
                    } else {
                        (rd32(bytes, base + 4, le)? as usize, rd32(bytes, base + 16, le)? as usize, 8)
                    };
                    for d in (off..off.saturating_add(filesz)).step_by(ent) {
                        let (tag, val) = if is64 {
                            (rd64(bytes, d, le)?, rd64(bytes, d + 8, le)?)
                        } else {
                            (u64::from(rd32(bytes, d, le)?), u64::from(rd32(bytes, d + 4, le)?))
                        };
                        if tag == 0 {
                            break;
                        }
                        if tag == DT_FLAGS_1 && val & DF_1_PIE != 0 {
                            return Some(true);
                        }
                    }
                }
                _ => {}
            }
        }
        Some(false)
    })()
    .unwrap_or(false)
}

/// What an image's symbol tables say about a function spelled `main`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainSymbol {
    /// Nothing is spelled `main`.
    Absent,
    /// Every symbol spelled `main` is a defined function at this one address
    /// (Thumb bit cleared), so the by-name prototype park can only land there.
    At(u64),
    /// Two addresses, an undefined reference, or a `main` that is not a
    /// function: the by-name park could land on the wrong one.
    Ambiguous,
}

/// `(the image names __libc_start_main, what it says about main)`, from one
/// pass over the static and dynamic symbol names.
///
/// The first is the evidence that `_start` really is a glibc crt1, and so that
/// its first argument is `main` rather than whatever a hand-rolled entry point
/// puts in that register. The second is how a non-stripped ELF says which
/// function that is. The GNU version suffix is stripped because a versioned
/// import spells the name `__libc_start_main@GLIBC_2.34`.
fn scan_runtime_names(file: &object::File) -> (bool, MainSymbol) {
    let mut runtime = false;
    let mut main = MainSymbol::Absent;
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        let Ok(name) = sym.name_bytes() else { continue };
        if name == MAIN.as_bytes() {
            let defined = !sym.is_undefined() && sym.kind() == object::SymbolKind::Text;
            let addr = super::thumb_masked(file, sym.address());
            main = match main {
                MainSymbol::Absent if defined && addr != 0 => MainSymbol::At(addr),
                MainSymbol::At(seen) if defined && seen == addr => main,
                _ => MainSymbol::Ambiguous,
            };
        } else if !runtime && crate::loader::elf_plt::strip_version(name) == LIBC_START_MAIN {
            runtime = true;
        }
    }
    (runtime, main)
}

/// `int main(int argc, char **argv, char **envp)` — the declaration the C
/// runtime's call licenses. On the stripped path all three are locked; on the
/// symbol-named path the commit truncates this to the arity the body reads
/// (see the module header).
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
        intypes: vec![int4, std::rc::Rc::clone(&charpp), charpp],
        innames: vec!["argc".to_string(), "argv".to_string(), "envp".to_string()],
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

    fn claim(name: &str) -> Option<(u64, Source)> {
        let bytes = fixture(name);
        let file = object::File::parse(bytes.as_slice()).unwrap_or_else(|e| panic!("{name}: {e}"));
        main_claim(&file, bytes.as_slice())
    }

    /// The headline, in both link models: crt1 hands `main` over as a
    /// PC-relative `lea` in a PIE and as a bare immediate in an `ET_EXEC`, and
    /// the claim is the same either way.
    #[test]
    fn claims_the_libc_start_main_argument_of_a_stripped_elf() {
        // PIE: `lea rdi,[rip+0x286]` at 0x1178.
        assert_eq!(claim("stripped_dynamic_x86_64"), Some((0x1405, Source::Decoded)));
        // ET_EXEC: `mov rdi,0x40137a` at 0x401188.
        assert_eq!(claim("eh_lsda_x86_64"), Some((0x40137a, Source::Decoded)));
    }

    /// The same decode on the other three architectures oracle 4 covers, so the
    /// pass is not an x86-64 feature with three dead arms.
    #[test]
    fn claims_it_on_every_architecture_oracle_4_decodes() {
        assert_eq!(claim("entrymain_aarch64"), Some((0x714, Source::Decoded)));
        assert_eq!(claim("entrymain_riscv64"), Some((0x608, Source::Decoded)));
        assert_eq!(claim("entrymain_arm"), Some((0x4d8, Source::Decoded)));
    }

    /// The fixture that carries the cost documented in the module header: a
    /// `main` reading argument registers past the third still claims this pass.
    #[test]
    fn claims_a_main_that_reads_registers_past_the_third() {
        assert_eq!(claim("elfmainextra_x86_64"), Some((0x1026, Source::Decoded)));
    }

    /// The non-PIE ARM32 shape oracle 4 cannot see: `armlibcmain` owns the entry
    /// and the name, so only the prototype is contributed here.
    #[test]
    fn contributes_only_the_prototype_on_the_non_pie_arm_shape() {
        assert_eq!(claim("armlibcmain_le32"), Some((0x103dc, Source::ArmLibcMain)));
        assert_eq!(claim("armlibcmain_got_le32"), Some((0x10518, Source::ArmLibcMain)));
    }

    /// An un-stripped image names `main` itself, and that name stays: the pass
    /// contributes only the prototype, on the symbol the link resolved crt1's
    /// reference to, whether or not oracle 4 can read `_start`.
    #[test]
    fn declares_an_image_that_names_its_own_main() {
        assert_eq!(claim("fmt_x86_64"), Some((0x401136, Source::Symbol)), "ET_EXEC, not stripped");
        assert_eq!(claim("cet_pie_x86_64"), Some((0x1405, Source::Symbol)), "PIE, not stripped");
        assert_eq!(claim("fmt_aarch64"), Some((0x754, Source::Symbol)), "AArch64 PIE");
        assert_eq!(claim("plt_aarch64"), Some((0x400604, Source::Symbol)), "AArch64 ET_EXEC");
        assert_eq!(claim("fmt_arm"), Some((0x504, Source::Symbol)), "Thumb PIE, the symbol's mode bit cleared");
        assert_eq!(claim("fmt_riscv64"), Some((0x668, Source::Symbol)), "RISC-V PIE");
        assert_eq!(claim("i386_pie_nl"), Some((0x1190, Source::Symbol)), "i386 PIE, which oracle 4 does not decode");
        assert_eq!(claim("mips_gp_le32"), Some((0x400704, Source::Symbol)), "MIPS, which oracle 4 does not decode");
    }

    /// Structurally inert off ELF, and on an ELF that never names the C runtime
    /// entry the claim rests on.
    #[test]
    fn contributes_nothing_without_the_libc_runtime() {
        assert_eq!(claim("macho_stripped_main"), None, "Mach-O is machomain's");
        assert_eq!(claim("msvc_rtti_x64.exe"), None, "PE is entrymainproto's");
        assert_eq!(claim("unmapped_call_x86_64"), None, "static, stripped, no crt1 name");
        assert_eq!(claim("poolref_arm_le32"), None, "no __libc_start_main anywhere");
    }

    /// A 64-bit little-endian `ET_DYN` with one `PT_DYNAMIC` header whose
    /// section is `DT_FLAGS_1 = flags` then `DT_NULL`.
    fn et_dyn_with_flags_1(flags: u64) -> Vec<u8> {
        let mut b = vec![0u8; 0x100];
        b[..4].copy_from_slice(b"\x7fELF");
        b[4] = 2;
        b[5] = 1;
        b[16..18].copy_from_slice(&3u16.to_le_bytes());
        b[32..40].copy_from_slice(&0x40u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&1u16.to_le_bytes());
        b[0x40..0x44].copy_from_slice(&2u32.to_le_bytes());
        b[0x48..0x50].copy_from_slice(&0x80u64.to_le_bytes());
        b[0x60..0x68].copy_from_slice(&32u64.to_le_bytes());
        b[0x80..0x88].copy_from_slice(&0x6fff_fffbu64.to_le_bytes());
        b[0x88..0x90].copy_from_slice(&flags.to_le_bytes());
        b
    }

    #[test]
    fn a_static_pie_is_an_executable_and_a_shared_object_is_not() {
        assert!(has_interp_or_pie(&et_dyn_with_flags_1(0x0800_0001)), "DF_1_PIE: static-pie");
        assert!(!has_interp_or_pie(&et_dyn_with_flags_1(0x1)), "no interpreter, no DF_1_PIE: a .so");
        assert!(!has_interp_or_pie(&[0x7f, b'E', b'L']), "truncated header");
    }
}
