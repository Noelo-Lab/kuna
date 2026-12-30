//! Infra -- Orchestration, scheduling & framework.
//!
//! Stage-aligned module group; declared flatly at the crate root via re-export in
//! `lib.rs` so public paths (`kuna_decomp::<module>`) are unchanged.

pub mod action;
pub mod architecture;
pub mod engine_translate;
pub mod kuna_decodekit;
pub mod remote_provider;
pub mod decompile_drive;
pub mod kuna_fnmemory;
pub mod kuna_forgetdecompiles;
#[cfg(feature = "semcheck-hooks")]
pub mod kuna_semcheck_hooks;
pub mod kuna_fasthash;
pub mod kuna_hostmem;
pub mod capability;
pub mod libdecomp;
pub mod cpool;
pub mod graph;
pub mod callgraph;
pub mod signature;
pub mod analyzesigs;
pub mod paramid;
pub mod idiom;
pub mod universalaction;
pub mod actionprof;
