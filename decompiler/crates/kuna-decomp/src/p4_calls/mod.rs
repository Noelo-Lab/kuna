//! S4 -- Call & prototype model.
//!
//! Stage-aligned module group; declared flatly at the crate root via re-export in
//! `lib.rs` so public paths (`kuna_decomp::<module>`) are unchanged.

pub mod funcdata_callsite;
pub mod fspec;
pub(crate) mod kuna_jnigetenv;
pub(crate) mod kuna_joincalloutput;
pub mod modelrules;
mod kuna_aggregateabi;
pub mod kuna_riscvfloatabi; // (kuna) a soft- or single-float RISC-V image drops the direct-field structure rules
pub mod coreaction_protos;
pub mod kuna_calleedeadarg;
pub mod kuna_hiddenretarg; // (kuna) a value left in the hidden-return register is no argument a callee cannot take
pub mod kuna_calleereadarg; // (kuna) keep a refused argument the callee's own body reads
pub mod kuna_calleefloatreads; // (kuna) pass a float argument register an unstated callee's body reads
pub mod kuna_laneglue; // (kuna) a trial read out of a wider register is followed through heritage's lane joins
pub mod kuna_quotientreturn; // (kuna) a division's quotient is no return value when the float return is computed from its remainder
pub mod kuna_floatlane; // (kuna) an x86-64 float return is the low lane of xmm0, not the register half around it
pub mod kuna_pairleftover; // (kuna) the upper word a wide result leaves behind is no half of the return value
pub mod kuna_zerofillreturn; // (kuna) the zero a narrow write leaves in a returned q register's upper half is no part of the value
pub mod kuna_zerocallregs; // (kuna) a register a -fzero-call-used-regs epilogue clears is no part of the return value
pub mod kuna_calleepreserves; // (kuna) the decoded callee's writes narrow the cspec killedbycall set
pub mod kuna_restoredreturn; // (kuna) a register a context restore reloads is no result of the function
pub mod kuna_callretpair; // (kuna) complete the two-register CALL output arm on any image, not just a Rust one
pub mod kuna_x87intrinsic; // (kuna) the MSVC x87 one-operand intrinsics' ST0 model
pub mod kuna_calleereginputs; // (kuna) an x86-32 callee's register inputs choose its model
pub mod kuna_calleestackargs; // (kuna `calleeargs`) the stack-argument bytes an x86-32 callee reads
pub mod kuna_calleepurge; // (kuna) an x86-32 callee's stack purge read off its RET
pub mod kuna_stackcookie; // (kuna) the frame cookie MSVC stores on the stack is no argument
pub mod kuna_slotargs; // (kuna) a call through an import slot takes the declared parameters its caller's writes back
pub mod kuna_statedcall; // (kuna) a call of the program's own `main` takes its declaration where the caller passes it
pub mod kuna_varargstale; // (kuna) a variadic call's tail slot is an argument only when written for that call
pub mod kuna_slotdeindirect; // (kuna) a call through a register loaded from an import slot takes the import's declaration on de-indirection
pub mod kuna_declaredpop; // (kuna) a declared pop on a call through a pointer is the solver's equation, not an early INT_ADD
pub mod kuna_delphiregister; // (kuna) the stack and ECX around the calls of a Delphi program
pub mod kuna_hostpop; // (kuna) a Ghidra-sent callee pop yields to the callee's returns and the caller's stack
pub mod kuna_calleeprotostack; // (kuna) a declared callee's prototype states its stack contract
pub mod kuna_callerbalance; // (kuna) the caller's own returns prove what an undeclared callee pops
pub mod kuna_msvcbyval; // (kuna) an MSVC __cdecl import's by-value class argument sized at the call site
pub(crate) mod kuna_calleenoreturn;
pub mod kuna_calleeretpreserves; // (kuna) the decoded callee's silence answers for the call's return register
pub mod kuna_calleescratchbody; // (kuna) a scratch-only clobberer is still a body for calleepreserves
pub mod kuna_callkeep; // (kuna) a callee's call tree answers for the return register a caller keeps across it
pub mod kuna_preparedreturn; // (kuna) a value prepared for the return is no argument of a callee that takes none
pub mod kuna_argkeep; // (kuna) an argument register kept across a local callee that never writes it reaches the later call that reads it
pub mod kuna_callsitestackargs;
pub mod kuna_dfunaffected;
pub mod kuna_exclusivearguse; // (kuna) a dereference on the other arm of a branch does not compete with a call on this one
pub mod kuna_exclusivecallret; // (kuna) a call and a return on mutually exclusive arms do not compete
pub mod kuna_sharedpush; // (kuna) a push above a branch is the argument of the call on each arm
pub mod kuna_noreturnretuse;
pub mod kuna_mainargs; // (kuna) what a Mach-O main's calls take of the arguments it was passed
pub mod kuna_returnpair;
pub mod kuna_retinputhalf;
pub mod kuna_retcallhalf; // (kuna) a call's result handed back beside a computed second return register
pub mod kuna_retsysreg; // (kuna) a register set for a system register is not the high word of the return
pub mod kuna_retpushedhalf;
pub mod kuna_epiloguepop; // (kuna) a register the epilogue pops to release the frame is not the return beside a float
pub mod kuna_reloadarg; // (kuna) a register reloaded from the caller's frame is re-scored once the frame is heritaged
pub mod kuna_directalias; // (kuna) a direct access at a known stack offset aliases only the bytes it touches
pub(crate) mod kuna_registerstores;
pub mod kuna_returnuncomputed;
pub mod kuna_spillargtrial;
pub mod kuna_heldvalue; // (kuna) which value a register holds before heritage folds the frame
pub mod kuna_siblingspill; // (kuna `spillargtrial sibling`) a spilled argument another call through the pointer passes
pub mod kuna_stackaddrargtrial;
pub mod kuna_sharedslot; // (kuna) the register of a shared argument slot the callee reads holds the argument
pub mod kuna_calleefilledarg; // (kuna) a register the callee loads itself is no slot, and no evidence about the slots after it
pub mod kuna_copiedconst; // (kuna) a constant an undeclared import takes in two argument registers
pub mod kuna_importtestedarg; // (kuna) an argument an undeclared import takes that the caller also tests
pub mod kuna_unsetarg; // (kuna) an argument register the caller leaves unset and the callee ignores keeps its place
pub mod kuna_zeroidiomuse; // (kuna) a self-cancelling `xor r,r` is not a competing use of the value it eats
pub mod kuna_varargstackargs; // (kuna) the variadic call's stack tail is its own fillinMap section
pub mod kuna_argclobber; // (kuna) drop a trailing register argument a previous call's clobber put there
mod kuna_leftover;
pub mod kuna_passthrough; // (kuna) a register forwarded untouched to a callee that reads it is a parameter
pub mod kuna_mayread;
pub mod kuna_pushedentry; // (kuna) an entry register pushed as an argument a call takes, not a reserved slot
pub mod kuna_pltlocal; // (kuna) a call through a PLT stub bound to the image's own definition calls that definition
pub mod kuna_mixedtailret; // (kuna) a value returned beside a claimed tail-call result is returned too
pub mod kuna_cachereturn; // (kuna) a return register holding one memory cell's value on every path is the return value
pub mod kuna_varargtail; // (kuna) a recovered parameter that only feeds a variadic tail is not one a caller may gain
pub mod kuna_calleearity; // (kuna) one callee, one argument list across its call sites
pub mod kuna_calleearityfwd; // (kuna) reconcile against a sibling call that finalizes later
pub mod kuna_calleearitybody; // (kuna) recover a lone call's argument list from the callee's own body
pub mod kuna_calleearitycut; // (kuna) accept that run when the callee decode is cut before a dead boundary
pub mod kuna_calleearityscratch; // (kuna) let a caller-scratch register bound that cut run
pub mod kuna_calleearitylive; // (kuna) extend a partial argument list when the callee body agrees
pub mod kuna_formatwitness; // (kuna) equal constant formats can witness a partial call's arity
pub mod kuna_inputparamgap; // (kuna) an unused-argument-register run must not veto a later live-in
pub mod kuna_stackarggap; // (kuna) an unwritten argument register ends a call site's argument list
pub mod kuna_gobool; // (kuna) Go boolean-return stale-high narrowing (docs/multilang.md W4)
pub mod kuna_gochanrecv;
pub mod kuna_rustabi; // (kuna) the rustc two-register return: keep the pair, connect it at the call
pub mod kuna_langabi; // (kuna) the ABI seam: per-language `extern` rendering
pub mod kuna_formattail; // (kuna) a resolved format call keeps an open tail through trial scoring
pub mod kuna_protoorder; // (kuna) a callee's recovered prototype, parked for the callers decompiled after it
pub mod kuna_votememo; // (kuna) the value walks the call votes repeat, remembered for one build_localtypes pass
pub mod kuna_calleetrial; // (kuna) an active call-argument trial in a preferred-split register is what a single-function drive may bootstrap
pub mod kuna_callbacktype; // (kuna) a callback takes the prototype of the slot it is passed to
pub mod kuna_calleevote; // (kuna) a callee parameter takes the type every caller passes
pub mod kuna_callerptr; // (kuna) a parameter every caller passes a pointer is a pointer
pub mod kuna_callpush; // (kuna) a call's own return-address push is part of the call
pub mod kuna_callrettype; // (kuna) a call returns the type its callee's recovery gave it
pub mod kuna_condexeret; // (kuna) a return trial failed only on a path ActionConditionalExe removes gets one more pass
pub mod kuna_condexeretuse; // (kuna) a use of a returned value on the branch a re-tested condition rules out does not compete
pub mod kuna_armfloatargs; // (kuna) an ARM hard-float function takes its scalar VFP inputs at their full widths
pub mod kuna_vfpcorepair; // (kuna) a double handed on whole in a core register pair is a double parameter
pub mod kuna_vfpstackvararg; // (kuna) a double a printf-style call takes on the stack is a double parameter
pub mod kuna_armfloatreturn; // (kuna) an ARM hard-float function returns and takes whole VFP values
pub mod kuna_x87return;
pub mod kuna_narrowext; // (kuna) a narrow integer argument or return value is extended as the ABI states
pub mod kuna_narrowret; // (kuna) a call reads the narrow value its callee returns zero-extended
pub(crate) mod kuna_highbyteret;
pub mod kuna_wordreturn; // (kuna) a constant a 32-bit write leaves in the 64-bit return register is the returned word
pub mod kuna_narrowargs; // (kuna) a parameter whose body reads only its low bytes is declared that narrow
pub mod kuna_forwardedargs; // (kuna) the argument registers an indirect call may only forward
pub mod kuna_entryreads; // (kuna) the incoming registers a function's own body reads
pub mod kuna_callerargs; // (kuna) a 32-bit ARM parameter every caller passes narrow is declared that narrow
pub mod kuna_typedcallabi; // (kuna) a declared function-pointer prototype only under the image's float convention
pub mod kuna_varargretreg; // (kuna) a variadic call's argument in the register its value returns in
pub mod kuna_lockedreturnarg; // (kuna) a stated return register stays an input trial of the call
pub mod kuna_wholeinputarg; // (kuna) a stated parameter the caller hands on whole is passed whole
pub mod kuna_stackargstores; // (kuna) the stack-argument slots a caller stores into for one call
mod kuna_varargnamed; // (kuna) the named registers a variadic function hands on to a callee that takes them
pub mod kuna_varargsave; // (kuna) the x86-64 System V register-save prologue is va_start, not code
pub mod kuna_homespill; // (kuna) a Windows x64 argument register spilled to its home slot is a parameter
pub mod kuna_lockedcallargs; // (kuna) argument registers a caller fills against a locked prototype
pub mod kuna_foldedreads;
pub mod kuna_vfpvariadic; // (kuna) a declared ARM hard-float variadic function returns under the base standard
pub mod kuna_varargformat;
pub mod kuna_varargtransfer;
pub mod kuna_varargforward; // (kuna) a declared parameter forwarded unchanged to a variadic call
pub mod kuna_stackpadarg; // (kuna) a stack argument slot whose upper bytes only pad an int
pub mod kuna_varargsharedfloat; // (kuna) a counted variadic double that also feeds an earlier argument
pub(crate) mod kuna_returnscratch;
pub mod kuna_voidret; // (kuna) a function whose result a caller reads returns it
pub mod kuna_writtenreturn; // (kuna) a pointer result every path writes only for the return
pub mod kuna_callerreads; // (kuna) a function decompiled alone returns what its callers read
pub mod kuna_callwide;
pub mod kuna_bejoin; // (kuna) a big-endian pair joins its halves in the ABI's order when its low word is returned on purpose
pub mod kuna_bejoinpass; // (kuna) a big-endian pair a call hands back to the RETURN untouched is one value

