//! (kuna) `passthrough` — a register a function forwards untouched to a callee
//! that reads it is a parameter of that function too.
//!
//! # The symptom
//!
//! gzip -O2 `gzip_base_name` is `endbr64; jmp gzip_last_component` — it hands
//! its own `rdi` to the callee and returns what the callee returns. kuna recovers
//! the callee as `char *sub_dfd0(char *a0)` in the same run, yet prints
//!
//! ```text
//!   void sub_d290(void) { sub_dfd0(); } // tail-call
//! ```
//!
//! while DWARF says `char *gzip_base_name(char const *fname)`. coreutils df
//! `dir_name` (`call mdir_name; test rax,rax; ...`) and tar's `*_diag` helpers
//! are the same shape without the tail call.
//!
//! # Why the argument is lost
//!
//! A call site's argument trials come from `Heritage::guardCalls`
//! (`heritage.cc:1444`), which registers one for each HERITAGED storage range
//! the callee's model could take a parameter in. A range is heritaged only when
//! some op of the function reads or writes it, and a register the function only
//! forwards is named by no op at all: the call gets no trial for it, so no
//! argument, so the function's own input never has a reader and it gets no
//! parameter either. Where the register IS heritaged (the function also tests
//! it), `AncestorRealistic::execute` (`funcdata_varnode.cc:2159`) refuses the
//! trial anyway, because upstream expects "active movement into the parameter"
//! and an input Varnode sitting at the call slot is the absence of one.
//!
//! # The evidence
//!
//! Only the callee can say whether it wanted the register, and the statement
//! this pass reads is the one `argclobber` reads in the other direction: the
//! callee's own RECOVERED prototype, which [`crate::p4_calls::kuna_protoorder`]
//! states for every callee `decompile-all` decompiled before its callers. For a
//! register `R` at a direct, unlocked, non-variadic call ([`stated_width`]) these hold. An
//! indirect call is not asked this way: it has no callee, and
//! `indirect.rs` takes the register when every known target of the call's slot takes
//! it, by a declared prototype (non-variadic, its own register storage: one with
//! explicit parameter storage is declined) or by a recovered one on the terms below.
//!
//! * the stated prototype has a parameter starting at `R`, and the list is one
//!   `protoorder`'s locking mode would accept as an arity claim
//!   ([`crate::p4_calls::kuna_protoorder::RecoveredTypes::arity_sound`]): all in
//!   registers, the callee's body does not read the register the next parameter
//!   would arrive in (a variadic's register-save prologue does), the list does not
//!   end on the last argument register, and it sits where the convention puts
//!   those types -- or else every register the list names in `R`'s register
//!   file is one the callee's body takes ([`extension_past_gaps`] says what a
//!   register file is). A list that fails this for the core registers says
//!   nothing about them, and the callee's body answers for them as for a
//!   callee that stated nothing ([`refuses_core_registers`]);
//! * the callee's own body READS `R` before writing it on some path, for a value
//!   that reaches something ([`crate::p4_calls::kuna_calleedeadarg`]'s
//!   `proves_input`), or hands it on to a declared parameter or a callee that
//!   takes it; where that bounded walk cannot finish, the registers the callee's
//!   first heritage saw it read ([`crate::kuna_entryreads::callee_takes`]). A
//!   function calling itself asks its own body the same way. So the parameter is
//!   not a recovery artifact of the callee;
//!   a body that hands `R` unwritten to a direct call whose target takes it
//!   on these same terms (`call f; ret`) reads it too, up to three calls deep
//!   ([`crate::p4_calls::kuna_calleedeadarg::reads_through_calls`]);
//! * that read is for something other than a variadic tail
//!   ([`crate::p4_calls::kuna_varargtail`]): a callee whose parameter only
//!   reaches an argument slot the ABI lets a caller leave unset says nothing
//!   about what its callers put there -- openssh `xcalloc`'s third parameter is
//!   gcc's `push %rdx` alignment filler at a variadic call, gnulib `open_safer`'s
//!   is `open`'s `mode`;
//! * every EARLIER parameter the callee states is either forwarded here too or
//!   is one this function's own entry does not write before reading
//!   ([`no_hole_before`]): a claim the positional list can only reach across a
//!   register this function loads itself materializes that register as a
//!   parameter that is nothing -- the `overrec(unsigned long *a0,unsigned long
//!   a1,long a2)` of the `protoorder` fixture, whose `a1` occurs in no
//!   statement and whose one call site passes one argument;
//! * the caller did not set the call up as variadic (`set_up_as_variadic`:
//!   `xor %eax,%eax` before a SysV call), and is not variadic itself
//!   (`tests_the_vararg_count`: `test %al,%al` in its entry block);
//! * the value at the call is the function's own incoming `R` — the SSA input
//!   Varnode itself, never a value any op of the function wrote.
//!
//! The argument is as wide as the callee's body reads it, so a parameter the
//! callee recovered as `rdi` but reads as `edi` becomes the caller's `int`.
//!
//! Nothing is added for a callee that stated nothing: a single-function
//! `kuna decompile`, a narrowed or sharded `decompile-all`, an import,
//! `--option protoorder off`, and under `--option protoorder types` a callee
//! inside a recursive component, all leave every call as it was. Under the
//! default `cycles` a recursive callee states its list like any other, and what
//! it stated is read here on the same terms as any other callee's.
//!
//! # The mechanism
//!
//! The pass only ever adds to a list every other rule has settled. The scoring
//! of a heritaged register is upstream's, and a call left empty by it is often
//! finished by a later rule (`calleearityfwd` fills tar `sysinttostr`'s first
//! tail call from its sibling), which an argument supplied while scoring would
//! turn off.
//!
//! [`claim_untouched_registers`] runs at the end of `ActionFuncLink`, before the
//! first heritage: for a register no op of the function touches, it registers
//! the trial at each call no other call can precede ([`first_calls`]) whose
//! callee states it, and gives the CALL a read of it, exactly as the
//! locked-prototype branch of `funcLinkInput` does. Heritage links that read to
//! the function's input. The claim is recorded on the `Funcdata`; heritage
//! registers the now visible range at every other call as usual, and only the
//! function's own RETURN is kept off it ([`suppresses_return_trial`]).
//!
//! A trial on a claimed range, at any call, is never scored ([`claimed_range`]):
//! it is inactive, where the option-off run's hole-filling trial for the slot
//! starts. Left to `AncestorRealistic`, a register that reaches a call through
//! an earlier call is "killed by call", definitely not used, and `forceNoUse`
//! drops every argument after it (`noop(); twoarg(p,3)` at gcc -O2 lost the `3`).
//!
//! [`capture`] runs first in `buildInputFromTrials`: it keeps the unused trials
//! that stand on the function's own input and satisfy the evidence, and retires
//! the unused ones on claimed ranges so the sibling and body rescues see what
//! they see with the option off. [`extend_pending`] runs last in `ActionActiveParam`: a call's
//! final list, when it is a leading run of the stated one, gains the stated
//! registers that follow it, up to the first the function does not forward in
//! the same register file: a stated `d0` or `xmm0` the call does not get stops
//! the float registers after it, not the core ones the convention fills apart
//! ([`extension_past_gaps`]). `ActionInputPrototype` then makes the function's
//! input a parameter because the call now reads it.
//!
//! A trial left inactive on the function's own value that the callee takes is
//! marked forwarded ([`mark_forwarded`]), and `forceInactiveChain` reads a run
//! of such trials, and of other registers the callee takes, as filled
//! ([`forwarded_evidence`]): three forwarded registers in a row would otherwise
//! cut off the register the caller loads after them
//! (`getprop(fdt,node,name,&len)` printed `getprop()`), leaving no list to
//! extend. A run that holds any other inactive slot is a chain as upstream
//! counts it; past a filled run a stack slot needs the caller's own store into
//! the first one ([`stores_first_stack_arg`]), and a register the callee's
//! decode shows it never takes ends the list.
//!
//! # The tail call's result
//!
//! When every live RETURN is reached from a direct call with nothing in between,
//! every such callee states a non-`void` return in the same register or register
//! pair (a callee with no parameters states its return too), and the function
//! never touches those registers (`stated_tail_return`), each RETURN gets a read
//! of each and the function's return trial for each (`claim_tail_return`). A
//! register that carries no argument (x86 `eax`, MIPS `v0`) may be written before
//! the call, which overwrites it; heritage then reads the claimed register as
//! the low SUBPIECE of the wider one the function wrote. Upstream's `ancestorOpUse` refuses an INDIRECT creation
//! at a RETURN, so [`returns_tail_result`] accepts the one planted at a claimed
//! call, whose output then takes the callee's recovered return type
//! ([`tail_return_type`]). A register pair is kept whole or not at all
//! ([`keep_tail_return_whole`]). The `r0 = r0` an ARM return's mode switch is
//! injected as (`v0 = v0` on MIPS) is not a touch of the returned register
//! ([`is_injected_noop`]), so `bl f; pop {r4,pc}` hands back `f`'s result as
//! `call f; ret` does. The claim yields to a return value the function computes
//! itself in another storage class ([`returns_own_value`]): `bl f;
//! vadd.f32 s0,s16,s16; pop {r4,pc}` returns `s0`, not `f`'s leftover `r0`.
//! A callee with no `protoorder` statement states its return through a
//! single-function drive, which decompiles each [`returned_calls`] callee
//! first and keeps only its return value ([`seed_returned_outputs`],
//! [`Funcdata::kuna_stated_output`]): clang's `push %rax; ...; call f; add
//! $8,%rsp; ret` returns `f`'s result as `decompile-all` prints it, and the
//! call keeps the arguments its own site recovers.
//!
//! The callees may state different widths at the same register (under
//! `narrowret`, on a little-endian image). The widest is taken when every
//! narrower callee states that it zero-extends its value. Otherwise the claim
//! is the narrowest ([`narrowest_tail_width`]), a judgement: a tail jump hands
//! back what its callee leaves, so differing statements mean one of them is
//! wrong or the function is `void`, and the usual cause is a wider statement
//! read from a zero-extending 32-bit write (`mov $-1,%eax` recovered as an
//! `unsigned long` `0xffffffff`). openssh `globexp1` tail-jumps to `glob0` and
//! to `globexp2` (which calls it back), one stated `int` and the other
//! `unsigned long`, and returns `int`. It is wrong for a `void` function whose
//! callees return different widths (perl `Perl_write_to_stderr`), and for a
//! 64-bit callee stated four bytes because its value is a zero-extended 32-bit
//! result. That width must be at least four bytes, an integer in one
//! register, and one whose upper bytes the convention leaves to the caller
//! (x86, AArch64): where the callee extends a narrow return into the whole
//! register (RISC-V, LoongArch, MIPS64, PowerPC64), the narrow callee already
//! returns a valid wide value and the claim is refused.
//!
//! A claimed result narrower than its register can lie in a register that also
//! carries an argument: AArch64 `w0`, where an `unsigned int` callee returns and
//! `x0` holds the first argument. The RETURN's read would then be the only thing
//! that names the register, and the function's input would be as wide as its
//! callee's result. When the result is a low part of the register and no call
//! can precede any of the calls that produce it, the register reaches each as
//! the function's own input, and each gets a read of the whole register and its
//! trial with the RETURN's read ([`whole_register`]), as it has when the callee
//! returns eight bytes. Heritage does not split one byte of a four-byte
//! register from the rest, and the RETURN is then given the call's result in
//! place of the copy of it that is left ([`return_result_directly`]). Where a
//! callee takes the register as its argument the call reads it already and is
//! given nothing.
//!
//! A claimed result is found among its call's output trials wherever it stands
//! ([`claimed_result_trial`]), and a copy of it into the same storage, which
//! is what a RETURN reads where the register was not split, hands on the
//! callee's return type ([`copied_result_type`]).

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::marshal::ElementId;
use kuna_base::space::spacetype;
use kuna_base::types::int4;

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::p0_knowledge::options::on_or_off;
use crate::varnode::Varnode;

mod import_result;
mod indirect;
pub use indirect::{seed as seed_indirect, IndirectCall};
pub(crate) use indirect::{FnFacts as IndirectFacts, ProgramFacts as IndirectProgram};
pub(super) use import_result::recover_declared_result;

/// Marshaling element `<passthrough>` (kuna 4000+ range).
pub const ELEM_PASSTHROUGH: ElementId = ElementId::new("passthrough", 4177);

/// `option passthrough on|off`.
pub struct OptionPassThrough;

impl OptionPassThrough {
    /// The option name.
    pub const NAME: &'static str = "passthrough";

    /// Resolve `on|off|bodies` into `Architecture::pass_through` and
    /// `Architecture::pass_through_imports`, with the confirmation message.
    /// `bodies` keeps every rule but the declared import result.
    pub fn apply(&self, p1: &str) -> KunaResult<(bool, bool, String)> {
        if p1 == "bodies" {
            return Ok((true, false, "Forwarded-register recovery turned on without declared import results".into()));
        }
        let val = on_or_off(p1)?;
        let prop = if val { "on" } else { "off" };
        Ok((val, val, format!("Forwarded-register parameter recovery turned {prop}")))
    }
}

/// A register range this pass made visible to heritage, and the sites whose
/// trial for it the pass owns.
#[derive(Clone, Debug)]
pub struct PassThroughClaim {
    /// The register storage.
    pub addr: Address,
    /// Its size in bytes.
    pub size: int4,
    /// The CALL ops that own an ARGUMENT trial for it.
    pub arg_owners: Vec<OpId>,
    /// The CALL ops that own a RETURN-VALUE trial for it: the tail calls whose
    /// result every RETURN of the function hands back.
    pub ret_owners: Vec<OpId>,
    /// Some op of the function reads or writes the range itself, so heritage
    /// visits it with the option off too.
    pub body_touches: bool,
    /// A RETURN reached from no call hands back the function's own value in the
    /// range beside the tail calls (`mixedtailret`).
    pub beside_own: bool,
    /// The range is the low part of a register the producing calls were given
    /// a read of whole ([`whole_register`]).
    pub whole: bool,
}

