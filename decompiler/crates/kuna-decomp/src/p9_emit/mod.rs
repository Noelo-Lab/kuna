//! S9 -- Surface rendering & refinement: PrintC/PrintJava, casts, strings, naming.
//!
//! Stage-aligned module group; declared flatly at the crate root via re-export in
//! `lib.rs` so public paths (`kuna_decomp::<module>`) are unchanged.

pub mod comment;
pub mod coreaction_casts;
pub mod printlanguage;
pub mod printc;
pub(crate) mod kuna_fieldextract;
mod kuna_mmiomask;
pub(crate) mod kuna_voidtailswitch;
pub(crate) mod kuna_voidtailloop;
pub mod kuna_partialconcat;
pub mod kuna_piecesign;
pub mod kuna_partialaccess;
pub mod kuna_widelocal;
pub mod kuna_postinc; // (kuna `postinc`) `*p++` for a pointer step after its dereference
pub mod prettyprint;
pub mod printjava;
pub mod cast;
pub mod kuna_unknowncasts;
pub(crate) mod kuna_shiftequal; // (kuna) equal arithmetic shifts of unsigned values need no casts
pub mod kuna_signedread; // (kuna) a signed read of an expression that prints unsigned casts it back
pub(crate) mod kuna_rustsigned;
pub(crate) mod kuna_rustintegers;
pub(crate) mod kuna_rustwrapping;
pub(crate) mod kuna_rustboolcast;
pub(crate) mod kuna_callresult;
pub(crate) mod kuna_callargextend;
pub(crate) mod kuna_ruststorevalue;
mod kuna_ruststorewidth;
pub(crate) mod kuna_rustptradd;
pub(crate) mod kuna_rustarrayindex;
pub(crate) mod kuna_rustarrayaddr;
pub(crate) mod kuna_rustarraydecay;
pub(crate) mod kuna_rustarrayzero;
pub mod kuna_unsignedread; // (kuna) an unsigned read of an expression C evaluates as signed casts it
pub mod kuna_narrowselector; // (kuna) a switch on a narrow expression casts it to its own width
pub(crate) mod kuna_wideliteral;
pub mod stringmanage;
pub mod kuna_naming;
pub mod kuna_varhomes; // (kuna) the one storage location a declaration's comment names
pub mod kuna_varsources;
mod kuna_calltransport;
mod kuna_lanetrace;
pub mod kuna_arraynotation;
pub mod kuna_declhightype;
pub mod kuna_castsign; // (kuna) signed declarations for frame locals and the readers signedness vetoes
pub mod kuna_typeround; // (kuna) the declared-signedness rounding decision
pub mod kuna_dedupvardecls;
pub mod kuna_paramrefdecl;
pub mod kuna_localrefs;
pub mod kuna_addressdecl;
pub mod kuna_callerstack;
pub mod kuna_bitcast;
pub(crate) mod kuna_floatstore;
pub mod kuna_pointerstorecast;
pub(crate) mod kuna_ptrcastext; // (kuna `ptrintcast`) machine value of a pointer-to-integer cast
pub(crate) mod kuna_floatslice;
pub mod kuna_aggregatecast;
pub(crate) mod kuna_memberbase;
pub mod kuna_stackmem;
pub mod kuna_stackassign;
pub mod kuna_stackbytes;
pub mod kuna_stacklayout;
pub mod kuna_truthycond;
pub mod kuna_rangetest; // (kuna) a merged unsigned range test printed as its two comparisons
pub mod kuna_loopexitcond; // (kuna) the exit tests that open a loop print as its condition
pub mod kuna_chainassoc; // (kuna) a same-operator right operand of && / || prints without its parentheses
pub mod kuna_braceelide;
pub mod kuna_labelstmt; // (kuna) every printed C label labels a statement
pub mod kuna_warnstyle;
pub mod kuna_compactc; // (kuna) C text without storage comments and structuring notes
pub mod kuna_infloopstyle;
pub mod kuna_arraycoverwidth;
pub mod kuna_bytearrayc;
pub(crate) mod kuna_bytearrayslice;
pub mod kuna_armregistershift; // (kuna) defined C for ARM register-controlled LSL
pub mod kuna_armshiftguard; // (kuna) when a register-controlled ARM LSL prints its range guard
pub mod kuna_armshiftwide; // (kuna) the register shift counts of a lowered double-word shift
pub mod kuna_armconstantshift;
pub(crate) mod kuna_acleintrinsics; // (kuna) AArch64 barrier, hint and memory-tagging user ops as ACLE intrinsics
pub(crate) mod kuna_tlsfold; // (kuna) `stackguard fold`: inline the TLS base register into its slot accesses
pub mod kuna_emptystrconst;
pub mod kuna_cstringconst;
pub mod kuna_kernlog;
pub mod kuna_cfstr; // (kuna) CFSTR("...") for a Mach-O __cfstring entry
pub mod kuna_swiftstrobj; // (kuna) a Swift string object is not a pointer to the bytes it lands on
pub mod kuna_renderfault; // (kuna) test-only: panic one function's render partway through
pub mod kuna_truncarg;
pub mod kuna_pointerargs; // (kuna) a scalar's address passed to a character-pointer parameter
pub mod kuna_unsetreads; // (kuna `unsetreads`) the header line naming locals that are read and never set
pub mod kuna_functionwarnings; // (kuna) the analysis warnings a render wrote, where the engine recorded them
pub mod kuna_castimplied; // (kuna) casts C's own conversions already perform
pub mod kuna_signedchar; // (kuna) a signed byte read through plain `char` where plain `char` is unsigned
pub mod kuna_castnarrow; // (kuna) a narrowing C's own assignment, argument or return conversion performs keeps no cast
pub mod kuna_declorder; // (kuna) the order local declarations print in
pub mod kuna_castternary; // (kuna) a conditional arm keeps no cast the conditional performs
pub mod kuna_selectarith; // (kuna) arithmetic over one comparison prints as the select it computes
pub mod kuna_castwiden; // (kuna) a 64-bit widening C performs by itself keeps no cast
pub mod kuna_castarith; // (kuna) pointer arithmetic stays in pointer terms
pub mod kuna_structdefs;
pub(crate) mod kuna_widedouble; // (kuna) the bits of a `double` for a compiler without eight-byte integers
pub mod kuna_wordc; // (kuna) C for a target whose char is a machine word
pub mod kuna_extports; // (kuna) and for its ports outside the core
mod kuna_taskingidioms; // (kuna `carmelc`) and the built-in functions of its own compiler
pub mod kuna_codespace; // (kuna) and for the words of its program memory
pub mod kuna_porterror; // (kuna) and for the check of its DATA read ports
pub mod kuna_worddata; // (kuna) C for its DATA words without a declared type
pub mod kuna_wordhelpers; // (kuna) the C definitions of helpers on words
pub(crate) mod kuna_entryguard; // (kuna) the byte above a 32-bit argument, as state its caller sets
pub(crate) mod kuna_entrysaved; // (kuna) a register the function preserves, as state its caller sets
pub(crate) mod kuna_wordfloat; // (kuna) `float` values whose bits C would not keep on a target without floating point
pub mod kuna_wideword; // (kuna) five-byte values in C without an integer wider than 32 bits
pub mod kuna_namedglobals;
pub mod kuna_globalref; // (kuna) a constant address used as a pointer prints as its global
pub mod kuna_unitcalls; // (kuna) the helpers and user-defined operations a function's C calls
pub mod kuna_unitregisters; // (kuna) the registers a function's C names as variables
pub mod kuna_winconstants; // (kuna) the SDK's names for constants in a Windows API call's slots
pub mod kuna_namespaces; // (kuna) which namespaces print in front of a name
pub mod kuna_funcptrnames;
pub(crate) mod kuna_rustfuncptr;
pub mod kuna_lang; // (kuna) the output-language plane: profile + capabilities
pub mod kuna_langtypes; // (kuna) the type-spelling seam (TypeSpeller + SpellCtx)
pub(crate) mod kuna_gopairreturns;
mod kuna_gozerorecord;
mod kuna_gostringindex;
pub(crate) mod kuna_gostringargs;
pub(crate) mod kuna_goatomicreturn;
pub mod kuna_langc; // (kuna) the c-language policy objects (CSpeller)
pub mod kuna_rustfmt;
pub(crate) mod kuna_rustfmtliteral;
pub mod kuna_rustfmtargs;
pub mod kuna_rustfmtstr;
pub mod kuna_rustfmtwrite;
pub mod kuna_rustfmtio;
pub mod kuna_rustfmtconstructor;
pub mod kuna_rustfmtflags;
pub(crate) mod kuna_rustfmtresult;
pub(crate) mod kuna_rustfmtpanic;
pub(crate) mod kuna_rustfmtpieces;
pub mod kuna_langrust; // (kuna) the rust-language policy objects (profile + caps)
pub mod kuna_langgo;
pub(crate) mod kuna_gopointerarith;
pub(crate) mod kuna_goorderedcompare;
pub mod kuna_gopackage;
mod kuna_gomethod;
pub(crate) mod kuna_gobyteview;
pub(crate) mod kuna_gobyteextract;
pub mod kuna_rusttypes; // (kuna) the rust-language type speller
pub(crate) mod kuna_rustextend;
pub(crate) mod kuna_rustuserop;
mod kuna_rustoption;
pub mod kuna_ctypes; // (kuna) valid per-architecture C spelling of the core types
pub mod coreaction_render;
pub mod kuna_srcmap; // (kuna) the token-level source map of a rendered function

pub(crate) mod kuna_stackmarkers;
pub(crate) mod kuna_stackversions;

pub(crate) mod kuna_indirectargs;

pub mod kuna_callprototypes;

pub(crate) mod kuna_gostorevalue;

pub(crate) mod kuna_constantshift;

pub mod kuna_widenedadd;

mod kuna_narrowmultiply;

pub mod kuna_returnselector;
