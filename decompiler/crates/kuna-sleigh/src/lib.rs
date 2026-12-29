//! SLEIGH instruction decoding, p-code execution and shared compiler machinery.
//!
//! The runtime reads compiled `.sla` files, resolves instruction patterns and
//! emits p-code. Pattern builders, symbols and semantic templates also support
//! `kuna-slacomp`, which owns the SLEIGH source parser and compiler driver.
//! P-code expression construction is shared with the runtime snippet parser.
pub mod translate;
pub mod context;
pub mod globalcontext;
pub mod slghpattern;
pub mod slghpatexpress;
pub mod slghsymbol;
pub mod semantics;
pub mod pcodecompile;
pub mod pcodeparse;
pub mod sleigh;
pub mod kuna_operandpieces;
mod kuna_instructionbytes;
mod kuna_handleview;
mod kuna_expressionplan;
pub mod kuna_slacache;
pub mod sleighbase;
pub mod slaformat;
pub mod loadimage;
pub mod kuna_ctxsnapshot;
pub mod kuna_contextscope;
pub mod kuna_sharedbytes;
pub mod kuna_pcodeoverlay; // (kuna) synthetic p-code served instead of decoding bytes
pub mod kuna_mappedimage;
pub mod loadimage_xml;
pub mod memstate;
pub mod emulate;
pub mod emulateutil;
