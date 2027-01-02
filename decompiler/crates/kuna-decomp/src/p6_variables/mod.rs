//! S6 -- Variable & storage model: HighVariables, merge, stack layout.
//!
//! Stage-aligned module group; declared flatly at the crate root via re-export in
//! `lib.rs` so public paths (`kuna_decomp::<module>`) are unchanged.

pub mod funcdata_facing;
pub mod funcdata_merge;
pub mod funcdata_spacebase;
pub mod cover;
pub mod variable;
pub mod merge;
pub mod kuna_stackalias;
pub mod kuna_stackviews;
pub(crate) mod kuna_localstackviews;
pub mod kuna_stackobjects;
pub(crate) mod kuna_stackuses;
pub(crate) mod kuna_savedregisterspills;
pub(crate) mod kuna_stackvaluecopies;
pub(crate) mod kuna_stackvalueorder;
pub(crate) mod kuna_stackvalueviews;
pub(crate) mod kuna_overlapwrites;
pub(crate) mod kuna_slotloadorder;
pub(crate) mod kuna_stackloadcover;
pub mod kuna_stackobjectasserts;
pub mod kuna_stackobjectalias;
pub(crate) mod kuna_carmelstack;
pub mod kuna_stackparamviews;
pub(crate) mod kuna_paramareaslot;
pub mod kuna_stackobjectinfo;
pub mod kuna_stackranges;
pub(crate) mod kuna_libcslot;
pub mod kuna_undefname;
pub mod kuna_stablenames;
pub mod kuna_typemerge;
pub mod kuna_isolated;
pub mod kuna_framelayout; // (kuna `--assert`) what a resized local changed elsewhere in the frame
pub mod kuna_libcnames;
pub mod varmap;
pub mod coreaction_cleanup;
pub mod kuna_callretfold;
pub mod kuna_foldcallretphi;
pub mod kuna_fputruncviews;
pub mod kuna_indirectonly;
pub mod dynamic;
pub mod kuna_dynamiclocals;
pub mod kuna_registerepochs;
pub mod kuna_undefinedcopy;
pub mod kuna_dynamichashmax;
pub mod coreaction_stackptr;
pub mod kuna_paramcopyhoist;
pub mod kuna_tiedphitrim;
pub mod kuna_globalvalue;
pub mod kuna_globalorder;
pub mod kuna_guardedreadtrim;
pub mod kuna_calleepop;
pub mod kuna_calleepopslot;
pub mod kuna_calleepopframe;
pub mod kuna_cookiescramble;
pub(crate) mod kuna_framejoin;
pub(crate) mod kuna_joinedparams;
pub mod kuna_nulterminator;
pub mod kuna_endptrbound;
mod kuna_onepastend;
pub(crate) mod kuna_counterbound;
pub(crate) mod kuna_storereach;
pub mod kuna_arrayextent;
pub mod kuna_countedwalk;
pub mod kuna_arraysize;
pub mod kuna_castobject;
pub mod kuna_impliedrefs;
pub mod kuna_bytehonest;
pub mod kuna_slotptr;
pub mod kuna_reglocals;
pub mod kuna_slotreport; // (kuna) a frame slot a printed local lives in is reported as that local
pub mod kuna_slotsplit; // (kuna) a frame row a narrower printed declaration lives inside is split at it
pub mod kuna_hideshadow;
pub mod kuna_pointeevalue;
pub mod kuna_loadorder;

pub(crate) mod kuna_wrappedstackaggregate;

pub(crate) mod kuna_callarrayextent;
pub(crate) mod kuna_splitinit;
mod kuna_copiedrecord;
pub(crate) mod kuna_stackstruct;
