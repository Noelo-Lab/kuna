//! S8 -- Structured AST & goto quality: the structuring engine.
//!
//! Stage-aligned module group; declared flatly at the crate root via re-export in
//! `lib.rs` so public paths (`kuna_decomp::<module>`) are unchanged.

pub mod blockaction;
mod kuna_compgraph;
pub mod kuna_clonephiorder;
pub mod kuna_condfold;
pub mod kuna_condstmts;
pub mod kuna_crossjumpreverter;
pub mod kuna_dedupitetail;
pub mod kuna_gotolabel;
pub mod kuna_gotonext;
pub(crate) mod kuna_switchcaseorder;
pub(crate) mod kuna_switchcond;
pub(crate) mod kuna_switchmerge;
pub mod kuna_gotoreduce;
pub mod kuna_ifelseflatten;
pub mod kuna_ifnoexit;
pub mod kuna_iteboolean;
pub mod kuna_boolret;
pub mod kuna_itecondlist;
pub mod kuna_iteregion;
pub mod kuna_latchjoin;
pub mod kuna_latchthread;
pub mod kuna_loopbreak_recovery;
pub mod kuna_loopcontinue;
pub mod kuna_loopcond;
pub mod kuna_looptest;
pub mod kuna_o0gotos;
pub mod kuna_o0jumps;
pub mod kuna_o0returns;
pub mod kuna_o0select;
pub mod kuna_orchain;
pub mod kuna_rettriangle;
pub mod kuna_exitjoin;
pub mod kuna_outline;
pub mod kuna_earlyreturn;
pub mod kuna_fatalchain;
pub(crate) mod kuna_foldentry;
pub mod kuna_o0fold;
pub mod kuna_nestand;
pub mod kuna_nullelse;
pub mod kuna_returndup;
pub mod kuna_returndupcalls;
pub mod kuna_errtail;
pub mod kuna_retsplitglobal;
pub mod kuna_retsplitlimit;
pub mod kuna_storesink;
pub mod kuna_switchreturn;
pub mod kuna_retshape;
pub mod kuna_tailform;
pub mod kuna_tailform_weights;
pub mod kuna_taildup;
pub mod kuna_tailmerge;
pub mod kuna_testsink;
pub mod kuna_truthselect;
pub mod region_structurer;