/// How many bytes of `[addr, addr+size)` the callee of `fc` takes as a
/// parameter, by its own recovered prototype and its own body.
///
/// The stated prototype must have a parameter starting at `addr`, and the
/// callee's body must take it ([`crate::kuna_entryreads::callee_takes`]); the
/// answer is the narrowest of the range, that parameter and what the body
/// consumes, so a register the callee reads as `edi` is passed as the `int` it
/// is. A call of the function to itself asks its own body instead
/// ([`self_takes`]). `None` for a locked or variadic call spec (its argument
/// list is not recovered from trials), an indirect call no known slot names, a call the caller set
/// up as variadic, a stated list that is not an arity claim and names a
/// register of `addr`'s register file the body does not take, a register the
/// callee's body is not seen taking, a register the calling function's own
/// prototype could not take as a parameter, and any call of a variadic
/// function. A callee that stated nothing, and a core register of a list
/// refused that way ([`refuses_core_registers`]), are answered by the callee's
/// body ([`body_width`]).
pub fn stated_width(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> Option<int4> {
    if !data.get_arch().pass_through {
        return None;
    }
    stated_width_any(data, fc, addr, size)
}

/// [`stated_width`] whether or not the option is on.
fn stated_width_any(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> Option<int4> {
    if size <= 0 || data.kuna_passthrough_variadic() {
        return None;
    }
    if fc.is_input_locked() || fc.is_dotdotdot() {
        return None;
    }
    let op = fc.get_op();
    let is_call = data.obank().get(op).map(|o| !o.is_dead() && o.code() == OpCode::CPUI_CALL).unwrap_or(false);
    if let Some(ind) = data.kuna_passthrough_indirect(op) {
        if !is_register(addr) || data.kuna_passthrough_vararg_calls().contains(&op) {
            return None;
        }
        let (_, taken) = ind.takes.iter().find(|(a, _)| a == addr)?;
        let width = size.min(*taken);
        return (general_purpose(fc.proto(), addr, width) && data.get_func_proto().possible_input_param(addr, width))
            .then_some(width);
    }
    if !is_call || !is_register(addr) || data.kuna_passthrough_vararg_calls().contains(&op) {
        return None;
    }
    let entry = fc.get_entry_address();
    if entry == data.get_address() {
        if !general_purpose(data.get_func_proto(), addr, size) || !self_takes(data, addr, size) {
            return None;
        }
        let seen = data.kuna_entry_reads().and_then(|r| r.width(addr)).unwrap_or(size).min(size);
        let width = match data.kuna_callee_entry_dead(entry).filter(|f| f.is_complete()) {
            Some(f) => f.live_input_width(addr, size).map_or(seen, |w| w.min(seen)),
            None => seen,
        };
        return data.get_func_proto().possible_input_param(addr, width).then_some(width);
    }
    let Some(stated) = data.kuna_protoorder_types(entry) else {
        return body_width(data, fc, addr, size);
    };
    if stated.vararg_tail.iter().any(|a| a == addr) {
        return None;
    }
    if refuses_core_registers(data, fc.proto(), entry, stated) {
        if let Some(width) = body_width(data, fc, addr, size) {
            return Some(width);
        }
    }
    let (stated_size, stated_type) = stated
        .inputs
        .iter()
        .find(|(a, _, _)| a == addr)
        .map(|(_, s, t)| (*s, t))?;
    if crate::kuna_armfloatargs::partial_float(data, stated_size, stated_type, size) {
        return None;
    }
    let size = size.min(stated_size);
    let float = stated_type.get_metatype() == crate::dtype::type_metatype::TYPE_FLOAT;
    if !general_purpose(fc.proto(), addr, size) && !float {
        let facts = data.kuna_callee_entry_through(entry).or_else(|| data.kuna_callee_entry_dead(entry))?;
        if !stated.arity_sound || !facts.proves_input(addr, size) {
            return None;
        }
        let width = facts.live_input_width(addr, size).unwrap_or(size);
        return data.get_func_proto().possible_input_param(addr, width).then_some(width);
    }
    let takes = |a: &Address, s: int4, strict: bool| crate::kuna_entryreads::callee_takes(data, entry, a, s, strict);
    let read = if stated.arity_sound {
        takes(addr, size, false)
    } else {
        let named = |same_file: bool| {
            let file = if same_file { register_file(fc.proto(), addr, size) } else { None };
            stated
                .inputs
                .iter()
                .filter(|(a, s, _)| is_register(a) && (!same_file || register_file(fc.proto(), a, *s) == file))
                .all(|(a, s, _)| takes(a, *s, true))
        };
        takes(addr, size, true) && (named(false) || named(true))
    };
    if !read {
        return None;
    }
    let facts = data
        .kuna_callee_entry_through(entry)
        .or_else(|| data.kuna_callee_entry_dead(entry))
        .filter(|f| f.is_complete());
    let seen = stated.reads.iter().find(|(a, _)| a == addr).map_or(size, |(_, w)| (*w).min(size));
    let width = match &facts {
        Some(f) => f.live_input_width(addr, size).map_or(seen, |w| w.min(seen)),
        None => seen,
    };
    data.get_func_proto().possible_input_param(addr, width).then_some(width)
}

/// Does [`stated_width`] refuse every general-purpose register `stated` names?
/// It does when the list is no arity claim and names a general-purpose register
/// the callee's body does not take: a recovery that over-reached (ChibiOS
/// `chCondWaitTimeoutS(cp, timeout)` recovered with four parameters on
/// Cortex-M, where four fill the register file). Such a statement says nothing
/// about the core registers, so the callee's body answers for them as it does
/// for a callee that stated nothing ([`body_registers`]). The other register
/// files keep the statement's terms.
fn refuses_core_registers(
    data: &Funcdata,
    proto: &crate::fspec::FuncProto,
    entry: &Address,
    stated: &crate::kuna_protoorder::RecoveredTypes,
) -> bool {
    let general = Some(crate::dtype::type_class::TYPECLASS_GENERAL);
    !stated.arity_sound
        && stated
            .inputs
            .iter()
            .filter(|(a, s, _)| is_register(a) && register_file(proto, a, *s) == general)
            .any(|(a, s, _)| !crate::kuna_entryreads::callee_takes(data, entry, a, *s, true))
}

/// Is `[addr, addr+size)` in a general-purpose input register of `proto`'s
/// model? The body's own reads answer only for those, and for a register the
/// callee's statement types as a float: a callee that only moves its `float` in
/// `xmm0` is recovered with an integer parameter, and a forward of that
/// register gives its wrapper a parameter of the wrong kind.
fn general_purpose(proto: &crate::fspec::FuncProto, addr: &Address, size: int4) -> bool {
    proto.has_model()
        && proto.model().input().get_entry().iter().any(|e| {
            e.get_type() == crate::dtype::type_class::TYPECLASS_GENERAL && e.justified_contain(addr, size) >= 0
        })
}

/// Does the function's own body take `[addr, addr+size)`: its complete entry
/// decode reads it, or it hands it to a declared parameter; without a complete
/// decode, its first heritage saw it read ([`crate::kuna_entryreads`]).
fn self_takes(data: &Funcdata, addr: &Address, size: int4) -> bool {
    let Some(own) = data.kuna_entry_reads() else { return false };
    match data.kuna_callee_entry_dead(data.get_address()).filter(|f| f.is_complete()) {
        Some(f) => f.reads_low_byte(addr, size, false, true) || crate::kuna_entryreads::overlaps(&own.declared, addr, size),
        None => own.takes(addr, size),
    }
}

/// The argument registers a callee that stated nothing takes by its own body:
/// the leading run of `proto`'s general-purpose argument registers whose low
/// byte the callee's complete entry decode reads for a value that reaches
/// something. A register the callee only stores, alone or with others, is
/// not read: a variadic callee's register-save prologue (`mov %rsi,0x28(%rsp)`,
/// `sw $a1,4($sp)`, `stp x2,x3,[sp,#16]`) stores every argument register after
/// its named ones, and a push that pads the stack stores one it never set.
///
/// `None` for the function itself, a callee `protoorder` stated, a body the
/// decode could not finish (an import, a thunk, a body past the budget), and
/// an empty run.
fn body_registers(data: &Funcdata, proto: &crate::fspec::FuncProto, entry: &Address, call: OpId) -> Option<Vec<(Address, int4)>> {
    body_run(data, proto, entry, call).map(|(run, _)| run)
}

/// The general-purpose register entries of `model`'s input list, in order.
pub(crate) fn general_arg_registers(model: &crate::fspec::ProtoModel) -> Vec<(Address, int4)> {
    model
        .input()
        .get_entry()
        .iter()
        .filter(|e| e.get_type() == crate::dtype::type_class::TYPECLASS_GENERAL)
        .map(|e| (Address::new(std::rc::Rc::clone(e.get_space()), e.get_base()), e.get_size()))
        .filter(|(a, _)| is_register(a))
        .collect()
}

/// The leading run of `regs` a body takes: its own decode `dead` reads the low
/// byte for a value that reaches something, other than only to store it in a
/// pair (`only_paired`: the AArch64 variadic saves, gcc's `stp x1, x2` ..
/// `stp x5, x6` then `str x7`), or, for a register the body does not touch
/// before a direct call, `through` shows that call's target taking it
/// ([`crate::p4_calls::kuna_calleedeadarg::reads_through_calls`]).
///
/// A run that reaches the last register is no arity claim and comes back
/// empty, the `RegisterFileFull` decline `protoorder` applies to a stated
/// list: gcc's x86-64 variadic prologue saves `rsi`..`r9` one store each, so
/// the run of a variadic callee, and of every function that reaches one on an
/// error path, is the whole file.
/// With `full` the whole file is kept: the call it is asked for hands the
/// callee a stack argument ([`stores_first_stack_arg`]), which the convention passes
/// only past a full register file.
pub(crate) fn taken_run(
    dead: &crate::kuna_calleedeadarg::CalleeEntryDead,
    through: Option<&crate::kuna_calleedeadarg::CalleeEntryDead>,
    regs: &[(Address, int4)],
    full: bool,
) -> Vec<(Address, int4)> {
    let run: Vec<(Address, int4)> = regs
        .iter()
        .take_while(|(a, s)| {
            (dead.reads_low_byte(a, *s, false, true) && !dead.only_paired(a, *s))
                || through.is_some_and(|t| t.proves_input(a, *s) && !dead.proves_read(a, *s))
        })
        .cloned()
        .collect();
    if run.len() == regs.len() && !full {
        return Vec::new();
    }
    run
}

/// [`body_registers`] with the argument register the run stops at, if any.
fn body_run(
    data: &Funcdata,
    proto: &crate::fspec::FuncProto,
    entry: &Address,
    call: OpId,
) -> Option<(Vec<(Address, int4)>, Option<(Address, int4)>)> {
    if entry == data.get_address() || !proto.has_model() {
        return None;
    }
    if data.kuna_protoorder_types(entry).is_some_and(|stated| !refuses_core_registers(data, proto, entry, stated)) {
        return None;
    }
    let dead = data.kuna_callee_entry_dead(entry).filter(|f| f.is_complete())?;
    let regs = general_arg_registers(proto.model());
    let full = data.kuna_passthrough_stack_arg_calls().contains(&call);
    let run = taken_run(dead, data.kuna_callee_entry_through(entry), &regs, full);
    let stop = regs.get(run.len()).cloned();
    (!run.is_empty()).then_some((run, stop))
}

/// Did the caller load the register a callee's [`body_run`] stops at with a
/// value it passes, where the callee's body does not prove it dead?
///
/// A run the body decode ends short of a register it cannot see the callee
/// overwrite (the walk is cut at a nested call) is bounded only by what the
/// caller put there, on the terms `calleearitycut` and `calleearityscratch`
/// bound a body-read run: a register the caller left alone, or one whose
/// trial scored inactive (scratch the caller consumed itself), ends the list;
/// a constant, or a value used for nothing but the call, may be a further
/// argument, and a list cut in front of it would hide it.
fn body_boundary_loaded(fc: &FuncCallSpecs, data: &Funcdata) -> bool {
    let entry = fc.get_entry_address();
    let Some((_, Some((baddr, bsize)))) = body_run(data, fc.proto(), entry, fc.get_op()) else { return false };
    if data.kuna_callee_entry_dead(entry).is_some_and(|f| f.proves_dead(&baddr, bsize)) {
        return false;
    }
    let op = fc.get_op();
    let active = fc.active_input();
    (0..active.get_num_trials()).map(|i| active.get_trial(i)).any(|t| {
        if t.is_definitely_not_used() || t.is_unref() || t.get_slot() < 1 {
            return false;
        }
        let (ta, toff) = (t.get_address(), t.get_address().get_offset());
        let same_space = ta.get_space().map(|s| s.get_index()) == baddr.get_space().map(|s| s.get_index());
        let boff = baddr.get_offset();
        if !same_space || toff >= boff + bsize as u64 || boff >= toff + t.get_size() as u64 {
            return false;
        }
        let Some(v) = data.obank().get(op).and_then(|o| o.get_in(t.get_slot())).and_then(|v| data.vbank().get(v)) else {
            return false;
        };
        v.is_constant() || (v.is_written() && t.is_active())
    })
}

/// [`stated_width`] for a callee that stated nothing: the register is in its
/// [`body_registers`] run, and the argument is as wide as the body reads it.
fn body_width(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> Option<int4> {
    let entry = fc.get_entry_address();
    let (_, whole) = body_registers(data, fc.proto(), entry, fc.get_op())?.into_iter().find(|(a, _)| a == addr)?;
    let size = size.min(whole);
    let facts = data.kuna_callee_entry_through(entry).or_else(|| data.kuna_callee_entry_dead(entry))?;
    let width = facts.live_input_width(addr, size).unwrap_or(size);
    data.get_func_proto().possible_input_param(addr, width).then_some(width)
}

/// The registers the callee at `entry` takes, in order: its `protoorder`
/// statement, or, for a call of the function to itself, the argument registers
/// of its model up to the first its own body does not read; for a callee that
/// stated nothing, its [`body_registers`] under `proto`.
fn stated_registers(data: &Funcdata, proto: &crate::fspec::FuncProto, entry: &Address, call: OpId) -> Option<Vec<Address>> {
    if let Some(ind) = data.kuna_passthrough_indirect(call) {
        return Some(ind.takes.iter().map(|(a, _)| a.clone()).collect());
    }
    if let Some(run) = body_registers(data, proto, entry, call) {
        return Some(run.into_iter().map(|(a, _)| a).collect());
    }
    if entry == data.get_address() {
        data.kuna_entry_reads()?;
        let proto = data.get_func_proto();
        if !proto.has_model() {
            return None;
        }
        let mut out = Vec::new();
        for e in proto.model().input().get_entry() {
            if e.get_type() != crate::dtype::type_class::TYPECLASS_GENERAL || e.get_space().get_type() != spacetype::IPTR_PROCESSOR {
                continue;
            }
            let a = Address::new(std::rc::Rc::clone(e.get_space()), e.get_base());
            if !self_takes(data, &a, e.get_size()) {
                break;
            }
            out.push(a);
        }
        return Some(out);
    }
    Some(data.kuna_protoorder_types(entry)?.inputs.iter().map(|(a, _, _)| a.clone()).collect())
}

/// Does `[addr, addr+size)` hold nothing a call takes but something it gives
/// back -- the return register on a convention that passes no argument in it?
///
/// A register a locked parameter lies inside carries that argument
/// ([`holds_locked_parameter`]).
fn return_only(proto: &crate::fspec::FuncProto, addr: &Address, size: int4) -> bool {
    is_register(addr)
        && proto.characterize_as_output(addr, size) != crate::fspec::Containment::NoContainment
        && !proto.possible_input_param(addr, size)
        && !holds_locked_parameter(proto, addr, size)
}

/// Does `[addr, addr+size)` contain the storage of a parameter `proto` locks?
///
/// `possible_input_param` asks a locked prototype whether the range lies
/// inside a parameter. A parameter narrower than its register is the other
/// way round: PPC32 `mr r5,r4` reads all of `r4` to forward a `char` locked
/// into its low byte, and `r4` is also the second register of a returned pair.
fn holds_locked_parameter(proto: &crate::fspec::FuncProto, addr: &Address, size: int4) -> bool {
    proto.has_store()
        && (0..proto.num_params()).filter_map(|i| proto.get_param(i)).any(|param| {
            param.is_type_locked() && addr.justified_contain(size, &param.get_address(), param.get_size(), false) >= 0
        })
}

/// Did the caller set call spec `idx` up as a variadic call?
///
/// A register that carries no argument but the return value is written, and
/// not read again except by the writing instruction's own ops -- its operands
/// and its flag computation -- between the call and the last call or block start
/// before it: `xor %eax,%eax` before a SysV variadic call is the
/// vector-register count in `al`,
/// and nothing else has a reason to write the register the call is about to
/// overwrite. A variadic callee's recovered list can stop on a tail
/// register its body saves (gnulib `open_safer(char const *,int,...)` saves only
/// `rdx`), so the caller's side is what says the tail is optional. An injected
/// no-op (a MIPS mode switch's `v0 = v0`) is neither read nor write. A call that
/// reads its own target from the register (`mov hook(%rip),%rax; jmp *%rax`) says
/// what the write is for: the target, not a count.
pub(crate) fn set_up_as_variadic(data: &Funcdata, idx: int4) -> bool {
    let fc = data.get_call_specs(idx);
    let proto = fc.proto();
    let target = data.obank().get(fc.get_op()).and_then(|o| o.get_in(0)).and_then(|v| data.vbank().get(v));
    if target.is_some_and(|v| vector_count_register(proto, v.get_addr(), v.get_size())) {
        return false;
    }
    let mut cur = data.op_previous_op(fc.get_op());
    // The instruction whose ops have read the register so far. Walking back, an
    // instruction's flag computation is reached BEFORE the write it derives
    // from, and `xor %eax,%eax` -- the idiom gcc actually emits for the vector
    // count -- reads the register it zeroes twice over: once as its own operand,
    // once in `ZF = (EAX == 0)`. Those reads are the writing instruction's own,
    // and only a read by some OTHER instruction says the register was carrying
    // something the call is about to take.
    let mut read_at: Option<Address> = None;
    while let Some(op) = cur {
        let Some(o) = data.obank().get(op) else { return false };
        if matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER) {
            return false;
        }
        if is_injected_noop(data, op) {
            cur = data.op_previous_op(op);
            continue;
        }
        let reads_it = (0..o.num_input()).filter_map(|i| o.get_in(i)).any(|v| {
            data.vbank().get(v).map(|v| return_only(proto, v.get_addr(), v.get_size())).unwrap_or(false)
        });
        if reads_it {
            match &read_at {
                Some(a) if a != o.get_addr() => return false,
                Some(_) => {}
                None => read_at = Some(o.get_addr().clone()),
            }
        }
        let writes_it = o
            .get_out()
            .and_then(|v| data.vbank().get(v))
            .map(|v| return_only(proto, v.get_addr(), v.get_size()))
            .unwrap_or(false);
        if writes_it {
            return read_at.as_ref().is_none_or(|a| a == o.get_addr());
        }
        cur = data.op_previous_op(op);
    }
    false
}

/// Does the caller store into the first stack-argument slot of the direct
/// call `op`, between the call and the last call or block start before it?
///
/// Asked before heritage, of the raw p-code: the stack pointer's changes are
/// followed back from the call, and a `STORE` through the stack pointer that
/// lands where the callee's convention puts its first stack parameter (`push
/// $0`, clang's `mov $0,(%rsp)` after an aligning `push %rax`) is the caller
/// passing an argument past the argument registers. A store of a register
/// (`mov %rbx,(%rsp)`) is not ([`holds_register`]), except on a target that
/// passes stack arguments only as registers it stores
/// ([`stores_registers_as_arguments`]), where a register the caller wrote
/// since the last call or block start is (ARM's `ldr r4,[sp,#24]; str
/// r4,[sp]`). Before heritage a temporary is not yet linked to the op that
/// wrote it, so the address a store goes through is followed back within the
/// store's own instruction ([`stack_offset`]), and a `push`, whose value goes
/// through a temporary, counts unless it is a [`prologue_push`].
fn stores_first_stack_arg(data: &Funcdata, op: OpId) -> bool {
    let Some(idx) = data.get_call_specs_index(op) else { return false };
    let proto = data.get_call_specs(idx).proto();
    if !proto.has_model() || proto.is_dotdotdot() || data.obank().get(op).is_none_or(|o| o.code() != OpCode::CPUI_CALL) {
        return false;
    }
    let extrapop = proto.get_extra_pop();
    if extrapop == crate::fspec::EXTRAPOP_UNKNOWN {
        return false;
    }
    let Some(base) = proto.model().input().get_entry().iter().find_map(|e| {
        (e.get_space().get_type() == spacetype::IPTR_SPACEBASE).then(|| e.get_base() as i64)
    }) else {
        return false;
    };
    let Some(sp) = crate::p4_calls::kuna_spillargtrial::stack_pointer_storage(data) else { return false };
    let is_sp = |v: &Varnode| {
        sp.space.as_ref().is_some_and(|s| v.get_space().get_index() == s.get_index())
            && v.get_offset() == sp.offset
            && v.get_size() as u32 == sp.size
    };
    let slot = base - extrapop as i64;
    let from_registers = data.get_arch().stack_args_from_registers;
    let mut delta: i64 = 0;
    let call_at = data.obank().get(op).map(|o| o.get_addr().clone());
    let mut cur = data.op_previous_op(op);
    let mut budget = 64;
    while let Some(prev) = cur {
        budget -= 1;
        let Some(o) = data.obank().get(prev) else { return false };
        if call_at.as_ref() == Some(o.get_addr()) {
            cur = data.op_previous_op(prev);
            continue;
        }
        if budget == 0
            || matches!(
                o.code(),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND
            )
        {
            return false;
        }
        if o.code() == OpCode::CPUI_STORE {
            let at = if from_registers {
                o.get_in(1).and_then(|a| stack_offset(data, prev, a, &is_sp, 2))
            } else {
                o.get_in(1).and_then(|v| data.vbank().get(v)).and_then(|a| {
                    if is_sp(a) {
                        return Some(0);
                    }
                    let d = data.obank().get(a.get_def()?)?;
                    d.get_in(0).and_then(|v| data.vbank().get(v)).filter(|v| is_sp(v))?;
                    match d.code() {
                        OpCode::CPUI_COPY => Some(0),
                        OpCode::CPUI_INT_ADD => {
                            let c = d.get_in(1).and_then(|v| data.vbank().get(v)).filter(|v| v.is_constant())?;
                            Some(kuna_base::address::sign_extend_sized(c.get_offset(), c.get_size(), 8) as i64)
                        }
                        _ => None,
                    }
                })
            };
            if at.is_some_and(|off| off + delta == slot) {
                if from_registers {
                    return written_before(data, prev, o.get_in(2)) && !takes_short_of_stack(data, idx);
                }
                return !holds_register(data, o.get_in(2)) && !prologue_push(data, prev, proto);
            }
        }
        if o.get_out().and_then(|v| data.vbank().get(v)).is_some_and(is_sp) {
            let step = (o.code() == OpCode::CPUI_INT_ADD || o.code() == OpCode::CPUI_INT_SUB)
                .then(|| {
                    o.get_in(0).and_then(|v| data.vbank().get(v)).filter(|v| is_sp(v))?;
                    o.get_in(1).and_then(|v| data.vbank().get(v)).filter(|v| v.is_constant()).map(|c| kuna_base::address::sign_extend_sized(c.get_offset(), c.get_size(), 8) as i64)
                })
                .flatten();
            match step {
                Some(c) if o.code() == OpCode::CPUI_INT_ADD => delta -= c,
                Some(c) => delta += c,
                None => return false,
            }
        }
        cur = data.op_previous_op(prev);
    }
    false
}

/// Does the callee of call spec `idx` decline the last of its convention's
/// argument registers: its `protoorder` statement names only registers, not
/// that one, or its complete body decode shows it never takes it
/// ([`crate::kuna_calleedeadarg::CalleeEntryDead::never_takes`])? A stack
/// argument is passed only past a full register file, so a register store
/// into the first stack-argument slot of such a call fills a local of the
/// caller: PowerPC gcc zeroes a struct at `8(r1)` through `r10` before a call
/// taking `r3`..`r9` (`li r10,0; stw r10,8(r1)`).
fn takes_short_of_stack(data: &Funcdata, idx: int4) -> bool {
    let fc = data.get_call_specs(idx);
    let (proto, entry) = (fc.proto(), fc.get_entry_address());
    if entry == data.get_address() || !proto.has_model() {
        return false;
    }
    let regs = general_arg_registers(proto.model());
    let Some((last, last_size)) = regs.last() else { return false };
    if let Some(types) = data.kuna_protoorder_types(entry) {
        return types.inputs.iter().all(|(a, s, _)| {
            is_register(a) && !(within(a, *s, last, *last_size) || within(last, *last_size, a, *s))
        });
    }
    data.kuna_callee_entry_dead(entry).is_some_and(|dead| dead.is_complete() && dead.never_takes(last, *last_size))
}

/// Does the target pass a stack argument only as a register it stores, having
/// no push to pass one with, and keep nothing of its own in the first
/// stack-argument slot? ARM, AArch64, PowerPC and RISC-V compilers store every
/// stack argument from a register (`str r4,[sp]`), so there the register a
/// store names is no save by itself. MIPS is not one: o32 code saves the global
/// pointer it computed into that slot (`sw gp,16(sp)`) around each call.
pub(crate) fn stores_registers_as_arguments(archid: &str) -> bool {
    ["ARM:", "AARCH64:", "PowerPC:", "RISCV:"].iter().any(|p| archid.starts_with(p))
}

/// The offset from the stack pointer of the raw address `addr` a STORE at
/// `store` goes through: the stack pointer itself, or a temporary its own
/// instruction computes from it with COPYs and constant INT_ADDs, followed
/// back at most `depth` steps (`strd r4,r4,[sp,#4]` copies the address once).
fn stack_offset(data: &Funcdata, store: OpId, addr: VarnodeId, is_sp: &dyn Fn(&Varnode) -> bool, depth: u32) -> Option<i64> {
    let a = data.vbank().get(addr)?;
    if is_sp(a) {
        return Some(0);
    }
    if a.get_space().get_type() != spacetype::IPTR_INTERNAL {
        return None;
    }
    let at = data.obank().get(store)?.get_addr().clone();
    let mut cur = data.op_previous_op(store);
    while let Some(prev) = cur {
        let o = data.obank().get(prev)?;
        if *o.get_addr() != at {
            return None;
        }
        let writes = o.get_out().and_then(|w| data.vbank().get(w)).is_some_and(|w| {
            w.get_space().get_index() == a.get_space().get_index()
                && w.get_offset() == a.get_offset()
                && w.get_size() == a.get_size()
        });
        if writes {
            let from = |i: int4| -> Option<i64> {
                let v = o.get_in(i)?;
                if data.vbank().get(v).is_some_and(|v| is_sp(v)) {
                    return Some(0);
                }
                depth.checked_sub(1).and_then(|d| stack_offset(data, prev, v, is_sp, d))
            };
            return match o.code() {
                OpCode::CPUI_COPY => from(0),
                OpCode::CPUI_INT_ADD => {
                    let c = o.get_in(1).and_then(|v| data.vbank().get(v)).filter(|v| v.is_constant())?;
                    Some(from(0)? + kuna_base::address::sign_extend_sized(c.get_offset(), c.get_size(), 8) as i64)
                }
                _ => None,
            };
        }
        cur = data.op_previous_op(prev);
    }
    None
}

/// Is `vn` a constant, or a register the ops before the raw `store`, back to
/// the last call, branch or block start, write whole? Asked on a
/// [`stores_registers_as_arguments`] target, where that is the caller passing
/// a value it put in place, not saving one it was handed.
fn written_before(data: &Funcdata, store: OpId, vn: Option<VarnodeId>) -> bool {
    let Some(v) = vn.and_then(|v| data.vbank().get(v)) else { return false };
    if v.is_constant() {
        return true;
    }
    if !is_register(v.get_addr()) {
        return false;
    }
    let (addr, size) = (v.get_addr().clone(), v.get_size());
    let mut cur = data.op_previous_op(store);
    let mut budget = 64;
    while let Some(prev) = cur {
        budget -= 1;
        let Some(o) = data.obank().get(prev) else { return false };
        if budget == 0
            || matches!(
                o.code(),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND
            )
        {
            return false;
        }
        if let Some(w) = o.get_out().and_then(|w| data.vbank().get(w)) {
            let same = w.get_space().get_index() == v.get_space().get_index();
            if same && w.get_offset() <= addr.get_offset() && addr.get_offset() + size as u64 <= w.get_offset() + w.get_size() as u64 {
                return true;
            }
        }
        cur = data.op_previous_op(prev);
    }
    false
}

/// Is `vn` a register's value as it stands, directly or through a linked COPY
/// into a temporary? Of the raw p-code only the first holds: a `push`'s
/// temporary is not yet linked to the COPY that filled it ([`prologue_push`]).
fn holds_register(data: &Funcdata, vn: Option<VarnodeId>) -> bool {
    let Some(v) = vn.and_then(|v| data.vbank().get(v)) else { return true };
    if is_register(v.get_addr()) {
        return true;
    }
    v.get_def()
        .and_then(|d| data.obank().get(d))
        .filter(|d| d.code() == OpCode::CPUI_COPY)
        .and_then(|d| d.get_in(0))
        .and_then(|i| data.vbank().get(i))
        .is_some_and(|i| is_register(i.get_addr()))
}

/// Is the raw `store` a prologue's push of a register that is no argument
/// register of the callee's model: the instruction COPYs the register into the
/// temporary it stores, and nothing back to the function's entry, or to the
/// start of an entry block nothing jumps back into (past an `endbr64`, which
/// lifts to no p-code), writes it or calls? gcc's `push %rbx` and clang's
/// aligning `push %rax` just before a call
/// save or pad, and pass nothing; `push %r9` (a forwarded parameter) and a
/// push of a register the function computed are arguments.
fn prologue_push(data: &Funcdata, store: OpId, proto: &crate::fspec::FuncProto) -> bool {
    let Some(v) = data.obank().get(store).and_then(|o| o.get_in(2)).and_then(|v| data.vbank().get(v)) else { return false };
    let Some(at) = data.obank().get(store).map(|o| o.get_addr().clone()) else { return false };
    let mut reg = None;
    let mut cur = data.op_previous_op(store);
    while let Some(prev) = cur {
        let Some(o) = data.obank().get(prev) else { return false };
        if *o.get_addr() != at {
            break;
        }
        if o.get_out().and_then(|w| data.vbank().get(w)).is_some_and(|w| w.get_addr() == v.get_addr() && w.get_size() == v.get_size()) {
            reg = (o.code() == OpCode::CPUI_COPY)
                .then(|| o.get_in(0).and_then(|i| data.vbank().get(i)))
                .flatten()
                .filter(|i| is_register(i.get_addr()))
                .map(|i| (i.get_addr().clone(), i.get_size()));
            break;
        }
        cur = data.op_previous_op(prev);
    }
    let Some((raddr, rsize)) = reg else { return false };
    let overlaps = |a: &Address, s: int4| {
        a.get_space().map(|x| x.get_index()) == raddr.get_space().map(|x| x.get_index())
            && a.get_offset() < raddr.get_offset() + rsize as u64
            && raddr.get_offset() < a.get_offset() + s.max(0) as u64
    };
    if general_arg_registers(proto.model()).iter().any(|(a, s)| overlaps(a, *s)) {
        return false;
    }
    let entry = data.get_address().clone();
    let mut cur = Some(store);
    let mut budget = 64;
    let mut at_entry = false;
    while let Some(prev) = cur {
        budget -= 1;
        let Some(o) = data.obank().get(prev) else { return false };
        if at_entry && *o.get_addr() != entry {
            return true;
        }
        if budget == 0
            || matches!(
                o.code(),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND
            )
            || (*o.get_addr() != at && o.get_out().and_then(|w| data.vbank().get(w)).is_some_and(|w| overlaps(w.get_addr(), w.get_size())))
        {
            return false;
        }
        at_entry |= *o.get_addr() == entry;
        cur = data.op_previous_op(prev);
    }
    at_entry
        || data.obank().get(store).and_then(|o| o.get_parent()).is_some_and(|b| {
            let bl = data.bblocks_ref().block(b);
            bl.is_entry_point() && bl.size_in() == 0
        })
}

/// Is the function itself variadic -- does its entry block read a register
/// that carries no argument but the return value before writing it or calling
/// anything (a SysV register-save prologue's `test %al,%al`)?
///
/// Asked before heritage, of the raw p-code. Such a function's own parameter
/// recovery reads every register the prologue saves, so an argument this pass
/// supplies is what tips the saved tail into its list: gnulib
/// `version_etc(FILE *,char const *,char const *,char const *,...)` would come
/// out with fourteen parameters. A read that only stores the register does not
/// count: clang's `push %rax` reserves an aligned stack slot, and is no
/// `test %al,%al`.
pub(crate) fn tests_the_vararg_count(data: &Funcdata) -> bool {
    vararg_count_read(data, false, true)
}

/// [`tests_the_vararg_count`] without the reads an op makes whose result does
/// not depend on the register ([`reads_formally`]): `xor %eax,%eax` and `pxor
/// %xmm0,%xmm0` zero it, and are no `test %al,%al`. What the callee-read rule
/// asks of the calling function (`kuna_calleereadarg`). `passthrough` still
/// counts them: its vararg-tail statement (`kuna_varargtail`) reads every
/// argument of a call the function set up as variadic as one a caller may
/// leave unset, so a wrapper that zeroes `eax` for its own variadic call
/// (gnulib `dup_safer`, `return fcntl(fd, F_DUPFD, 3)`) would state its `fd`
/// optional, and every caller would drop it.
pub(crate) fn reads_the_vararg_count(data: &Funcdata) -> bool {
    vararg_count_read(data, false, false)
}

/// Does the entry block read the return-only register before writing it,
/// counting a read by a `STORE` of its value only with `stores`, and a formal
/// read ([`reads_formally`]) only with `formal`? An injected no-op moves
/// nothing: a MIPS mode switch's `v0 = v0` is no such read.
fn vararg_count_read(data: &Funcdata, stores: bool, formal: bool) -> bool {
    if data.bblocks_get_size() == 0 {
        return false;
    }
    let proto = data.get_func_proto();
    let mut written: Vec<(u64, int4)> = Vec::new();
    let mut cur = data.bb_op_head(data.bblocks_get_block(0));
    while let Some(op) = cur {
        let Some(o) = data.obank().get(op) else { return false };
        if matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER) {
            return false;
        }
        if is_injected_noop(data, op) {
            cur = o.basic_neighbours().1;
            continue;
        }
        let skip = !formal && reads_formally(data, op);
        for i in 0..o.num_input() {
            if skip || (!stores && ((i == 2 && o.code() == OpCode::CPUI_STORE) || only_stored(data, op))) {
                continue;
            }
            let Some(v) = o.get_in(i).and_then(|v| data.vbank().get(v)) else { continue };
            if !return_only(proto, v.get_addr(), v.get_size()) {
                continue;
            }
            let (off, end) = (v.get_offset(), v.get_offset() + v.get_size() as u64);
            if !written.iter().any(|&(w, ws)| w <= off && end <= w + ws as u64) {
                return true;
            }
        }
        if let Some(v) = o.get_out().and_then(|v| data.vbank().get(v)) {
            if return_only(proto, v.get_addr(), v.get_size()) {
                written.push((v.get_offset(), v.get_size()));
            }
        }
        cur = o.basic_neighbours().1;
    }
    false
}

/// Does `op` combine one storage with itself into a result that does not
/// depend on its value: `xor %eax,%eax` and `pxor %xmm0,%xmm0` zeroing a
/// register, or the flags `sub %eax,%eax` computes from it first? Its reads are
/// formal, as the callee entry decode scores them, and are no `test %al,%al`.
/// `and`/`or` of a register with itself keep its value and are still reads.
fn reads_formally(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    if o.num_input() != 2 {
        return false;
    }
    let storage = |i: int4| o.get_in(i).and_then(|v| data.vbank().get(v)).map(|v| (v.get_addr().clone(), v.get_size()));
    let (Some(a), Some(b)) = (storage(0), storage(1)) else { return false };
    a == b
        && matches!(
            o.code(),
            OpCode::CPUI_INT_XOR
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESSEQUAL
                | OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_SBORROW
        )
}

/// Is `op` a COPY into a temporary that only STOREs of the same instruction
/// read, as the stored value: x86-64 `push %rax` is `tmp = RAX; RSP -= 8;
/// *RSP = tmp`. Asked before heritage, so the temporary is matched by storage.
fn only_stored(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    let Some(out) = o.get_out().and_then(|v| data.vbank().get(v)) else { return false };
    if o.code() != OpCode::CPUI_COPY || !out.get_addr().get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL) {
        return false;
    }
    let (at, tmp, size) = (o.get_addr().clone(), out.get_addr().clone(), out.get_size());
    let is_tmp = |v: Option<VarnodeId>| v.and_then(|v| data.vbank().get(v)).is_some_and(|x| *x.get_addr() == tmp && x.get_size() == size);
    let mut stored = false;
    let mut cur = o.basic_neighbours().1;
    while let Some(next) = cur {
        let Some(u) = data.obank().get(next) else { return false };
        if *u.get_addr() != at {
            break;
        }
        for i in 0..u.num_input() {
            if is_tmp(u.get_in(i)) {
                if u.code() != OpCode::CPUI_STORE || i != 2 {
                    return false;
                }
                stored = true;
            }
        }
        if is_tmp(u.get_out()) {
            break;
        }
        cur = u.basic_neighbours().1;
    }
    stored
}

