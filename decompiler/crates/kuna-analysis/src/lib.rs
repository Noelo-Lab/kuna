//! kuna-analysis: the program-prep loader + analyzer layer.
//!
//! Ghidra's C++ decompiler (ported as `kuna-decomp`) consumes a *prepared*
//! program: functions named, imports resolved, data typed, strings detected.
//! In the Ghidra application that preparation is done by the Java **loader +
//! analyzer** tier (the analyzers that run when you import a binary and click
//! "Run Analysis"). A standalone port does not inherit that tier -- so this
//! crate is its home. See [`docs/missing-analyses.md`](../../../docs/missing-analyses.md)
//! for the gap inventory and port roadmap.
//!
//! # Layering
//!
//! `kuna-analysis` sits *above* `kuna-decomp` so an analysis can read the
//! parsed object (via `kuna-sleigh`'s loader + the `object` crate) AND seed the
//! engine's symbol/type tables (`kuna_decomp::{architecture, database}`):
//!
//! ```text
//! kuna-base / kuna-num -> kuna-sleigh -> kuna-decomp -> kuna-analysis -> kuna-console / kuna-cli
//! ```
//!
//! # Layout
//!
//! - [`loadimage_object`] -- the real-object `LoadImage` backend (ELF/Mach-O/
//!   PE/COFF byte mapping + section/segment/symbol enumeration).
//! - [`loadimage_te`] -- bounded UEFI TE header/section parsing and direct
//!   stripped-offset-to-load-address mapping.
//! - [`loader`] -- image-format markup: PLT/GOT import naming, relocations,
//!   ARM/MIPS mapping markers, the known no-return name lists.
//! - [`analyzers`] -- the metadata analyzers, one module per pass (strings,
//!   dwarf, demangle, entry, protos, addrtable, operand_refs, formatstring,
//!   callfixup, sourcelang, noreturn_disc, noreturn_propagate, aif, pclntab,
//!   fid, objc, rtti, pdb); re-exported flat as `kuna_analysis::<analyzer>`.
//! - [`listing`] -- the deferred whole-image Listing tier (decode/classify/
//!   xref walk) and its consumer queries.
//! - [`kuna_imageview`] -- the image a whole-image walk reads, over an object
//!   file or a memory map.
//! - [`pass`] / [`passes`] -- the [`pass::AnalysisPass`] interface (a focused,
//!   additive, never-failing producer of facts) and the default pass roster.
//! - [`upx`] -- static unpacking of UPX-packed executables. Not a pass: it runs
//!   *before* loading, because a packed image has no program in it to analyze.
//!
//! # The hand-off contract
//!
//! This crate NEVER calls the per-function decompiler pipeline. Each pass
//! produces an [`pass::AnalysisOutput`] of facts; the console engine stashes
//! them at load (`bootstrap_from_object`) and commits the enabled subset into
//! the engine's `Database`/tables at the `read symbols` boundary
//! (`commit_pending_analysis`). Every pass is a phase-P1 settable option in
//! `phases.toml` (`kuna catalog` lists them; `--option <id> on|off` gates the
//! commit, not the run).
//!
//! Lints are inherited from the workspace (`[lints] workspace = true`).

pub mod pass;
pub mod passes;
pub mod loadimage_object;
pub mod image_bytes;
#[cfg(feature = "ghidra-program")]
pub mod ghidra_program;
pub mod loadimage_te;
pub mod loadimage_mz;
pub mod loader;
pub mod analyzers;
pub mod listing;
pub mod kuna_imageview;
pub mod upx;
pub mod neolite;
pub mod pklite;

// Flat re-export: analyzer paths stay `kuna_analysis::<analyzer>` (the
// `analyzers/` folder is a layout grouping, not an API namespace).
pub use analyzers::*;
