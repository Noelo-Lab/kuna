//! S1 loader analyses -- enrich the symbol/data map from the parsed object file
//! before the deep decompiler runs.
//!
//! - [`elf_plt`] -- PLT/GOT import-name resolution (the kuna analog of Ghidra's
//!   `ElfDefaultGotPltMarkup`): map each GOT slot to its `.dynsym` name and
//!   decode each `.plt*` stub so library call sites render as `puts(...)` rather
//!   than `sub_400510(...)`.
//!
//! - [`pe_iat`] -- PE IAT/INT import-name resolution (the kuna analog of Ghidra's
//!   `PeLoader.processImports`): walk the Import Directory pairing the INT (names)
//!   and IAT (slot addresses) in lockstep, name each IAT slot (the GOT-slot
//!   analog), and name the MinGW `FF 25` thunk veneers that jump through them, so
//!   a Windows PE's library calls render `puts(...)` instead of `sub_<addr>(...)`.
//!
//! - [`noreturn`] -- known-no-return detection (the kuna analog of Ghidra's
//!   `NoReturnFunctionAnalyzer`): mark `exit`/`abort`/… so the dead fall-through
//!   after a tail `exit()` disappears.
//!
//! - [`arm_markers`] -- ARM/Thumb mapping-symbol (`$t`/`$a`/`$d`) + STT_FUNC-LSB
//!   decode-mode (`TMode`) painting (the kuna analog of ARM's `ARM_ElfExtension`
//!   + `ArmSymbolAnalyzer`): paints the SLEIGH `TMode` context variable so Thumb
//!   code decodes as Thumb. ARM-only (no-op on every other language).
//!
//! - [`mips_markers`] -- MIPS `$gp` recovery via per-function `t9` register-value
//!   tracking (the kuna analog of Ghidra's `MipsAddressAnalyzer`): seeds
//!   `t9 = func_entry` at each MIPS function entry (the PIC `jalr t9` ABI
//!   convention), so a PIC prologue's `addu gp,gp,t9` folds to the real `$gp` and
//!   `$gp`-relative GOT/`.sdata` loads resolve. MIPS-only (no-op elsewhere).
//!
//! Planned siblings (see `docs/missing-analyses.md`): a `.symtab`/`.dynsym`
//! defined-function reader lifted out of [`crate::loadimage_object`].