/// Is `addr` in a processor register space?
fn is_register(addr: &Address) -> bool {
    addr.get_space()
        .map(|s| s.get_type() == spacetype::IPTR_PROCESSOR)
        .unwrap_or(false)
}

/// Is `[addr, addr+size)` a register no Varnode of the function touches, the
/// only storage [`fed_result`] can hand a later call?
pub(crate) fn untouched_register(data: &Funcdata, addr: &Address, size: int4) -> bool {
    is_register(addr) && !touched(data, addr, size)
}

/// Does any Varnode of the function share a byte with `[addr, addr+size)`?
pub(crate) fn touched(data: &Funcdata, addr: &Address, size: int4) -> bool {
    register_touch(data, addr, size, |_| true)
}

/// [`touched`], a locked parameter no op reads yet ([`locked_parameter`]) not
/// counted: a result claimed in its register is still claimed alone
/// ([`result_alone`]), as it is where the parameters are recovered.
fn touched_past_parameters(data: &Funcdata, addr: &Address, size: int4) -> bool {
    register_touch(data, addr, size, |v| !locked_parameter(data, v))
}

/// [`touched`] by the function's own code: the two sides of an injected no-op
/// ([`is_injected_noop`]) are not counted, and nor is a parameter whose storage
/// is locked ([`locked_parameter`]), which is in the register before any op of
/// the function.
fn touched_by_code(data: &Funcdata, addr: &Address, size: int4) -> bool {
    register_touch(data, addr, size, |v| {
        !locked_parameter(data, v)
            && match v.get_def() {
                Some(def) => !is_injected_noop(data, def),
                None => {
                    v.descend_iter().next().is_none()
                        || v.descend_iter().any(|op| !is_injected_noop(data, op))
                }
            }
    })
}

