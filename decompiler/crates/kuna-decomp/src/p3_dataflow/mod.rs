//! S3 -- Definition web: SSA/heritage + the simplification rule pools.
//!
//! Stage-aligned module group; declared flatly at the crate root via re-export in
//! `lib.rs` so public paths (`kuna_decomp::<module>`) are unchanged.

pub mod heritage;
pub(crate) mod kuna_memoryguard;
pub(crate) mod kuna_slotbarrier;
pub(crate) mod kuna_slotescape;
pub(crate) mod kuna_slotuse;
pub mod kuna_octeoneffects;
mod kuna_leafmemory;
pub mod kuna_entryregister; // (kuna) register values stated for one function's entry
pub(crate) mod kuna_globalcallranges;
pub(crate) mod kuna_loadguardreads;
pub(crate) mod kuna_persistcalls;
pub(crate) mod kuna_deadcascade;
pub(crate) mod kuna_rulecache;
pub(crate) mod kuna_prunedssa;
mod kuna_bytestorewidth;
pub mod kuna_boolbranch;
pub mod kuna_retbranch;
pub(crate) mod kuna_renamereads;
pub mod subflow;
pub(crate) mod kuna_lowbit;
mod kuna_constantbytes;
pub(crate) mod kuna_signmask; // (kuna) a float sign or magnitude mask in read-only memory is its constant
pub mod condexe;
pub mod condconst;
pub mod coreaction_early;
pub mod ruleaction_1;
pub mod ruleaction_2;
pub mod ruleaction_3;
pub mod ruleaction_4;
pub(crate) mod kuna_storecopyeffects;
pub mod ruleaction_5;
pub mod ruleaction_6;
pub mod ruleaction_7;
pub mod ruleaction_8;
pub mod kuna_addcarrychain;
pub mod kuna_globalstorekeep;
pub mod kuna_globalorderkeep;
pub mod kuna_globalcallstore;
pub mod kuna_intfloatround;
pub mod kuna_floatquiet;
pub mod kuna_mulblob; // (kuna) keep a widened multiply operand a value, not an aggregate
pub mod kuna_gostringpiece; // (kuna) a Go string argument built from two words stays one value
pub mod kuna_booleanmask;
pub(crate) mod kuna_zeroshift;
pub(crate) mod kuna_carmelstores;
pub(crate) mod kuna_carmelagain;
pub(crate) mod kuna_carmelbits;
pub(crate) mod kuna_carmelcondition;
pub(crate) mod kuna_carmelgates;
pub(crate) mod kuna_carmelzero;
pub mod kuna_ovlesssimplify;
pub mod kuna_flagcompare;
pub mod kuna_arraystride;
pub mod kuna_compareform;
pub mod kuna_segmentize;
pub mod kuna_indirectanchor; // (kuna) an op inserted after a guard INDIRECT anchors to the op it speaks for
pub mod kuna_inputtile;
pub mod kuna_calloverlap;
pub(crate) mod kuna_multiregargs;
pub mod kuna_indexaliasguard;
pub mod kuna_stackeffects;
mod kuna_framestores;
pub(crate) mod kuna_framealign;
pub mod kuna_calleememory;
mod kuna_calleeflags;
pub(crate) mod kuna_calleehomes;
pub(crate) mod kuna_partialglobalload;
pub(crate) mod kuna_stackstoreguard;
pub(crate) mod kuna_stackbytecopy;
pub(crate) mod kuna_repframecopy;
pub mod kuna_unoptimized;
pub(crate) mod kuna_spillstate;
pub(crate) mod kuna_stackalloc;
pub(crate) mod kuna_mergedframestore;
pub(crate) mod kuna_spillstoreguard;
pub mod kuna_tiedstorekeep;
pub mod kuna_loopcounterstore;
pub(crate) mod kuna_haltloopguard;
pub mod kuna_pairrefine;
mod kuna_pushedroom;
pub mod kuna_resizedlocal; // (kuna `--assert`) a stack range is cut at the ends of a local a `type` directive resized
pub mod kuna_splitstorekeep;
pub mod kuna_pointeestorekeep;
pub mod kuna_constspaceload;
pub mod kuna_simdlane;
pub mod kuna_hexfloat;
pub mod kuna_x87truncate;
pub(crate) mod kuna_sdivpow2;
pub(crate) mod kuna_smodpow2;
pub mod kuna_opaquepredicate;
pub(crate) mod kuna_rangepredicate;
pub mod kuna_cancelbytearithmetic;
pub mod kuna_wideslice;
pub(crate) mod kuna_divnarrow;
pub mod kuna_devectorize;
pub(crate) mod kuna_strbase;
pub mod kuna_stringcalls;
pub mod kuna_strlenscan;
pub mod kuna_divsteps;
pub mod kuna_strloop;
pub mod kuna_strmerge;
pub mod kuna_repstring;
pub mod kuna_stdiomacro;
pub mod kuna_narrowload; // (kuna) a narrow LOAD keeps its own width
pub(crate) mod kuna_registerdata;
pub mod kuna_regnarrow;
pub mod kuna_flagwidth;
pub(crate) mod kuna_volatileload;
pub(crate) mod kuna_floatnegation;
pub(crate) mod kuna_floatnegpiece;
pub(crate) mod kuna_globalarrayanchor;
pub(crate) mod kuna_globalfieldstore;
pub(crate) mod kuna_stackreadscope;
mod kuna_truncatedstack;
pub(crate) mod kuna_inputrefinement;
pub(crate) mod kuna_revisitrefine;
pub(crate) mod kuna_revisitcalls;
pub(crate) mod kuna_wrapsplit;
pub(crate) mod kuna_latereaddelay;
pub(crate) mod kuna_rulemasks;
pub(crate) mod kuna_signform;
