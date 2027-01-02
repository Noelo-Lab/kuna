//! kuna-console: console front-end of the kuna Rust port.
//!
//! Ports the interactive/test command surface (`decompiler/cpp/`):
//!
//! - `interface.{hh,cc}` (IfaceStatus command dispatch)
//! - `ifaceterm.{hh,cc}` (terminal handling)
//! - `ifacedecomp.{hh,cc}` (every `decomp_dbg` console command)
//! - `testfunction.{hh,cc}` (the XML datatest runner)
//! - the C-declaration parser behind `parse line` (`grammar.{hh,cc}`,
//!   hand-ported from the bison grammar)
//!
//! Binaries: `decomp_dbg` and `decomp_test_dbg` (exact upstream names), so
//! the XML datatests under `tests/datatests/` and the Python harness
//! (`kuna/run_tests.py`, `kuna/decompile.py`) drive the Rust engine through
//! the identical command surface, unchanged.
//!
//! Lints are inherited from the workspace (`[lints] workspace = true`).

pub mod interface;
pub mod ifaceterm;
pub mod ifacedecomp;
mod entry_selector;
mod kuna_bootstrap;
mod kuna_loadmap;
pub mod kuna_avrhex;
mod kuna_androidjni;
mod kuna_ndkbinder;
mod kuna_importslots;
pub mod engine;
pub mod decompile_step;
pub mod project;
pub mod inspect;
pub mod kuna_framebase;
pub mod disasm;
pub mod litpool;
pub mod project_stream;
pub mod classify;
pub mod funcextent;
pub mod codedata;
pub mod kuna_calleeoverride;
mod jump_targets;
pub mod kuna_registerargs;
pub mod kuna_retcallchain;
pub mod kuna_console;
pub mod kuna_hightarget;
mod kuna_resizecheck;
mod kuna_resizelocal;
pub mod kuna_localedits;
pub mod kuna_constformat;
pub mod kuna_callwide;
pub mod kuna_declaredbytes;
pub mod kuna_coverage;
pub mod kuna_asmscope;
pub mod kuna_lazyfuncs;
mod kuna_paramasserts;
mod kuna_memorymap;
mod kuna_decimaladdress;
mod kuna_dwarfstack;
pub mod kuna_buildstamp;
pub mod consolemain;
#[cfg(test)]
mod kuna_buildstamp_fingerprint;
pub mod assertions;
mod kuna_qualifiedstorage;
mod kuna_prototype_inputs;
pub mod assertsyntax;
mod kuna_callproto;
mod kuna_openparams;
pub mod kuna_cheader;
pub mod grammar;
pub mod rulecompile;
pub mod unify;

mod kuna_projectfunctionnames;
mod kuna_undefinedwidths;

mod kuna_blobdata;
mod kuna_userentries;
mod kuna_dataidentifiers;
mod kuna_keeps;
mod kuna_calledfields;
mod kuna_datadefs;
mod kuna_dataname;
pub mod kuna_entryregister;
mod kuna_globaltypes;
mod kuna_stringoverlaps;