/// Is `v` a locked parameter of the function as `ActionPrototypeTypes` builds
/// it, with no op of the body reading it: the locked input Varnode, or the
/// register its assumed extension fills from it ([`extends_locked_input`])?
///
/// A `map param` storage lock, and the parameters a `type` or `name` assertion
/// carries into its replay, are built so before the body is linked to them.
fn locked_parameter(data: &Funcdata, v: &Varnode) -> bool {
    let unread = |v: &Varnode| v.descend_iter().next().is_none();
    match v.get_def() {
        Some(def) => unread(v) && extends_locked_input(data, def),
        None => {
            v.is_locked_input()
                && v.descend_iter().all(|op| {
                    extends_locked_input(data, op)
                        && data.obank().get(op).and_then(|o| o.get_out()).and_then(|out| data.vbank().get(out)).is_some_and(unread)
                })
        }
    }
}

/// Is `op` the extension of a locked input into its register (C++
/// `ActionPrototypeTypes::extendInput`)?
fn extends_locked_input(data: &Funcdata, op: OpId) -> bool {
    data.obank().get(op).is_some_and(|o| {
        matches!(o.code(), OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT)
            && o.get_in(0).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.is_locked_input())
    })
}

fn register_touch(
    data: &Funcdata,
    addr: &Address,
    size: int4,
    counts: impl Fn(&Varnode) -> bool,
) -> bool {
    let off = addr.get_offset();
    let end = off.wrapping_add(size as u64);
    let lo = Address::new(
        std::rc::Rc::clone(addr.get_space().expect("register address has a space")),
        off.saturating_sub(64),
    );
    let hi = addr + size as i64;
    data.vbank().iter_loc_addr_range(&lo, &hi).any(|id| {
        data.vbank().get(id).is_some_and(|v| {
            let voff = v.get_offset();
            voff < end && off < voff.wrapping_add(v.get_size() as u64) && counts(v)
        })
    })
}

/// Is `op` an injected COPY of a storage range onto itself?
///
/// The ARM compiler specs inject the `setISAMode` of every `bx lr` and
/// `pop {...,pc}` as `r0 = r0` (MIPS: `v0 = v0` at `jr ra`), marked incidental
/// so parameter recovery walks through it; it moves nothing.
pub(crate) fn is_injected_noop(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    if o.code() != OpCode::CPUI_COPY || !o.is_incidental_copy() {
        return false;
    }
    let out = o.get_out().and_then(|v| data.vbank().get(v));
    let inp = o.get_in(0).and_then(|v| data.vbank().get(v));
    matches!((out, inp), (Some(a), Some(b)) if a.get_addr() == b.get_addr() && a.get_size() == b.get_size())
}