pub(crate) mod kuna_customreturn;
pub(crate) mod kuna_stackparamalign;
pub mod kuna_x87emptyreturn;
pub(crate) mod kuna_inputstorage;
pub mod kuna_inputhints; // (kuna) unlocked names and types for recovered inputs
pub mod kuna_swiftcall; // (kuna) Swift calls that may throw, and stale swiftself arguments
pub mod kuna_vcallthis; // (kuna) an indirect call through the table of the object in the first argument register passes it
pub mod kuna_floatregister;
pub mod kuna_x87free;

pub mod kuna_callmechanisms;
pub(crate) mod kuna_pointerslots;
pub(crate) mod kuna_registerslots;
pub(crate) mod kuna_pairslots;
pub(crate) mod kuna_sharedslots;
pub(crate) mod kuna_loopkeep; // (kuna) a hardware loop's registers across a callee that never names them
pub(crate) mod kuna_coldinputs; // (kuna) registers that only a pending write lets through are no arguments
pub(crate) mod kuna_guarddemand; // (kuna) the guard bytes that Carmel functions need, from raw p-code
pub(crate) mod kuna_valueparts; // (kuna) which bytes of a value an operation moves
pub mod kuna_liveresults; // (kuna) the results of void functions that live code uses, for a spec with positional="all"
pub mod kuna_callguards; // (kuna) a Carmel caller sets the guard bytes that its callee reads at the entry
pub mod kuna_cycleargs; // (kuna) a caller decompiled before its callee stated its list drops the slots it leaves out
pub mod kuna_terminalargs; // (kuna) an endless function takes the slots its callers place

pub mod kuna_qualifiedcall;
pub mod kuna_gotimportproto; // (kuna) a type-only declaration binds at a loader-proven MIPS GOT import call