pub mod arm_markers;
// (kuna) Located TASKING Carmel images in separate word-addressed spaces.
pub mod carmel_image;
pub(crate) mod kuna_ppcaputarget;
pub(crate) mod kuna_ppc64elfv2target;
pub(crate) mod kuna_tricoretarget;
pub(crate) mod kuna_xtensatarget;
#[cfg(test)]
mod powerpc_apu_tests;
pub(crate) mod kuna_mipstarget;
#[cfg(test)]
mod mips_target_tests;
// (kuna) ELF import markup read out of `PT_DYNAMIC`, for an image whose section
// table is missing or unusable and whose `.dynsym`/`.rela.*`/`.plt*` are
// therefore invisible.
pub mod elf_dynseg;
pub mod kuna_exidx;
pub mod elf_plt;
// (kuna `globalref`) The sections a program's own data objects live in.
pub mod kuna_globalref;
pub mod elfv1;
mod elfv1_imports;
pub mod kuna_ppc32_imports;
pub mod kuna_ppc64r12;
pub(crate) mod kuna_ppc64_stubs;
mod kuna_ppc32picimports;
pub use kuna_ppc32picimports::{ImportProofMemo, ImportProofScope};
// (kuna) ELF section-table tolerance: an image whose section headers are
// unreadable still has program headers describing every loadable byte.
pub mod elf_shdr;
pub mod nso;
pub mod ieee695;
// (kuna) PE data-directory tolerance: a `NumberOfRvaAndSizes` larger than its own
// optional header is clamped to the directories that are really present.
pub mod pe_datadirs;
// (kuna) PE DOS-magic tolerance: a trashed `e_magic` in front of an `e_lfanew`
// that still points at a `PE\0\0` signature is repaired in memory.
pub mod pe_dosmagic;
// (kuna) The PE header page: the `SizeOfHeaders` file bytes Windows maps
// read-only at `ImageBase`, below the first section and outside the section walk.
pub mod pe_headers;
// (kuna) ET_REL relocatable-object (`.o`) load-layout + relocation engine.
pub mod reloc_object;
pub mod srecord;
// Architecture-aware ELF instruction/data relocation encoders used by the
// relocatable-object layout. Kept separate so bitfield rules are unit-testable.
mod reloc_apply;
// (kuna) MIPS relocations, `$gp` and GOT for a relocatable object.
mod kuna_mipsreloc;
mod kuna_commonalloc;
mod kuna_sparc_relcode;
// (kuna) `relocrebase`: rebase the load-time analysis facts of a relocatable
// object into the loaded image's address space (GH-289).
pub mod kuna_relocrebase;
pub(crate) mod le;
// (kuna) `dynrelocs`: apply a LINKED image's dynamic relocations (.rela.dyn /
// .rel.dyn / .rela.plt) so a GOT slot holds the value the run-time loader
// would write, and report the PT_GNU_RELRO-frozen slots as constant.
pub mod kuna_dynrelocs;
// (kuna `dynrelocs`) The MIPS primary-GOT slots the dynamic linker fills with an
// address the image defines, reported constant.
pub mod kuna_mipsgot;
// (kuna) The pointers an image stores in its data, as its rebase / relocation
// metadata lists them (the data half of `kuna xrefs`).
pub mod kuna_dataptrs;
// (kuna) `pltlocal`: the PLT stubs the image's own relocations bind to a
// function it defines.
pub(crate) mod kuna_pltlocal;
pub mod kuna_elfgotimports;
// (kuna) The slots an ELF image keeps an imported symbol's address in, by name.
pub mod kuna_importdataslots;
pub mod kuna_machodataslots;
// (kuna) `msvcfpconst`: recover an MSVC `__real@` floating-point constant COMDAT
// from its mangled symbol name -- materialise the undefined half's bytes at its
// synthetic extern slot, and mark both halves foldable.
pub mod kuna_msvcfpconst;
pub mod format;
// (kuna) PE/Mach-O import-slot call binding (`peimportcall`): `externref` over
// typed import-pointer slots + upstream's strictly PE-only no-return API names.
pub mod kuna_peimportcall;
pub(crate) mod kuna_delphiprogram;
pub mod kuna_authptrcall;
// (kuna) `stubbinds`: a stripped stub is named from the chained bind on its slot.
pub mod kuna_stubbinds;
// (kuna) `rexthunk`: an x86-64 `REX FF 25` tail jump is not an import thunk.
pub(crate) mod kuna_rexthunk;
// (kuna) `peordinal`: name a PE import-by-ordinal from a built-in export table.
pub(crate) mod kuna_peordinal;
// (kuna #1288) the PC memory a DOS program shares with the machine, volatile.
pub mod kuna_pcmemory;
// (kuna) the device memory of an ARM Cortex-M core, volatile.
pub mod kuna_cortexmdevice;
// (kuna `kernelcache`) IMG4/IM4P/LZFSE/complzss unwrapping and MH_FILESET entry
// selection for Apple kernelcaches.
pub mod kuna_kernelcache;
pub mod macho_fat;
// (kuna) The dyld shared cache: one image rebuilt as a thin Mach-O, its
// references into other images named (`dyldimage`, `dyldcrossrefs`).
pub mod kuna_dyldcache;
pub mod macho_stubs;
pub(crate) mod macho_trie;
pub mod mips_markers;
pub mod kuna_ehstack;
pub mod kuna_mipsentry;
pub(crate) mod kuna_mipsabi;
pub mod kuna_mipsocteon;
// (kuna) RISC-V Zcmp/Zcmt language selection from `Tag_RISCV_arch`.
pub mod kuna_riscvzc;
// (kuna) Go toolchain version off the build-info blob (goreg shell layouts).
pub mod gobuildinfo;
pub mod noreturn;
pub mod pe_iat;
// (kuna) `armfloatreturn`: does an ARM ELF state the VFP procedure-call standard?
pub mod kuna_armfloatabi;
// (kuna `armfuncmode`) an even ARM function symbol starts A32 code.
pub mod kuna_armfuncmode;
// (kuna) does an ELF say whether float arguments travel in FP registers?
pub mod kuna_floatabi;
// (kuna) does an arm64 image's platform have the callee extend a narrow return?
pub mod kuna_returnext;
pub mod kuna_spillselects;
// (kuna #1288) the x86 real-mode code segment a loader paints into the decode context.
pub mod kuna_realmodecs;
// (kuna `mzdgroup`) the data segment an MS-DOS program's startup code loads into DS.
pub mod kuna_mzdgroup;

pub mod kuna_mipsstubs;
pub mod ihex;

mod kuna_nullable_reloc;