/// The calls no other call can execute before: the first CALL or CALLIND of a
/// block that every path from the entry reaches without passing one.
///
/// A register no op of the function touches reaches such a call as the
/// function's own input; at any other call it may be a clobber, or the return
/// value, of the call before it.
fn first_calls(data: &Funcdata) -> Vec<OpId> {
    let n = data.bblocks_get_size();
    let is_call = |op: OpId| {
        data.obank().get(op).map(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND)).unwrap_or(false)
    };
    let first_call_in = |i: int4| {
        let mut cur = data.bb_op_head(data.bblocks_get_block(i));
        while let Some(op) = cur {
            if is_call(op) {
                return Some(op);
            }
            cur = data.obank().get(op).and_then(|o| o.basic_neighbours().1);
        }
        None
    };
    let index_of = |bl| data.bblocks_ref().block(bl).get_index();
    let calls: Vec<Option<OpId>> = (0..n).map(first_call_in).collect();
    let mut after_call = vec![false; n as usize];
    loop {
        let mut changed = false;
        for i in 0..n {
            let b = data.bblocks_ref().block(data.bblocks_get_block(i));
            let entered_after = (0..b.size_in()).any(|k| after_call.get(index_of(b.get_in(k)) as usize) == Some(&true));
            let out = entered_after || calls[i as usize].is_some();
            if out && !after_call[i as usize] {
                after_call[i as usize] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (0..n)
        .filter(|&i| {
            let b = data.bblocks_ref().block(data.bblocks_get_block(i));
            !(0..b.size_in()).any(|k| after_call.get(index_of(b.get_in(k)) as usize) == Some(&true))
        })
        .filter_map(|i| calls[i as usize])
        .collect()
}

/// Give each call whose callee states a register parameter the function never
/// touches a trial and a read of it, and record the claim.
///
/// Called at the end of `ActionFuncLink`, after every call's locked inputs are
/// in place, so "touched" is asked of the whole function once, and only at a
/// call no other call can precede ([`first_calls`]), where the read is the
/// function's own input. Inert with the option off.
pub fn claim_untouched_registers(data: &mut Funcdata) {
    claim_untouched_registers_mode(data, ClaimPass::Initial)
}

/// (kuna callee-contract) [`claim_untouched_registers`] re-run after a callee's
/// statement arrived mid-pipeline (the P4 trial-storage bootstrap).
///
/// The first run at `ActionFuncLink` could not know the callee, and by now the
/// function's own input Varnode at the stated storage is already read, so
/// `newVarnode` would mint a duplicate without the input flag.  Prefer the
/// actual input Varnode here: `capture` recognises that as the forwarded input
/// it is, exactly as the pre-link run would have.
pub fn claim_untouched_registers_late(data: &mut Funcdata) {
    claim_untouched_registers_mode(data, ClaimPass::Bootstrap)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClaimPass {
    Initial,
    Bootstrap,
    GoStackGuard,
}

/// Re-offer untouched input registers after the Go stack-growth spill arm is gone.
pub(crate) fn claim_after_go_stack_guard(data: &mut Funcdata) {
    let proto = data.get_func_proto();
    if !data.get_arch().pass_through
        || !data.get_arch().source_lang.is_go()
        || data.get_heritage_pass() != 0
        || data.num_calls() != 1
        || !go_register_model(proto)
        || proto.is_input_locked()
        || proto.is_dotdotdot()
        || data
            .get_arch()
            .manage()
            .register_lookup()
            .and_then(|lookup| lookup.probe_register("RAX"))
            .is_none_or(|reg| reg.size != 8)
    {
        return;
    }
    let call = data.get_call_specs(0);
    if go_register_model(call.proto()) && !call.get_entry_address().is_invalid() {
        claim_untouched_registers_mode(data, ClaimPass::GoStackGuard);
    }
}

fn go_register_model(proto: &crate::fspec::FuncProto) -> bool {
    proto.has_model() && proto.get_model_name() == "abi-internal"
}

fn claim_untouched_registers_mode(data: &mut Funcdata, pass: ClaimPass) {
    if !data.get_arch().pass_through {
        return;
    }
    let after_go_stack_guard = pass == ClaimPass::GoStackGuard;
    if !after_go_stack_guard {
        data.kuna_set_passthrough_variadic(tests_the_vararg_count(data));
    }
    if data.kuna_passthrough_variadic() {
        return;
    }
    let returned_call_result = if after_go_stack_guard {
        None
    } else {
        stated_tail_return(data).map(|(pieces, producers, beside_own)| {
            let pieces = pieces
                .into_iter()
                .map(|(a, s)| ((touched(data, &a, s), touched_past_parameters(data, &a, s)), a, s))
                .collect();
            (pieces, producers, beside_own)
        })
    };
    if !after_go_stack_guard {
        let vararg: Vec<OpId> = (0..data.num_calls())
            .filter(|&i| set_up_as_variadic(data, i))
            .map(|i| data.get_call_specs(i).get_op())
            .collect();
        data.kuna_set_passthrough_vararg_calls(vararg);
        if pass == ClaimPass::Initial {
            let stack: Vec<OpId> = (0..data.num_calls())
                .map(|i| data.get_call_specs(i).get_op())
                .filter(|&op| stores_first_stack_arg(data, op))
                .collect();
            data.kuna_set_passthrough_stack_arg_calls(stack);
        }
    }
    let first = first_calls(data);
    let mut claims = if pass == ClaimPass::Initial {
        Vec::new()
    } else {
        data.kuna_passthrough_claims().to_vec()
    };
    for idx in 0..data.num_calls() {
        if !data.get_call_specs(idx).is_input_active() {
            continue;
        }
        let op = data.get_call_specs(idx).get_op();
        let fed = if first.contains(&op) {
            None
        } else if pass == ClaimPass::Initial {
            match fed_result(data, op) {
                Some(result) => Some(result),
                None => continue,
            }
        } else {
            continue;
        };
        let entry = data.get_call_specs(idx).get_entry_address().clone();
        let proto = data.get_call_specs(idx).proto();
        let stated: Vec<(Address, int4)> = if let Some(ind) = data.kuna_passthrough_indirect(op) {
            ind.takes.clone()
        } else {
            match data.kuna_protoorder_types(&entry) {
                Some(s) if refuses_core_registers(data, proto, &entry, s) => {
                    let mut list = body_registers(data, proto, &entry, op).unwrap_or_default();
                    list.extend(
                        s.inputs
                            .iter()
                            .filter(|(a, sz, _)| register_file(proto, a, *sz) != Some(crate::dtype::type_class::TYPECLASS_GENERAL))
                            .map(|(a, sz, _)| (a.clone(), *sz)),
                    );
                    list
                }
                Some(s) => s.inputs.iter().map(|(a, sz, _)| (a.clone(), *sz)).collect(),
                None => match body_registers(data, proto, &entry, op) {
                    Some(run) => run,
                    None => continue,
                },
            }
        };
        for (pos, (addr, stated_size)) in stated.iter().cloned().enumerate() {
            if let Some((raddr, rsize)) = &fed {
                if !stated[..=pos].iter().all(|(a, s)| within(a, *s, raddr, *rsize)) {
                    continue;
                }
            }
            let Some(size) = stated_width(data, data.get_call_specs(idx), &addr, stated_size) else { continue };
            if !no_hole_before(data, &stated, pos, &claims) {
                continue;
            }
            if data.get_call_specs(idx).active_input().which_trial(&addr, stated_size) >= 0 {
                continue;
            }
            if after_go_stack_guard {
                if size != 8
                    || stated_size != 8
                    || !general_purpose(data.get_call_specs(idx).proto(), &addr, size)
                    || overlaps_claim(&claims, &addr, size)
                    || register_touch(data, &addr, size, |v| {
                        v.is_written() || v.descend_iter().next().is_some()
                    })
                {
                    continue;
                }
            } else {
                let claimed = claims.iter().any(|c| c.addr == addr && c.size == size);
                if !claimed && touched(data, &addr, stated_size) {
                    continue;
                }
            }
            let nin = data.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
            let vn = if pass == ClaimPass::Bootstrap {
                match own_input_varnode(data, &addr, size) {
                    Some(vn) => vn,
                    None => {
                        // The entry-time input at this storage is gone (dead code
                        // removed the only read before the call site knew the
                        // callee).  Recreate it as an input, which is the state
                        // the pre-link claim saw.
                        let vn = data.new_varnode(size, &addr, None);
                        data.set_input_varnode(vn).unwrap_or(vn)
                    }
                }
            } else {
                data.new_varnode(size, &addr, None)
            };
            if data.op_insert_input(op, vn, nin).is_err() {
                continue;
            }
            let ai = data.get_call_specs_mut(idx).get_active_input();
            ai.register_trial(&addr, size);
            let t = ai.get_num_trials() - 1;
            ai.get_trial_mut(t).set_slot(nin);
            match claims.iter_mut().find(|c| c.addr == addr && c.size == size) {
                Some(c) => c.arg_owners.push(op),
                None => {
                    claims.push(PassThroughClaim {
                        addr,
                        size,
                        arg_owners: vec![op],
                        ret_owners: Vec::new(),
                        body_touches: false,
                        beside_own: false,
                        whole: false,
                    })
                }
            }
        }
    }
    if let Some(ret) = returned_call_result {
        claim_tail_return(data, &mut claims, &first, ret);
    }
    data.kuna_set_passthrough_claims(claims);
}

/// Is `vn`, read by a call, the function's own incoming register `addr:size`
/// carried past earlier calls that leave it alone? gcc keeps a register across
/// a call to a function it knows does not write it, so heritage reaches the
/// call slot through that call's non-creating INDIRECT, and inside a loop
/// through a MULTIEQUAL that joins the incoming Varnode with the value the loop
/// carries back past the call. Followed through MULTIEQUAL, COPY and
/// non-creating INDIRECT, every source must be that one incoming Varnode, and
/// each INDIRECT must guard a direct call whose decoded callee body is proven
/// never to write the register ([`call_leaves_alone`]): the convention lets any
/// other call clobber it, and a register that survives only on paper is no
/// argument.
pub fn forwarded_own_input(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    let mut todo = vec![vn];
    let mut seen = vec![vn];
    let mut found = false;
    while let Some(cur) = todo.pop() {
        let Some(v) = data.vbank().get(cur) else { return false };
        if v.get_size() != size {
            return false;
        }
        if v.is_input() {
            if v.get_addr() != addr {
                return false;
            }
            found = true;
            continue;
        }
        // (kuna `gostringargs`) a word of the function's own joined string input
        if let Some((word, _)) = crate::p3_dataflow::kuna_gostringpiece::own_string_word(data, cur) {
            if word != *addr {
                return false;
            }
            found = true;
            continue;
        }
        let Some(op) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
        let ins: Vec<VarnodeId> = match op.code() {
            OpCode::CPUI_MULTIEQUAL => (0..op.num_input()).filter_map(|i| op.get_in(i)).collect(),
            OpCode::CPUI_COPY => op.get_in(0).into_iter().collect(),
            OpCode::CPUI_INDIRECT if !op.is_indirect_creation() && call_leaves_alone(data, op, addr, size) => {
                op.get_in(0).into_iter().collect()
            }
            _ => return false,
        };
        for next in ins {
            if !seen.contains(&next) {
                if seen.len() >= 64 {
                    return false;
                }
                seen.push(next);
                todo.push(next);
            }
        }
    }
    found
}

/// Is the INDIRECT `ind` guarding a direct call (not a PLT stub) whose callee's
/// fully decoded body is proven never to write `addr:size`
/// ([`crate::kuna_rustabi::CalleeReturnWrites::proves_untouched_for`])?
fn call_leaves_alone(data: &Funcdata, ind: &crate::op::PcodeOp, addr: &Address, size: int4) -> bool {
    let Some(iop) = ind.get_in(1).and_then(|i| data.vbank().get(i)) else { return false };
    let call = OpId::from(slotmap::KeyData::from_ffi(iop.get_offset()));
    if !data.obank().get(call).is_some_and(|o| !o.is_dead() && o.code() == OpCode::CPUI_CALL) {
        return false;
    }
    let Some(idx) = data.get_call_specs_index(call) else { return false };
    let fc = data.get_call_specs(idx);
    let entry = fc.get_entry_address();
    !entry.is_invalid()
        && fc.plt_stub().is_none()
        && data
            .kuna_callee_ret_writes(entry)
            .is_some_and(|w| w.proves_untouched_for(crate::kuna_rustabi::call_model(fc.proto()), addr, size))
}

/// The function's own incoming Varnode at `addr:size`, if it is still unread
/// memory of the entry (not recomputed).
fn own_input_varnode(data: &Funcdata, addr: &Address, size: int4) -> Option<VarnodeId> {
    data.vbank()
        .iter_def_flag(crate::varnode::varnode_flags::input)
        .find(|&v| {
            data.vbank()
                .get(v)
                .is_some_and(|n| n.get_addr() == addr && n.get_size() == size && !n.is_written())
        })
}

/// The stated return value of the direct call `op` is the next call after, with
/// no join, indirect call or entry in between ([`producing_call`]): the
/// storage the earlier callee's own recovery returns in. A register no op of
/// the function touches reaches `op` holding exactly that value.
fn fed_result(data: &Funcdata, op: OpId) -> Option<(Address, int4)> {
    let call = producing_call(data, op)?;
    let fc = data.get_call_specs(data.get_call_specs_index(call)?);
    let entry = fc.get_entry_address();
    if entry.is_invalid() || fc.proto().is_output_locked() || fc.plt_stub().is_some() {
        return None;
    }
    let (addr, size, _) = data.kuna_protoorder_types(entry)?.output.as_ref()?;
    is_register(addr).then(|| (addr.clone(), *size))
}

/// Does `[addr, addr+size)` lie inside `[outer, outer+outer_size)`?
fn within(addr: &Address, size: int4, outer: &Address, outer_size: int4) -> bool {
    let same_space = match (addr.get_space(), outer.get_space()) {
        (Some(a), Some(b)) => a.get_index() == b.get_index(),
        _ => false,
    };
    same_space
        && outer.get_offset() <= addr.get_offset()
        && addr.get_offset() + size.max(0) as u64 <= outer.get_offset() + outer_size.max(0) as u64
}

/// Is `vn`, read by the claimed call `op` in `[addr, addr+size)`, the stated
/// result of the call just before it ([`fed_result`]) -- the INDIRECT creation
/// that call plants, read whole or as its low piece?
fn forwarded_call_result(data: &Funcdata, op: OpId, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    if !data.kuna_passthrough_claims().iter().any(|c| c.addr == *addr && c.size == size && c.arg_owners.contains(&op)) {
        return false;
    }
    let Some((raddr, rsize)) = fed_result(data, op) else { return false };
    if !within(addr, size, &raddr, rsize) {
        return false;
    }
    let mut def = data.vbank().get(vn).and_then(|v| v.get_def());
    while let Some(d) = def.filter(|&d| is_low_piece(data, d)) {
        def = data.obank().get(d).and_then(|o| o.get_in(0)).and_then(|i| data.vbank().get(i)).and_then(|i| i.get_def());
    }
    let Some(def) = def.and_then(|d| data.obank().get(d)) else { return false };
    if def.code() != OpCode::CPUI_INDIRECT || !def.is_indirect_creation() {
        return false;
    }
    let Some(iop) = def.get_in(1).and_then(|i| data.vbank().get(i)) else { return false };
    Some(OpId::from(slotmap::KeyData::from_ffi(iop.get_offset()))) == producing_call(data, op)
}

/// Can the claim of the register at `pos` in the callee's stated list be made
/// without materializing a parameter this function does not have?
///
/// Parameters are positional: a claim at the third stated register gives the
/// function a third parameter, and the first two come with it whether or not
/// anything put a value in them. Every earlier stated register must therefore be
/// one this function could be carrying -- already claimed here (so forwarded
/// untouched), or one its own entry does not WRITE before reading on every path
/// ([`crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead::proves_dead`],
/// asked of this function's own body). A register the function loads for itself
/// before the call is not a parameter, and a claim reaching across it prints an
/// argument-less slot: the `protoorder` fixture's `overrec` sets `rsi` to 16 and
/// forwards `rdx`, and rendered `void overrec(unsigned long *a0,unsigned long
/// a1,long a2)` against the call site `overrec(v1)`.
///
/// The evidence is one-sided, as everywhere this walk is read: a body the walk
/// cannot settle keeps the claim.
fn no_hole_before(data: &Funcdata, stated: &[(Address, int4)], pos: usize, claims: &[PassThroughClaim]) -> bool {
    if pos == 0 {
        return true;
    }
    let Some(facts) = data.kuna_callee_entry_dead(data.get_address()) else { return true };
    stated[..pos]
        .iter()
        .all(|(a, sz)| overlaps_claim(claims, a, *sz) || !facts.proves_dead(a, *sz))
}

/// How many blocks [`producing_call`] walks back from a RETURN.
const RETURN_WALK_BLOCKS: usize = 4;

/// The call whose result a RETURN hands back when nothing in between writes the
/// return register: the last CALL before `ret` in its block, or in the chain of
/// single predecessors above it. `None` when a join, an indirect call or the
/// entry comes first.
pub(crate) fn producing_call(data: &Funcdata, ret: OpId) -> Option<OpId> {
    preceding_call(data, ret, |o| o.code() == OpCode::CPUI_CALLIND)
}

/// A callee's stated return value: its storage, width and recovered type.
pub type ReturnedOutput = (Address, int4, std::rc::Rc<crate::dtype::Datatype>);

/// The return values returned callees state, keyed by `(space index, entry
/// offset)` like `protoorder` statements.
pub type ReturnedOutputs = std::collections::HashMap<(int4, kuna_base::types::uintb), std::rc::Rc<ReturnedOutput>>;

/// Copy the return value each callee `data` calls stated as a returned callee
/// ([`returned_calls`]) onto `data`, for [`stated_tail_return`] alone; a callee
/// with a `protoorder` statement answers from that.
pub fn seed_returned_outputs(arch: &crate::architecture::Architecture, data: &mut Funcdata) {
    if arch.kuna_returned_outputs.is_empty() {
        return;
    }
    let found: Vec<_> = (0..data.num_calls())
        .filter_map(|i| {
            let e = data.get_call_specs(i).get_entry_address();
            let key = (e.get_space()?.get_index(), e.get_offset());
            (key != (data.get_address().get_space()?.get_index(), data.get_address().get_offset()))
                .then(|| arch.kuna_returned_outputs.get(&key).map(|o| (key, std::rc::Rc::clone(o))))
                .flatten()
        })
        .collect();
    for (key, out) in found {
        data.kuna_set_returned_output(key, out);
    }
}

/// The direct calls whose result the RETURNs of the function may hand back as
/// they stand: each RETURN's [`producing_call`], when no op between the two
/// touches the register the default model returns an integer in first (x86-64
/// `rax`: gcc's `call f; pop %rdx; ret` drops the stack argument through the
/// pair's other half). Empty when a RETURN has no such call, unless
/// `mixedtailret` lets a RETURN return its own value beside one. These are the
/// callees whose recovered return [`stated_tail_return`] reads, which asks of
/// the storage each one states again; asked of the raw p-code, before the
/// pipeline.
pub(crate) fn returned_calls(data: &Funcdata) -> Vec<OpId> {
    let Some(model) = data.get_arch().default_fp() else { return Vec::new() };
    let Some((space, base, size)) = model.output().get_entry().iter().find_map(|e| {
        (e.get_type() == crate::dtype::type_class::TYPECLASS_GENERAL && e.get_space().get_type() == spacetype::IPTR_PROCESSOR)
            .then(|| (e.get_space().get_index(), e.get_base(), e.get_size().max(0) as u64))
    }) else {
        return Vec::new();
    };
    let returns_in = |v: &Varnode| {
        v.get_space().get_index() == space
            && v.get_offset() < base + size
            && base < v.get_offset().wrapping_add(v.get_size().max(0) as u64)
    };
    let rets: Vec<OpId> = data
        .obank()
        .iter_all()
        .map(|(_, op)| op)
        .filter(|&op| data.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_RETURN && o.get_halt_type() == 0))
        .collect();
    let mut calls = Vec::new();
    for r in rets {
        let call = producing_call(data, r)
            .filter(|&c| data.obank().get(c).is_some_and(|o| o.code() == OpCode::CPUI_CALL))
            .filter(|&c| !touched_between(data, c, r, &returns_in) && !void_call_end(data, c));
        match call {
            Some(c) if !calls.contains(&c) => calls.push(c),
            Some(_) => {}
            None if data.get_arch().mixed_tail_ret => {}
            None => return Vec::new(),
        }
    }
    calls
}

/// Does gcc's `-O0` end of a `void` x86 function follow the direct call
/// `call` (`e8 rel32`): a `nop`, the reloads of callee-saved registers from
/// the frame (`mov -0x8(%rbp),%rbx`), then `leave` or `pop %rbp`, then `ret`?
/// gcc puts that `nop` after a function's last call when it returns nothing
/// (`call f; nop; leave; ret`); `return f();` ends `call f; leave; ret`.
fn void_call_end(data: &Funcdata, call: OpId) -> bool {
    let arch = data.get_arch();
    if !(arch.x64_float_lane || arch.x86_32_slots) {
        return false;
    }
    let Some(at) = data.obank().get(call).map(|o| o.get_addr().clone()) else { return false };
    let Some(loader) = arch.loader.as_ref() else { return false };
    let Ok(mut image) = loader.try_borrow_mut() else { return false };
    let mut bytes = [0u8; 24];
    if image.load_fill(&mut bytes, &at).is_err() || bytes[0] != 0xe8 || bytes[5] != 0x90 {
        return false;
    }
    let mut k = 6;
    loop {
        // mov disp8(%rbp/%ebp),reg for rbx/ebx, esi, edi (reg 3, 6, 7) or, under REX.WR, r12..r15.
        let (rex, modrm) = match bytes[k] {
            0x48 | 0x4c if bytes[k + 1] == 0x8b => (Some(bytes[k]), bytes[k + 2]),
            0x8b if arch.x86_32_slots => (None, bytes[k + 1]),
            _ => break,
        };
        let reg = (modrm >> 3) & 7;
        let saved = match rex {
            Some(0x4c) => reg >= 4,
            _ => matches!(reg, 3 | 6 | 7),
        };
        if modrm & 0xc7 != 0x45 || !saved {
            return false;
        }
        k += if rex.is_some() { 4 } else { 3 };
        if k + 4 > bytes.len() {
            return false;
        }
    }
    matches!(bytes[k], 0xc9 | 0x5d) && bytes[k + 1] == 0xc3
}

fn preceding_call(data: &Funcdata, ret: OpId, stops: impl Fn(&crate::op::PcodeOp) -> bool) -> Option<OpId> {
    let mut cur = data.op_previous_op(ret);
    let mut bl = data.obank().get(ret)?.get_parent()?;
    for _ in 0..RETURN_WALK_BLOCKS {
        while let Some(op) = cur {
            let o = data.obank().get(op)?;
            if stops(o) {
                return None;
            }
            match o.code() {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => return Some(op),
                OpCode::CPUI_CALLOTHER => return None,
                _ => cur = data.op_previous_op(op),
            }
        }
        let b = data.bblocks_ref().block(bl);
        if b.size_in() != 1 {
            return None;
        }
        bl = b.get_in(0);
        cur = data.bb_op_tail(bl);
    }
    None
}

/// The stated return value of the call every live RETURN of the function hands
/// back, when there is one: the registers the callee's own recovery put it in,
/// the same for every such call, and those calls.
///
/// Asked before any argument is claimed, so "untouched" means untouched by the
/// function's own code ([`touched_by_code`]): a parameter locked into the
/// register is the function's input, not its code. `None` unless the
/// function's own output is recovered (not locked), every live RETURN is reached from a direct call with nothing
/// between ([`touched_after`]), every one of those callees states a non-`void`
/// return in the same storage (under `narrowret`, on a little-endian image, at
/// the same register, the widest taken when it is at least four bytes and every
/// narrower one is a value its callee states it zero-extends, else the
/// narrowest when [`narrowest_tail_width`] allows it), and that storage is a
/// register or a register pair ([`register_pieces`]) the function's model
/// returns in and no op of the function touches.
///
/// A register that carries no argument ([`return_only`]: x86 `eax`, MIPS `v0`)
/// may also be touched BEFORE the call, which overwrites it, so `mov
/// (%rdi),%rax; ...; jmp g` returns what `g` does. An argument register is not
/// relaxed: ARM `mov r0,#5; b g` is how a `void` function calls `g(5)` as often
/// as how an `int` one returns it.
///
/// Under `mixedtailret`, a RETURN reached from no call is no refusal when at
/// least one RETURN is such a tail call and the value it returns in that one
/// register is the one the function wrote and branched on to choose between
/// them ([`crate::p4_calls::kuna_mixedtailret::returns_decided_value`]); the
/// register may then be touched anywhere. An argument register is taken only
/// when no claimed callee reads it.
fn stated_tail_return(data: &Funcdata) -> Option<(Vec<(Address, int4)>, Vec<OpId>, bool)> {
    if data.get_func_proto().is_output_locked() || data.get_active_output().is_none() {
        return None;
    }
    let rets: Vec<OpId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter(|&r| data.obank().get(r).map(|o| !o.is_dead() && o.get_halt_type() == 0).unwrap_or(false))
        .collect();
    if rets.is_empty() {
        return None;
    }
    let mut storage: Option<(Address, int4)> = None;
    let mut producers: Vec<OpId> = Vec::new();
    let mut paths: Vec<(OpId, OpId)> = Vec::new();
    let mut own: Vec<OpId> = Vec::new();
    let mut widths: Vec<(int4, bool)> = Vec::new();
    let mut float = false;
    let narrow_tails = data.get_arch().narrow_ret
        && !data.get_arch().manage().get_default_code_space().is_some_and(|c| c.is_big_endian());
    let beside_own = data.get_arch().mixed_tail_ret;
    for &r in &rets {
        let Some(call) = producing_call(data, r) else {
            if !beside_own {
                return None;
            }
            own.push(r);
            continue;
        };
        if void_call_end(data, call) {
            return None;
        }
        let idx = (0..data.num_calls()).find(|&i| data.get_call_specs(i).get_op() == call)?;
        let fc = data.get_call_specs(idx);
        if fc.proto().is_output_locked() || !fc.is_output_active() {
            return None;
        }
        let (addr, size, ct) = data.kuna_stated_output(fc.get_entry_address())?.clone();
        float |= ct.get_metatype() == crate::dtype::type_metatype::TYPE_FLOAT;
        let zero_extended = narrow_tails
            && fc.get_entry_address().get_space().is_some_and(|sp| {
                data.kuna_narrowret((sp.get_index(), fc.get_entry_address().get_offset()))
                    .is_some_and(|n| n.addr == addr && n.size == size)
            });
        widths.push((size, zero_extended));
        match &storage {
            Some((a, s)) if *a != addr || (*s != size && !narrow_tails) => return None,
            Some((_, s)) => storage = Some((addr, size.max(*s))),
            _ => storage = Some((addr, size)),
        }
        if !producers.contains(&call) {
            producers.push(call);
        }
        paths.push((call, r));
    }
    let (addr, widest) = storage?;
    let size = if widths.iter().any(|&(w, zext)| w < widest && !(zext && widest >= 4)) {
        narrowest_tail_width(data, &addr, &widths, float)?
    } else {
        widest
    };
    let pieces = register_pieces(data, &addr, size)?;
    let proto = data.get_func_proto();
    let mixed = !own.is_empty();
    let free = |(a, s): &(Address, int4)| {
        proto.characterize_as_output(a, *s) != crate::fspec::Containment::NoContainment
            && (mixed || !touched_by_code(data, a, *s) || return_only(proto, a, *s))
    };
    if !pieces.iter().all(free) || paths.iter().any(|&(call, ret)| touched_after(data, call, ret, &pieces)) {
        return None;
    }
    if mixed {
        let argument = pieces.iter().any(|(a, s)| !return_only(proto, a, *s));
        if (argument && crate::p4_calls::kuna_mixedtailret::feeds_tail_call(data, &producers, &pieces))
            || !own.iter().all(|&r| crate::p4_calls::kuna_mixedtailret::returns_decided_value(data, r, &pieces, &paths))
        {
            return None;
        }
    }
    Some((pieces, producers, mixed))
}

/// The width a function returns at `addr` when its tail callees state
/// different `widths` there and a narrower one does not zero-extend: the
/// narrowest, the likelier of the statements (see the module header). `None`
/// below four bytes, for a `float` statement (a float narrows only by a
/// conversion after the call), for a register pair, and where the convention
/// has the callee extend a value of that width into the bytes above it
/// (`caller_extends_returns_from`: only x86 and AArch64 leave them to the
/// caller).
fn narrowest_tail_width(data: &Funcdata, addr: &Address, widths: &[(int4, bool)], float: bool) -> Option<int4> {
    let size = widths.iter().map(|&(w, _)| w).min()?;
    (size >= 4 && size >= data.get_arch().caller_extends_returns_from && !float && is_register(addr)).then_some(size)
}

/// Does an op between `call` and `ret`, on the path [`producing_call`] walks,
/// read or write a byte of `pieces`? An injected no-op ([`is_injected_noop`])
/// moves nothing. A path the walk cannot follow back to `call` answers `true`.
fn touched_after(data: &Funcdata, call: OpId, ret: OpId, pieces: &[(Address, int4)]) -> bool {
    touched_between(data, call, ret, &|v: &Varnode| {
        let (voff, vend) = (v.get_offset(), v.get_offset().wrapping_add(v.get_size().max(0) as u64));
        pieces.iter().any(|(a, s)| {
            a.get_space().is_some_and(|sp| sp.get_index() == v.get_space().get_index())
                && a.get_offset() < vend
                && voff < a.get_offset().wrapping_add((*s).max(0) as u64)
        })
    })
}

/// [`touched_after`] for the Varnodes `touches` picks.
fn touched_between(data: &Funcdata, call: OpId, ret: OpId, touches: &dyn Fn(&Varnode) -> bool) -> bool {
    let hits = |v: Option<VarnodeId>| v.and_then(|v| data.vbank().get(v)).is_some_and(touches);
    let Some(mut bl) = data.obank().get(ret).and_then(|o| o.get_parent()) else { return true };
    let mut cur = data.op_previous_op(ret);
    for _ in 0..RETURN_WALK_BLOCKS {
        while let Some(op) = cur {
            if op == call {
                return false;
            }
            let Some(o) = data.obank().get(op) else { return true };
            if !is_injected_noop(data, op) && (hits(o.get_out()) || (0..o.num_input()).any(|i| hits(o.get_in(i)))) {
                return true;
            }
            cur = data.op_previous_op(op);
        }
        let b = data.bblocks_ref().block(bl);
        if b.size_in() != 1 {
            return true;
        }
        bl = b.get_in(0);
        cur = data.bb_op_tail(bl);
    }
    true
}

/// The registers a stated return value occupies: its own storage, or each piece
/// of a register pair's join (`rdx:rax`, ARM `r1:r0`). `None` for anything
/// else, including a join with a piece outside the register file.
fn register_pieces(data: &Funcdata, addr: &Address, size: int4) -> Option<Vec<(Address, int4)>> {
    let space = addr.get_space()?;
    if space.get_type() != spacetype::IPTR_JOIN {
        return is_register(addr).then(|| vec![(addr.clone(), size)]);
    }
    let rec = data.get_arch().manage().find_join(addr.get_offset()).ok()?;
    if rec.num_pieces() < 2 {
        return None;
    }
    let pieces: Vec<(Address, int4)> = (0..rec.num_pieces())
        .map(|i| rec.get_piece(i))
        .filter_map(|p| p.space.clone().map(|sp| (Address::new(sp, p.offset), p.size as int4)))
        .collect();
    (pieces.len() == rec.num_pieces() as usize && pieces.iter().all(|(a, _)| is_register(a))).then_some(pieces)
}

/// Give every live RETURN a read of each return register its tail calls
/// produce, register the function's return trial for it, and record the claim.
///
/// The RETURN reads are the function's own return trials, so heritage's
/// `guardReturns` is kept off the ranges ([`suppresses_return_trial`]); the
/// producing calls keep their return-value trials, which is what hands the
/// RETURN the callee's result. A register pair gets one trial per register, as
/// heritage would register them, and return recovery joins them again.
fn claim_tail_return(
    data: &mut Funcdata,
    claims: &mut Vec<PassThroughClaim>,
    first: &[OpId],
    ret: (Vec<((bool, bool), Address, int4)>, Vec<OpId>, bool),
) {
    let (pieces, producers, beside_own) = ret;
    let rets: Vec<OpId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter(|&r| data.obank().get(r).map(|o| !o.is_dead() && o.get_halt_type() == 0).unwrap_or(false))
        .collect();
    let nins: Vec<int4> = rets.iter().filter_map(|&r| data.obank().get(r).map(|o| o.num_input())).collect();
    if nins.len() != rets.len() || nins.iter().any(|&n| n != nins[0]) {
        return;
    }
    for (k, ((body_touches, past_parameters), addr, size)) in pieces.into_iter().enumerate() {
        let slot = nins[0] + k as int4;
        let whole = whole_register(data, claims, first, &producers, (past_parameters, beside_own), &addr, size);
        for &r in &rets {
            let vn = data.new_varnode(size, &addr, None);
            if data.op_insert_input(r, vn, slot).is_err() {
                return;
            }
        }
        if let Some(active) = data.get_active_output_mut() {
            active.register_trial(&addr, size);
            let t = active.get_num_trials() - 1;
            active.get_trial_mut(t).set_slot(slot);
        }
        if let Some((reg, reg_size)) = &whole {
            for &op in &producers {
                read_whole_register(data, op, reg, *reg_size);
            }
        }
        match claims.iter_mut().find(|c| c.addr == addr && c.size == size) {
            Some(c) => {
                c.ret_owners.extend(producers.iter().copied());
                c.beside_own |= beside_own;
                c.whole |= whole.is_some();
            }
            None => claims.push(PassThroughClaim {
                addr,
                size,
                arg_owners: Vec::new(),
                ret_owners: producers.clone(),
                body_touches,
                beside_own,
                whole: whole.is_some(),
            }),
        }
    }
}

/// Give the call `op` a read of the register `[reg, reg+size)` and its trial,
/// unless its inputs are settled.
fn read_whole_register(data: &mut Funcdata, op: OpId, reg: &Address, size: int4) {
    let Some(idx) = (0..data.num_calls()).find(|&i| data.get_call_specs(i).get_op() == op) else { return };
    if !data.get_call_specs(idx).is_input_active() {
        return;
    }
    let nin = data.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
    let vn = data.new_varnode(size, reg, None);
    if data.op_insert_input(op, vn, nin).is_err() {
        return;
    }
    let ai = data.get_call_specs_mut(idx).get_active_input();
    ai.register_trial(reg, size);
    let t = ai.get_num_trials() - 1;
    ai.get_trial_mut(t).set_slot(nin);
}

/// Is `vn`, read by a RETURN in `[addr, addr+size)`, the result of a tail call
/// this pass claimed the return value of?
///
/// The scoring arm of `ActionReturnRecovery`. Upstream's `ancestorOpUse`
/// refuses an INDIRECT creation outright ("an indication of an output trial"),
/// so a callee whose return value is still recovered from trials never reaches
/// a RETURN; a claimed tail call's creation is the callee's stated result, read
/// directly or through an injected no-op ([`is_injected_noop`]).
pub fn returns_tail_result(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    if !data.get_arch().pass_through {
        return false;
    }
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.get_addr() != addr || v.get_size() != size {
        return false;
    }
    let Some(def) = result_definition(data, vn, true).and_then(|d| data.obank().get(d)) else { return false };
    if !def.is_indirect_creation() {
        return false;
    }
    let Some(iop) = def.get_in(1).and_then(|i| data.vbank().get(i)) else { return false };
    let call = OpId::from(slotmap::KeyData::from_ffi(iop.get_offset()));
    data.kuna_passthrough_claims()
        .iter()
        .any(|c| c.addr == *addr && c.size == size && c.ret_owners.contains(&call))
}

/// The operation producing a return trial, through incidental self-copies.
pub(crate) fn result_definition(data: &Funcdata, mut value: VarnodeId, allow_low_piece: bool) -> Option<OpId> {
    loop {
        let def = data.vbank().get(value)?.get_def()?;
        if !is_injected_noop(data, def) && !(allow_low_piece && is_low_piece(data, def)) {
            return Some(def);
        }
        value = data.obank().get(def)?.get_in(0)?;
    }
}

/// Is `op` a SUBPIECE taking the least significant bytes of its input: the
/// `eax` heritage reads out of the whole `rax` a call writes once the function
/// also writes `rax` itself before the call?
fn is_low_piece(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    o.code() == OpCode::CPUI_SUBPIECE
        && o.get_in(1).and_then(|c| data.vbank().get(c)).is_some_and(|c| c.is_constant() && c.get_offset() == 0)
}

/// Is `[addr, addr+size)` a register of a tail call's result this pass claimed
/// as the function's return value?
fn is_tail_return_piece(data: &Funcdata, addr: &Address, size: int4) -> bool {
    data.kuna_passthrough_claims().iter().any(|c| c.addr == *addr && c.size == size && !c.ret_owners.is_empty())
}

/// Take a claimed return value whole or not at all, and only when the function
/// returns nothing of its own, once `ActionReturnRecovery` has scored its trials
/// for the last time.
///
/// Every register of a claimed pair must have been accepted as the tail call's
/// result ([`returns_tail_result`]). One the callee's model does not kill -- the
/// `xmm1` of a `struct { double, double }` on the x86-64 gcc model -- reaches
/// the RETURN through an ordinary INDIRECT instead, and keeping the other
/// register alone would return half the callee's value as the whole of the
/// function's. And the claim yields to a value the function computes itself in
/// another storage class ([`returns_own_value`]), unless the claim also
/// covers a value the function returns itself
/// ([`crate::p4_calls::kuna_mixedtailret::claimed_beside_own`]). Inert with the
/// option off.
pub fn keep_tail_return_whole(data: &Funcdata, active: &mut crate::fspec::ParamActive) {
    if !data.get_arch().pass_through {
        return;
    }
    let claimed: Vec<int4> = (0..active.get_num_trials())
        .filter(|&i| is_tail_return_piece(data, active.get_trial(i).get_address(), active.get_trial(i).get_size()))
        .collect();
    let own = !crate::p4_calls::kuna_mixedtailret::claimed_beside_own(data) && returns_own_value(data, active, &claimed);
    if claimed.iter().any(|&i| !active.get_trial(i).is_active()) || own {
        for i in claimed {
            active.get_trial_mut(i).mark_inactive();
        }
    }
}

/// Does the function return a value of its own, in another storage class than
/// a claimed register?
///
/// The value is what the output model derives from the trials the claim does
/// not own, which upstream accepts only for a value the function wrote and
/// hands to the RETURN alone: the `s0` of `bl f; vadd.f32 s0,s16,s16;
/// pop {r4,pc}`, the `xmm0` of `call f; addss %xmm0,%xmm0; ret`. A convention
/// returns a value in one class, so the callee's integer result left in `r0` is
/// a leftover, not a second half. Three things keep the claim: the zeroed upper
/// lanes `movss` leaves in `xmm0`, which derive nothing; a register of the same
/// class (the `r1` of `bl f; mov r1,#0`), which can be the rest of the claimed
/// value; and a value that is zero at every RETURN ([`is_zero`]), which is also
/// what `-fzero-call-used-regs` leaves in every call-used register the function
/// does not return in (openssh's `call f; ...; pxor %xmm0,%xmm0; ret`).
fn returns_own_value(data: &Funcdata, active: &crate::fspec::ParamActive, claimed: &[int4]) -> bool {
    let proto = data.get_func_proto();
    let Some(out) = proto.has_model().then(|| proto.model().output_list()).flatten() else { return false };
    let class = |t: &crate::fspec::ParamTrial| {
        out.get_entry().iter().find(|e| e.intersects(t.get_address(), t.get_size())).map(|e| e.get_type())
    };
    let theirs: Vec<_> = claimed.iter().filter_map(|&i| class(active.get_trial(i))).collect();
    if theirs.is_empty() {
        return false;
    }
    let mut own = active.clone();
    for &i in claimed {
        own.get_trial_mut(i).mark_inactive();
    }
    let manager = data.get_arch().manage.clone();
    if proto.derive_output_map(&mut own, &manager).is_err() {
        return false;
    }
    let rets: Vec<OpId> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter(|&r| data.obank().get(r).map(|o| !o.is_dead() && o.get_halt_type() == 0).unwrap_or(false))
        .collect();
    let used: Vec<&crate::fspec::ParamTrial> =
        (0..own.get_num_trials()).map(|i| own.get_trial(i)).filter(|t| t.is_used()).collect();
    let nonzero = used.iter().any(|t| {
        rets.iter().any(|&r| match data.obank().get(r).and_then(|o| o.get_in(t.get_slot())) {
            Some(vn) => !is_zero(data, vn, ZERO_DEPTH),
            None => false,
        })
    });
    nonzero && used.iter().filter_map(|t| class(t)).any(|c| theirs.iter().any(|&k| k != c))
}

/// How many defining ops [`is_zero`] follows.
const ZERO_DEPTH: u32 = 8;

/// Is `vn` zero whatever the function's inputs: a zero constant, `x ^ x`,
/// `x - x`, or a copy, extension, truncation, concatenation or conversion of
/// zeros?
fn is_zero(data: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.is_constant() {
        return v.get_offset() == 0;
    }
    let Some(o) = v.get_def().filter(|_| depth > 0).and_then(|d| data.obank().get(d)) else { return false };
    let zero = |k: int4| o.get_in(k).is_some_and(|i| is_zero(data, i, depth - 1));
    match o.code() {
        OpCode::CPUI_COPY
        | OpCode::CPUI_INT_ZEXT
        | OpCode::CPUI_INT_SEXT
        | OpCode::CPUI_SUBPIECE
        | OpCode::CPUI_FLOAT_INT2FLOAT
        | OpCode::CPUI_FLOAT_FLOAT2FLOAT => zero(0),
        OpCode::CPUI_PIECE | OpCode::CPUI_INT_OR => zero(0) && zero(1),
        OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB => o.get_in(0) == o.get_in(1) || (zero(0) && zero(1)),
        OpCode::CPUI_INT_AND | OpCode::CPUI_INT_MULT => zero(0) || zero(1),
        _ => false,
    }
}

/// The type a tail call this pass claimed hands back: the callee's own
/// recovered return type, offered as the CALL output's local type.
///
/// `bool` is handed back only where every producer of the claim states it. It
/// is the one type that says more than the result's width, and it outranks
/// the others when the paths meet: a function returning `_Bool same()` on one
/// path and `unsigned char uc()` on the other would be declared `bool` and
/// print `return (bool)uc(a0);`. A producer on a path since removed as
/// unreachable is no longer a call of the function and has no say
/// ([`live_producers`]).
pub fn tail_return_type(data: &Funcdata, op: OpId, size: int4) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    if !data.get_arch().pass_through {
        return None;
    }
    let claims = data.kuna_passthrough_claims();
    let mut mine = claims.iter().filter(|c| c.ret_owners.contains(&op)).peekable();
    mine.peek()?;
    let stated = |fc: &FuncCallSpecs| {
        let (_, osize, ct) = data.kuna_stated_output(fc.get_entry_address())?;
        (*osize == size && ct.get_size() == size).then(|| std::rc::Rc::clone(ct))
    };
    let is_bool = |t: &std::rc::Rc<crate::dtype::Datatype>| t.get_metatype() == crate::dtype::type_metatype::TYPE_BOOL;
    let ty = stated((0..data.num_calls()).map(|i| data.get_call_specs(i)).find(|fc| fc.get_op() == op)?)?;
    if !is_bool(&ty) {
        return Some(ty);
    }
    let owners: std::collections::HashSet<OpId> = mine.flat_map(|c| c.ret_owners.iter().copied()).collect();
    let agreed = live_producers(data, &owners).all(|fc| stated(fc).is_some_and(|t| is_bool(&t)));
    agreed.then_some(ty)
}

/// The call specs of the `owners` that are still calls of the function, found
/// in one pass over the function's calls.
///
/// A call spec outlives a CALL that dead-code removal destroyed until
/// `delete_call_specs` prunes it (`ActionActiveParam` guards the same way), so
/// the op itself is asked.
fn live_producers<'a>(data: &'a Funcdata, owners: &'a std::collections::HashSet<OpId>) -> impl Iterator<Item = &'a FuncCallSpecs> {
    (0..data.num_calls()).map(|i| data.get_call_specs(i)).filter(move |fc| {
        owners.contains(&fc.get_op())
            && data
                .obank()
                .get(fc.get_op())
                .is_some_and(|o| !o.is_dead() && matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
    })
}

/// The type a COPY of a claimed tail call's result into the same storage hands
/// on: the callee's own return type ([`tail_return_type`]), or `None` for any
/// other op.
///
/// A call kills the whole register it read, and where heritage did not split
/// the result from the rest `RulePullsubIndirect` leaves such a COPY for the
/// RETURN to read. `bool` does not propagate across a COPY, so the function
/// would return `char` where its callee states `bool`. The COPY stays, and the
/// call still prints inside the `return` statement. A `bool` is handed on only
/// where every producer of the claim states it, as for the CALL's own output.
pub fn copied_result_type(data: &Funcdata, copy: OpId) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    let (producer, size) = copied_producer(data, copy)?;
    tail_return_type(data, producer, size)
}

/// The op whose output the COPY `copy` writes back to the storage it read it
/// from, and that output's size.
fn copied_producer(data: &Funcdata, copy: OpId) -> Option<(OpId, int4)> {
    let o = data.obank().get(copy).filter(|o| o.code() == OpCode::CPUI_COPY)?;
    let out = data.vbank().get(o.get_out()?)?;
    let result = data.vbank().get(o.get_in(0)?)?;
    (result.get_addr() == out.get_addr()).then_some((result.get_def()?, out.get_size()))
}

/// The output trial of the claimed call `call` that stands on exactly
/// `[addr, addr+size)`, or -1: the lookup `collectOutputTrialVarnodes` falls
/// back on for a range `ParamActive::which_trial` finds no trial for.
///
/// Upstream's `whichTrial` compares a one-byte range with the first trial only.
/// Where heritage has split a register the call reads into the result byte and
/// the rest, the rest stands first on a big-endian target and the call would
/// lose its output. Only a result this pass claimed for the call is looked up:
/// `kuna_callretpair` relies on the upstream lookup as it is.
pub fn claimed_result_trial(data: &Funcdata, call: OpId, active: &crate::fspec::ParamActive, addr: &Address, size: int4) -> int4 {
    if !data
        .kuna_passthrough_claims()
        .iter()
        .any(|c| c.addr == *addr && c.size == size && c.ret_owners.contains(&call))
    {
        return -1;
    }
    (0..active.get_num_trials())
        .find(|&i| active.get_trial(i).get_address() == addr && active.get_trial(i).get_size() == size)
        .unwrap_or(-1)
}

/// Let every reader of the claimed call `call`'s result read the result itself,
/// once `ActionActiveReturn` has given the call its output.
///
/// One byte of a four-byte register is not split from the other three: the
/// call kills the whole register it was given a read of ([`whole_register`]),
/// the RETURN reads the result through a SUBPIECE, and `RulePullsubIndirect`
/// leaves a COPY of the call's output in the same storage. Copy propagation
/// never enters a RETURN, so the COPY would stay. Taking it away changes only
/// how the statement is laid out: the function returns its callee's type
/// either way, handed on by the CALL's output ([`tail_return_type`]) or by the
/// COPY ([`copied_result_type`]). The COPY must be the output's only reader
/// and write the same storage.
pub fn return_result_directly(data: &mut Funcdata, call: OpId) {
    let Some(out) = data.obank().get(call).and_then(|o| o.get_out()) else { return };
    let Some((addr, size)) = data.vbank().get(out).map(|v| (v.get_addr().clone(), v.get_size())) else { return };
    if !data
        .kuna_passthrough_claims()
        .iter()
        .any(|c| c.whole && c.addr == addr && c.size == size && c.ret_owners.contains(&call))
    {
        return;
    }
    let Some(copy) = data.lone_descend(out) else { return };
    let Some(copied) = data.obank().get(copy).filter(|o| o.code() == OpCode::CPUI_COPY).and_then(|o| o.get_out()) else {
        return;
    };
    if !data.vbank().get(copied).is_some_and(|v| *v.get_addr() == addr) {
        return;
    }
    if data.total_replace(copied, out).is_ok() {
        data.op_destroy(copy);
    }
}

/// Must heritage leave `[addr, addr+size)` out of the function's own RETURN
/// trials?
///
/// A range this pass claimed is one the option-off run heritages only if a
/// later hole fill reads it, so the function's RETURN never registers it: a
/// claimed return register's RETURN trial is the pass's own
/// ([`claim_tail_return`]), and a claimed argument register gives the function
/// no return value it would not have had. Every CALL registers the range as
/// usual -- the trials are left unscored instead ([`claimed_range`]) -- so a
/// later hole fill needs no new read of a range dead-code removal has already
/// visited, and an earlier call keeps the return value a later read of the
/// range asks for (a Cortex-M `double` returned in r0:r1).
pub fn suppresses_return_trial(data: &Funcdata, addr: &Address, size: int4) -> bool {
    overlaps_claim(data.kuna_passthrough_claims(), addr, size)
}

/// Does `[addr, addr+size)` share a byte with any claimed range?
fn overlaps_claim(claims: &[PassThroughClaim], addr: &Address, size: int4) -> bool {
    let Some(sp) = addr.get_space() else { return false };
    let off = addr.get_offset();
    let end = off.wrapping_add(size.max(0) as u64);
    claims.iter().any(|c| {
        let same_space = c.addr.get_space().map(|s| s.get_index()) == Some(sp.get_index());
        let coff = c.addr.get_offset();
        same_space && coff < end && off < coff.wrapping_add(c.size as u64)
    })
}

/// The single general-purpose register that `[addr, addr+size)` is the low
/// part of, whatever fraction of it. Heritage refines a register read whole and
/// in part into the part and the rest, except one byte of four.
fn wider_register(entries: &[crate::fspec::ParamEntry], addr: &Address, size: int4) -> Option<(Address, int4)> {
    entries
        .iter()
        .find(|e| {
            e.get_type() == crate::dtype::type_class::TYPECLASS_GENERAL
                && e.is_exclusion()
                && e.get_space().get_type() == spacetype::IPTR_PROCESSOR
                && e.get_size() > size
                && e.justified_contain(addr, size) == 0
        })
        .map(|e| (Address::new(std::rc::Rc::clone(e.get_space()), e.get_base()), e.get_size()))
}

/// The whole register to give each producing call a read of when `[addr,
/// addr+size)` is claimed for their result alone ([`result_alone`]): the range
/// is the low part of one of the function's own argument registers
/// ([`wider_register`]) and no call can precede a producer ([`first_calls`]),
/// so the register reaches each as the function's input.
fn whole_register(
    data: &Funcdata,
    claims: &[PassThroughClaim],
    first: &[OpId],
    producers: &[OpId],
    (body_touches, beside_own): (bool, bool),
    addr: &Address,
    size: int4,
) -> Option<(Address, int4)> {
    let proto = data.get_func_proto();
    if !result_alone(claims, body_touches, beside_own, addr, size)
        || !producers.iter().all(|p| first.contains(p))
        || !proto.has_model()
    {
        return None;
    }
    wider_register(proto.model().input().get_entry(), addr, size)
}

/// Is `[addr, addr+size)` about to be claimed only for a tail call's result:
/// no call owns an argument trial for any of it (narrow, or the whole register
/// already), the body does not touch it, and no RETURN hands back the
/// function's own value in it?
fn result_alone(claims: &[PassThroughClaim], body_touches: bool, beside_own: bool, addr: &Address, size: int4) -> bool {
    !body_touches
        && !beside_own
        && !claims.iter().any(|c| !c.arg_owners.is_empty() && overlaps_claim(std::slice::from_ref(c), addr, size))
}

/// Is the argument trial `[addr, addr+size)` on a range this pass claimed?
///
/// Such a trial, at any call, is never scored: `checkInputTrialUse` marks it
/// inactive, which is where the option-off run's trial for the slot starts --
/// an unreferenced one `fillinMap` adds only to fill a hole before a later
/// argument. Left to `AncestorRealistic`, a register that reaches the call
/// through an earlier call is "killed by call", definitely not used, and
/// `forceNoUse` drops every argument after it. A returned register the body
/// touches itself (ARM `r0` at a `pop {r4,pc}`) has its trials with the option
/// off as well, and they are scored as they are there.
pub fn claimed_range(data: &Funcdata, addr: &Address, size: int4) -> bool {
    data.get_arch().pass_through && holds_trials(data.kuna_passthrough_claims(), addr, size)
}

/// Does `[addr, addr+size)` share a byte with a claim that keeps call-site
/// trials unscored: any claim but a return register the body touches itself?
fn holds_trials(claims: &[PassThroughClaim], addr: &Address, size: int4) -> bool {
    claims
        .iter()
        .filter(|c| !(c.arg_owners.is_empty() && c.body_touches))
        .any(|c| overlaps_claim(std::slice::from_ref(c), addr, size))
}

/// The forwarded registers a finalized call may still take, captured before its
/// dropped trials' Varnodes are gone.
#[derive(Clone, Debug)]
pub struct PendingPassThrough {
    /// The CALL op.
    pub op: OpId,
    /// `(storage, width, the function's own incoming Varnode)` per register.
    pub candidates: Vec<(Address, int4, VarnodeId)>,
    /// The callee stated nothing and the caller loaded the register its body
    /// run stops at ([`body_boundary_loaded`]).
    pub body_blocked: bool,
}

impl PendingPassThrough {
    /// This capture without the register at `addr`, or `None` when it had no
    /// other: the alignment pad of a callee `calleereadarg` takes past it.
    pub fn without(self, addr: &Address) -> Option<Self> {
        let candidates: Vec<_> = self.candidates.into_iter().filter(|(a, _, _)| a != addr).collect();
        (!candidates.is_empty()).then_some(PendingPassThrough { candidates, ..self })
    }
}

/// Record which of `fc`'s unused register trials stand on the function's own
/// incoming register with the callee's recovered prototype reading it, and
/// retire the unused trials on a range this pass claimed.
///
/// Called by `buildInputFromTrials` before anything else reads the trials. A
/// retired trial is invisible to the sibling and body rescues that run after it,
/// as it is with the option off, where the range was never heritaged and the
/// trial never existed.
pub fn capture(fc: &mut FuncCallSpecs, data: &Funcdata) -> Option<PendingPassThrough> {
    if !data.get_arch().pass_through {
        return None;
    }
    let op = fc.get_op();
    let mut candidates: Vec<(Address, int4, VarnodeId)> = Vec::new();
    let mut retire: Vec<int4> = Vec::new();
    for i in 0..fc.active_input().get_num_trials() {
        let t = fc.active_input().get_trial(i);
        if t.is_used() || t.is_definitely_not_used() || t.is_unref() || t.get_slot() < 1 {
            continue;
        }
        let (addr, size) = (t.get_address().clone(), t.get_size());
        if claimed_range(data, &addr, size) {
            retire.push(i);
        }
        let Some(vn) = data.obank().get(op).and_then(|o| o.get_in(t.get_slot())) else { continue };
        if !carries_own_value(data, op, vn, &addr, size) {
            continue;
        }
        if let Some(width) = stated_width(data, fc, &addr, size) {
            candidates.push((addr, width, vn));
        }
    }
    for i in retire {
        fc.get_active_input().get_trial_mut(i).mark_no_use();
    }
    let body_blocked = !candidates.is_empty() && body_boundary_loaded(fc, data);
    (!candidates.is_empty()).then_some(PendingPassThrough { op, candidates, body_blocked })
}

/// Is `vn`, read by the call `fc` at `[addr, addr+size)`, the function's own
/// value there, which the callee takes ([`stated_width`]): one this pass
/// forwards when the option is on? Such a register is one [`capture`] records
/// and [`extend_pending`] adds.
pub(crate) fn forwards(data: &Funcdata, fc: &FuncCallSpecs, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    carries_own_value(data, fc.get_op(), vn, addr, size) && stated_width_any(data, fc, addr, size).is_some()
}

/// Is `vn`, read by the call `op` at `[addr, addr+size)`, the function's own
/// incoming value there: its input Varnode, carried past calls that leave it
/// alone, an earlier call's result it hands on, or a float or integer register
/// reassembled from its pieces?
fn carries_own_value(data: &Funcdata, op: OpId, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    data.vbank()
        .get(vn)
        .is_some_and(|v| v.is_input() && !v.is_written() && *v.get_addr() == *addr && v.get_size() == size)
        || forwarded_own_input(data, vn, addr, size)
        || forwarded_call_result(data, op, vn, addr, size)
        || crate::kuna_armfloatargs::is_forwarded_input(data, vn, addr, size)
        || reassembled(data, vn, addr, size)
}

/// Mark trial `i` of call spec `idx`, scored inactive, as forwarded when the
/// call reads the function's own value there as `vn` and the callee takes it
/// ([`stated_width`]).
///
/// Such a trial stays inactive, but it fills its slot:
/// `forceInactiveChain` does not count it as a link of an inactive chain, so a
/// register or stack argument the caller loads after three or more forwarded
/// ones (`internal(argc,argv,opts,longopts,index,0,0)`,
/// `getprop(fdt,node,name,&len)`) is not cut off, and the hole-filling that
/// follows makes the forwarded registers arguments in front of it.
pub fn mark_forwarded(data: &mut Funcdata, idx: int4, i: int4, vn: VarnodeId) {
    let forwarded = {
        let fc = data.get_call_specs(idx);
        let t = fc.active_input().get_trial(i);
        !t.is_active()
            && !t.is_definitely_not_used()
            && carries_own_value(data, fc.get_op(), vn, t.get_address(), t.get_size())
            && stated_width(data, fc, t.get_address(), t.get_size()).is_some()
    };
    if forwarded {
        data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i).set_forwarded();
    }
}

