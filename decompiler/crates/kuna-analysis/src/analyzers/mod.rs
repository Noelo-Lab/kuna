//! The metadata/markup analyzers of the program-prep tier — one module per
//! analysis pass (each doubles as its settable-option name in `kuna-decomp/phases.d/`).
//!
//! Grouped here for layout only; `lib.rs` re-exports them flat, so public
//! paths stay `kuna_analysis::<analyzer>` (e.g. `kuna_analysis::dwarf`).

pub mod addrtable;
pub mod android_binder;
pub mod android_jni;
pub(crate) mod nativeflow;
pub mod aif;
pub mod blobs;
pub mod bsim;
pub mod callfixup;
pub mod demangle;
pub mod dwarf;
pub mod kuna_cvftrace;
pub mod entry;
pub mod fid;
pub mod flirt;
pub mod fast_funcdisc;
pub mod formatstring;
pub mod noreturn_disc;
pub mod noreturn_propagate;
pub mod cfstring;
pub mod objc;
pub mod operand_refs;
pub mod gotypes;
pub mod kernelbug;
pub mod pclntab;
pub mod pdb;
pub mod protos;
pub mod rtti;
pub mod sourcelang;
pub mod strings;
pub mod swift;