/// What `forceInactiveChain` reads where a trial of call spec `fc` is
/// [`mark_forwarded`]: does the caller store into the first stack-argument slot
/// ([`stores_first_stack_arg`]), which registers does the callee take
/// ([`stated_registers`]), and which argument registers does its complete
/// decode show it never takes?
pub(crate) fn forwarded_evidence(data: &Funcdata, fc: &FuncCallSpecs) -> (bool, Vec<Address>, Vec<Address>) {
    let active = fc.active_input();
    if !(0..active.get_num_trials()).any(|i| active.get_trial(i).is_forwarded()) {
        return (false, Vec::new(), Vec::new());
    }
    let stored = data.kuna_passthrough_stack_arg_calls().contains(&fc.get_op());
    let entry = fc.get_entry_address();
    let takes = stated_registers(data, fc.proto(), entry, fc.get_op()).unwrap_or_default();
    let untaken = match data.kuna_callee_entry_dead(entry) {
        Some(dead) if fc.proto().has_model() => general_arg_registers(fc.proto().model())
            .into_iter()
            .filter(|(a, s)| dead.never_takes(a, *s) || dead.returns_untouched(a, *s))
            .map(|(a, _)| a)
            .collect(),
        _ => Vec::new(),
    };
    (stored, takes, untaken)
}

/// Is `vn` the function's own incoming integer register `[addr, addr+size)`
/// put back together from the pieces heritage split it into, around a
/// narrower result of a call read out of the same register (AArch64 `w0`
/// returned by a tail call that also takes the incoming `x0`)?
fn reassembled(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    data.vbank().get(vn).is_some_and(|v| v.is_written())
        && crate::kuna_armfloatargs::incoming_storage(data, vn).is_some_and(|(a, s)| a == *addr && s == size)
}

/// Extend each captured call's final argument list with the forwarded registers
/// its callee's recovered prototype names next, once every other rule has
/// finalized it. Returns how many calls gained arguments.
///
/// Runs last in `ActionActiveParam::apply`, so it can only add: the list the
/// upstream scoring and the sibling and body rescues settled on is kept as it
/// is, and must be a leading run of the stated list. Registers are taken in the
/// stated order and the extension stops at the first one the function does not
/// forward untouched, within its register file ([`extension_past_gaps`]).
pub fn extend_pending(data: &mut Funcdata, pending: &[PendingPassThrough]) -> int4 {
    pending.iter().filter(|p| extend_one(data, p)).count() as int4
}

/// [`extend_pending`] for one call.
fn extend_one(data: &mut Funcdata, p: &PendingPassThrough) -> bool {
    let Some(idx) = data.get_call_specs_index(p.op) else { return false };
    let (entry, current) = {
        let fc = data.get_call_specs(idx);
        (fc.get_entry_address().clone(), fc.final_input_storage().to_vec())
    };
    let nin = match data.obank().get(p.op) {
        Some(o) if !o.is_dead() && matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) => o.num_input(),
        _ => return false,
    };
    if nin != current.len() as int4 + 1 || current.iter().any(|(a, _)| !is_register(a)) {
        return false;
    }
    let proto = data.get_call_specs(idx).proto();
    let from_body = body_registers(data, proto, &entry, p.op).is_some();
    let Some(stated) = stated_registers(data, proto, &entry, p.op) else { return false };
    let have: Vec<Address> = current.iter().map(|(a, _)| a.clone()).collect();
    let offered: Vec<Address> = p.candidates.iter().map(|(a, _, _)| a.clone()).collect();
    let mut picked = extension(&have, &stated, &offered);
    if !from_body && have.len() + picked.len() < stated.len() && entry != *data.get_address() {
        if let Some(types) = data.kuna_protoorder_types(&entry) {
            let files: Vec<_> = types.inputs.iter().map(|(a, s, _)| register_file(proto, a, *s)).collect();
            let wider = extension_past_gaps(&have, &stated, &offered, |k| files.get(k).copied().flatten(), |kept| {
                placed_as_stated(data, proto, &types.inputs, kept)
            });
            if wider.len() > picked.len() {
                picked = wider;
            }
        }
    }
    let added: Vec<(Address, int4, VarnodeId)> = picked.into_iter().map(|k| p.candidates[k].clone()).collect();
    if added.is_empty() || (from_body && (p.body_blocked || have.len() + added.len() != stated.len())) {
        return false;
    }
    let mut newparam: Vec<VarnodeId> = (0..nin).filter_map(|i| data.obank().get(p.op).and_then(|o| o.get_in(i))).collect();
    if newparam.len() != nin as usize {
        return false;
    }
    let mut storage = current;
    for (addr, width, vn) in added {
        let Some(vsize) = data
            .vbank()
            .get(vn)
            .filter(|v| {
                (v.is_input() && *v.get_addr() == addr)
                    || forwarded_own_input(data, vn, &addr, v.get_size())
                    || forwarded_call_result(data, p.op, vn, &addr, v.get_size())
                    || crate::kuna_armfloatargs::is_forwarded_input(data, vn, &addr, width)
                    || reassembled(data, vn, &addr, v.get_size())
            })
            .map(|v| v.get_size())
        else {
            return false;
        };
        let arg = if width < vsize {
            match truncate_before(data, vn, width, p.op) {
                Some(v) => v,
                None => return false,
            }
        } else {
            vn
        };
        newparam.push(arg);
        storage.push((addr, width));
    }
    if data.op_set_all_input(p.op, &newparam).is_err() {
        return false;
    }
    data.get_call_specs_mut(idx).set_final_input_storage(storage);
    true
}

/// Which of `offered` extend the argument list `have` along the callee's stated
/// list, as indices into `offered`, in order.
///
/// `have` must be a leading run of `stated`; the registers `stated` names after
/// it are taken while each is offered, and the first that is not ends the
/// extension, because parameters are positional.
pub fn extension(have: &[Address], stated: &[Address], offered: &[Address]) -> Vec<usize> {
    if have.len() >= stated.len() || have.iter().zip(stated).any(|(a, s)| a != s) {
        return Vec::new();
    }
    stated[have.len()..].iter().map_while(|s| offered.iter().position(|a| a == s)).collect()
}

/// [`extension`] past stated registers the function does not forward, as
/// indices into `offered`.
///
/// Parameters are positional within one register file (`file_of`, by index
/// into `stated`: the type class of the model entries a register overlaps,
/// grouped entries one file, as upstream's resource sections count them).
/// AAPCS-VFP, AAPCS64 and SysV x86-64 fill float and core registers apart, so
/// an unforwarded `d0` in front of `r0` is no reason to drop `r0`. A gap blocks
/// the rest of its own file; past one, an offered register is taken only while
/// `placed` says the model puts the list kept so far, `have` included, exactly
/// in its stated storage ([`placed_as_stated`]), which a float slot that also
/// consumes a core one (Windows x64, MIPS o32) does not.
pub fn extension_past_gaps(
    have: &[Address],
    stated: &[Address],
    offered: &[Address],
    file_of: impl Fn(usize) -> Option<crate::dtype::type_class>,
    placed: impl Fn(&[usize]) -> bool,
) -> Vec<usize> {
    let mut kept: Vec<usize> = Vec::new();
    let mut out = Vec::new();
    let mut blocked: Vec<crate::dtype::type_class> = Vec::new();
    for (k, addr) in stated.iter().enumerate() {
        let Some(file) = file_of(k) else { break };
        if kept.len() < have.len() {
            if *addr == have[kept.len()] && !blocked.contains(&file) {
                kept.push(k);
            } else {
                blocked.push(file);
            }
            continue;
        }
        if blocked.contains(&file) {
            continue;
        }
        let Some(pos) = offered.iter().position(|a| a == addr) else {
            blocked.push(file);
            continue;
        };
        kept.push(k);
        if !blocked.is_empty() && !placed(&kept) {
            kept.pop();
            blocked.push(file);
            continue;
        }
        out.push(pos);
    }
    if kept.len() < have.len() {
        return Vec::new();
    }
    out
}

/// The register file of `[addr, addr+size)` in `proto`'s input list: the type
/// class of the first entry it overlaps, `TYPECLASS_GENERAL` for a grouped one.
fn register_file(proto: &crate::fspec::FuncProto, addr: &Address, size: int4) -> Option<crate::dtype::type_class> {
    if !proto.has_model() {
        return None;
    }
    let e = proto.model().input_opt()?.get_entry().iter().find(|e| e.intersects(addr, size))?;
    Some(if e.is_grouped() { crate::dtype::type_class::TYPECLASS_GENERAL } else { e.get_type() })
}

/// Does the call's model put the stated types of `kept` exactly in their
/// stated storage?
fn placed_as_stated(
    data: &Funcdata,
    proto: &crate::fspec::FuncProto,
    stated: &[(Address, int4, std::rc::Rc<crate::dtype::Datatype>)],
    kept: &[usize],
) -> bool {
    let arch = data.get_arch();
    let (Some(types), true) = (arch.types(), proto.has_model()) else { return false };
    let Ok(void_ty) = types.get_type_void() else { return false };
    let pieces = crate::fspec::PrototypePieces {
        intypes: kept.iter().map(|&k| std::rc::Rc::clone(&stated[k].2)).collect(),
        innames: (0..kept.len()).map(|i| format!("a{i}")).collect(),
        first_var_arg_slot: -1,
        ..Default::default()
    };
    let mut fp = crate::fspec::FuncProto::new();
    if fp.seed_locked_from_pieces(&pieces, std::rc::Rc::clone(proto.model()), void_ty, types, arch.manage()).is_err() {
        return false;
    }
    fp.num_params() == kept.len() as int4
        && kept.iter().enumerate().all(|(i, &k)| {
            fp.get_param(i as int4).is_some_and(|p| p.get_address() == stated[k].0 && p.get_size() == stated[k].1)
        })
}

/// The low `width` bytes of `vn`, as a `SUBPIECE` inserted before `op`: what
/// `buildInputFromTrials` does for a trial narrower than its Varnode.
pub(crate) fn truncate_before(data: &mut Funcdata, vn: VarnodeId, width: int4, op: OpId) -> Option<VarnodeId> {
    let (vaddr, vsize) = data.vbank().get(vn).map(|v| (v.get_addr().clone(), v.get_size()))?;
    let big_endian = data.get_arch().manage().get_default_code_space().map(|s| s.is_big_endian()).unwrap_or(false);
    let outaddr = if big_endian { &vaddr + ((vsize - width) as i64) } else { vaddr };
    let opaddr = data.obank().get(op)?.get_addr().clone();
    let newop = data.new_op(2, opaddr);
    let out = data.new_varnode_out(width, &outaddr, newop).ok()?;
    data.op_set_opcode_code(newop, OpCode::CPUI_SUBPIECE);
    data.op_set_input(newop, vn, 0).ok()?;
    let zero = data.new_constant(1, 0);
    data.op_set_input(newop, zero, 1).ok()?;
    data.op_insert_before(newop, op);
    Some(out)
}

#[cfg(test)]
#[path = "kuna_passthrough/tests.rs"]
mod tests;
