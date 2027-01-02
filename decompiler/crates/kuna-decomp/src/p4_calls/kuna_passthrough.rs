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
//! register `R` at a direct, unlocked, non-variadic call ([`stated_width`]):
//!
//! * the stated prototype has a parameter starting at `R`, and the list is one
//!   `protoorder`'s locking mode would accept as an arity claim
//!   ([`crate::p4_calls::kuna_protoorder::RecoveredTypes::arity_sound`]): all in
//!   registers, the callee's body does not read the register the next parameter
//!   would arrive in (a variadic's register-save prologue does), the list does not
//!   end on the last argument register, and it sits where the convention puts
//!   those types -- or else every register the list names in `R`'s register
//!   file is one the callee's body takes ([`register_file`] says what a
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
//! final list is bound to the stated one by position ([`positional_plan`]): the
//! stated registers in the stated order, each the call's own argument or one the
//! function forwards, up to the first that is neither. A forwarded register the
//! stated list puts in front of the call's own arguments goes in front of them:
//! the float file comes first on SysV x86-64 and AAPCS64, and an argument left
//! in a slot the callee states for the other file is bound to the wrong
//! parameter in the C, the unit's declaration and the facts' argument index
//! alike. `ActionInputPrototype` then makes the function's input a parameter
//! because the call now reads it. [`bind_to_statement`] then binds every other
//! call to a callee that states its list the same way, and refuses, with a
//! warning at the call, an argument no slot binds truthfully.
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
//! A call that fills every stack parameter the callee states passes the registers
//! in front of them that the callee uses, forwarded or not ([`passes_last`]).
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
use crate::p4_calls::kuna_hiddenretarg::hidden_return_slot;
use crate::p0_knowledge::options::on_or_off;
use crate::varnode::Varnode;

mod import_result;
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
/// callee's body must take it ([`crate::kuna_entryreads::callee_takes`]), or its
/// list be an arity claim whose finished body computes with the general register
/// where the entry walk proved nothing (sqlite `fts5ExprSynonymList` saves its
/// last two in its frame and reads them back behind a loop); the answer is the narrowest of the range, that parameter and what the body
/// consumes, so a register the callee reads as `edi` is passed as the `int` it
/// is. A call of the function to itself asks its own body instead
/// ([`self_takes`]). `None` for a locked or variadic call spec (its argument
/// list is not recovered from trials), an indirect call, a call the caller set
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
            || (general_purpose(fc.proto(), addr, size) && crate::kuna_entryreads::overlaps(&stated.used, addr, size))
    } else {
        let named = |same_file: bool| {
            let file = if same_file { register_file(fc.proto(), addr, size) } else { None };
            stated
                .inputs
                .iter()
                .filter(|(a, s, _)| is_register(a) && (!same_file || register_file(fc.proto(), a, *s) == file))
                .all(|(a, s, _)| takes(a, *s, true))
        };
        // A save area names the parameters that are no save, however many it
        // holds. A PLT stub hands on both.
        takes(addr, size, true)
            && if spills_registers(fc.proto(), stated) {
                data.kuna_passthrough_stub_jump() == Some(op) || !stated.spilled.contains(addr)
            } else {
                named(false) || named(true)
            }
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
/// Cortex-M, where four fill the register file). The registers a variadic save
/// area only spills do not count. Such a statement says nothing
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
    let saves = spills_registers(proto, stated);
    !stated.arity_sound
        && stated
            .inputs
            .iter()
            .filter(|(a, _, _)| !(saves && stated.spilled.contains(a)))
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

/// The general-purpose register entries of `model`'s input list, in order. An
/// entry over registers listed before it is another view of them (TriCore E4
/// after D4 and D5), not a further argument.
pub(crate) fn general_arg_entries(model: &crate::fspec::ProtoModel) -> Vec<&crate::fspec::ParamEntry> {
    let mut out: Vec<&crate::fspec::ParamEntry> = Vec::new();
    for e in model.input().get_entry() {
        if e.get_type() == crate::dtype::type_class::TYPECLASS_GENERAL
            && e.get_space().get_type() == spacetype::IPTR_PROCESSOR
            && !out.iter().any(|b| {
                e.get_base() <= b.get_base()
                    && b.get_base() + b.get_size() as u64 <= e.get_base() + e.get_size() as u64
            })
        {
            out.push(e);
        }
    }
    out
}

/// The storage of [`general_arg_entries`].
pub(crate) fn general_arg_registers(model: &crate::fspec::ProtoModel) -> Vec<(Address, int4)> {
    general_arg_entries(model)
        .into_iter()
        .map(|e| (Address::new(std::rc::Rc::clone(e.get_space()), e.get_base()), e.get_size()))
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
///
/// A PLT stub's own jump to a variadic export hands on every argument register:
/// the export names the first ones, and its caller may have passed the others.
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
    let regs = general_arg_registers(proto.model());
    if data.kuna_protoorder_variadic(entry).is_some() && data.kuna_passthrough_stub_jump() == Some(call) {
        return Some((regs, None));
    }
    let dead = data.kuna_callee_entry_dead(entry).filter(|f| f.is_complete())?;
    let full = data.kuna_passthrough_stack_arg_calls().contains(&call);
    let mut run = taken_run(dead, data.kuna_callee_entry_through(entry), &regs, full);
    if let Some(k) = data.kuna_protoorder_variadic(entry).and_then(|named| named.named_general) {
        run.truncate(k as usize);
    }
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
    let facts = data.kuna_callee_entry_through(entry).or_else(|| data.kuna_callee_entry_dead(entry));
    let width = facts.and_then(|f| f.live_input_width(addr, size)).unwrap_or(size);
    data.get_func_proto().possible_input_param(addr, width).then_some(width)
}

/// The registers the callee at `entry` takes, in order: its `protoorder`
/// statement, or, for a call of the function to itself, the argument registers
/// of its model up to the first its own body does not read; for a callee that
/// stated nothing, its [`body_registers`] under `proto`.
fn stated_registers(data: &Funcdata, proto: &crate::fspec::FuncProto, entry: &Address, call: OpId) -> Option<Vec<Address>> {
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

/// Can `[addr, addr+size)` be the SysV vector-register count: a [`return_only`]
/// register of the general file, `al` inside `rax`?
///
/// The count is an integer. A float register's piece is no count: an AArch64
/// `fmov d0,#9.0` also zeroes the rest of the SVE register `z0`, eight bytes at
/// a time, and the last of those writes, a piece of a float return register
/// that no parameter holds, read as the count, so every call that follows a
/// `double` it loads was taken to be variadic and passed nothing it forwards.
/// Nor is a piece of an argument register: where a call's argument trial reads
/// all of AArch64 `x0` and a tail claim the `w0` inside it, heritage joins the
/// two halves with a `PIECE` that reads the upper four bytes, which no
/// parameter starts at, and the function was taken to test the count.
fn vector_count_register(proto: &crate::fspec::FuncProto, addr: &Address, size: int4) -> bool {
    return_only(proto, addr, size)
        && proto.has_model()
        && proto.model().output_list().is_some_and(|list| {
            list.get_entry().iter().any(|e| {
                e.get_type() == crate::dtype::type_class::TYPECLASS_GENERAL && e.justified_contain(addr, size) >= 0
            })
        })
        && !proto.model().input_opt().is_some_and(|list| list.get_entry().iter().any(|e| e.intersects(addr, size)))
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
/// no-op (a MIPS mode switch's `v0 = v0`) is neither read nor write.
///
/// Only x86 has the count. gcc loads a caller's own result ahead of a call that
/// leaves it alone (MIPS `li v0,6; bal dsoft`), and that is no setup.
pub(crate) fn set_up_as_variadic(data: &Funcdata, idx: int4) -> bool {
    let arch = data.get_arch();
    if !arch.x64_float_lane && !arch.x86_32_slots {
        return false;
    }
    let fc = data.get_call_specs(idx);
    let proto = fc.proto();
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
            data.vbank().get(v).map(|v| vector_count_register(proto, v.get_addr(), v.get_size())).unwrap_or(false)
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
            .map(|v| vector_count_register(proto, v.get_addr(), v.get_size()))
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
            if same
                && w.get_space().range_contains(
                    w.get_offset(),
                    w.get_size().max(0) as u64,
                    addr.get_offset(),
                    size.max(0) as u64,
                )
            {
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
            if !vector_count_register(proto, v.get_addr(), v.get_size()) {
                continue;
            }
            let (off, end) = (v.get_offset(), v.get_offset() + v.get_size() as u64);
            if !written.iter().any(|&(w, ws)| w <= off && end <= w + ws as u64) {
                return true;
            }
        }
        if let Some(v) = o.get_out().and_then(|v| data.vbank().get(v)) {
            if vector_count_register(proto, v.get_addr(), v.get_size()) {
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
pub(crate) fn first_calls(data: &Funcdata) -> Vec<OpId> {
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

/// Claim the untouched general registers of shared argument slots
/// ([`crate::p4_calls::kuna_sharedslot::untouched`]) at the calls no other call precedes.
fn claim_shared_slots(data: &mut Funcdata, first: &[OpId], claims: &mut Vec<PassThroughClaim>) {
    for idx in 0..data.num_calls() {
        let op = data.get_call_specs(idx).get_op();
        if !data.get_call_specs(idx).is_input_active() || !first.contains(&op) {
            continue;
        }
        for (addr, size) in crate::p4_calls::kuna_sharedslot::untouched(data, idx) {
            let claimed = claims.iter().position(|c| c.addr == addr && c.size == size);
            if claimed.is_none() && touched(data, &addr, size) {
                continue;
            }
            let nin = data.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
            let vn = data.new_varnode(size, &addr, None);
            if data.op_insert_input(op, vn, nin).is_err() {
                continue;
            }
            let ai = data.get_call_specs_mut(idx).get_active_input();
            ai.register_trial(&addr, size);
            let t = ai.get_num_trials() - 1;
            ai.get_trial_mut(t).set_slot(nin);
            match claimed {
                Some(k) => claims[k].arg_owners.push(op),
                None => claims.push(PassThroughClaim {
                    addr,
                    size,
                    arg_owners: vec![op],
                    ret_owners: Vec::new(),
                    body_touches: false,
                    beside_own: false,
                    whole: false,
                }),
            }
        }
    }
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
            let stub = (0..data.num_calls())
                .map(|i| data.get_call_specs(i))
                .find(|fc| fc.is_bound_tail())
                .map(|fc| fc.get_op());
            data.kuna_set_passthrough_stub_jump(stub);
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
            fed_result(data, op)
        } else {
            continue;
        };
        let entry = data.get_call_specs(idx).get_entry_address().clone();
        let proto = data.get_call_specs(idx).proto();
        let stated: Vec<(Address, int4)> = match data.kuna_protoorder_types(&entry) {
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
        };
        for (pos, (addr, stated_size)) in stated.iter().cloned().enumerate() {
            // Scored as a trial of the call's own ([`stated_taken`]): it is no
            // value of this function's caller.
            let member = !first.contains(&op) && returned_member(data, op, &stated[..=pos]);
            if let Some(from) = producing_call(data, op).filter(|_| member) {
                data.kuna_note_returned_member(from, addr.clone(), stated_size);
            }
            let handed = |(a, n): &(Address, int4)| fed.as_ref().is_some_and(|(r, m)| within(a, *n, r, *m));
            if !member && !first.contains(&op) {
                let unmoved = match &fed {
                    Some(_) => stated[..=pos].iter().all(handed),
                    None => survives_calls(data, op, &addr, stated_size),
                };
                if !unmoved {
                    continue;
                }
            }
            let size = {
                let fc = data.get_call_specs(idx);
                let passed = |a: &Address, n| fc.active_input().which_trial(a, n) >= 0 || stated_width(data, fc, a, n).is_some();
                stated_width(data, fc, &addr, stated_size)
                    .or_else(|| hole_width(data, fc, &addr, stated_size, passed).filter(|_| first.contains(&op)))
            };
            let Some(size) = size else { continue };
            if !no_hole_before(data, data.get_call_specs(idx).proto(), &stated, pos, &claims)
                && !float_read(data, data.get_call_specs(idx), &addr, stated_size)
            {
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
            if member {
                continue;
            }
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
    if pass == ClaimPass::Initial {
        claim_shared_slots(data, &first, &mut claims);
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
/// never to write the register it carries ([`call_leaves_alone`]): the
/// convention lets any other call clobber it, and a register that survives only
/// on paper is no argument.
///
/// The slot may sit inside a wider value, followed by its bytes: x86-64
/// `movapd %xmm0,%xmm7` at entry and `movapd %xmm7,%xmm0` before the call copy
/// the incoming `double` as the low half of whole `xmm` registers, which
/// heritage joins with a `PIECE` because `pxor %xmm0,%xmm0` reads all of
/// `xmm0` (libtiff `DoubleToRational`'s first call to
/// `ToRationalEuclideanGCD`). A `SUBPIECE` takes the slot from a wider value
/// and a `PIECE` from the half that holds all of it; the incoming register it
/// reaches must hold the slot's bytes at `addr`.
pub fn forwarded_own_input(data: &Funcdata, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    // (Varnode, offset of the slot's first byte from the Varnode's address).
    let mut todo = vec![(vn, 0u64)];
    let mut seen = vec![(vn, 0u64)];
    let mut found = false;
    let width = size.max(0) as u64;
    while let Some((cur, pos)) = todo.pop() {
        let Some(v) = data.vbank().get(cur) else { return false };
        let vsize = v.get_size().max(0) as u64;
        if size <= 0 || pos.checked_add(width).is_none_or(|end| end > vsize) {
            return false;
        }
        if v.is_input() {
            if v.get_space().get_index() != addr.get_space().map_or(-1, |s| s.get_index())
                || v.get_offset().checked_add(pos) != Some(addr.get_offset())
            {
                return false;
            }
            found = true;
            continue;
        }
        // (kuna `gostringargs`) a word of the function's own joined string input
        if pos == 0 && vsize == width {
            if let Some((word, _)) = crate::p3_dataflow::kuna_gostringpiece::own_string_word(data, cur) {
                if word != *addr {
                    return false;
                }
                found = true;
                continue;
            }
        }
        let Some(op) = v.get_def().and_then(|d| data.obank().get(d)) else { return false };
        let big = v.get_addr().is_big_endian();
        let size_of = |id: VarnodeId| data.vbank().get(id).map(|x| x.get_size().max(0) as u64);
        // An INDIRECT is asked about the register it carries, which a copy may
        // have changed (`movapd %xmm0,%xmm7`). One on other storage, a stack
        // slot a spill holds, is asked about the slot's own register, as it
        // always was: the callee summary answers for registers, and a stack
        // offset near the top of the space is no range it can measure.
        let carried = if is_register(v.get_addr()) { v.get_addr() + pos as i64 } else { addr.clone() };
        let next: Vec<(VarnodeId, u64)> = match op.code() {
            OpCode::CPUI_MULTIEQUAL => (0..op.num_input()).filter_map(|i| op.get_in(i)).map(|i| (i, pos)).collect(),
            OpCode::CPUI_COPY => op.get_in(0).into_iter().map(|i| (i, pos)).collect(),
            OpCode::CPUI_INDIRECT if !op.is_indirect_creation() && call_leaves_alone(data, op, &carried, size) => {
                op.get_in(0).into_iter().map(|i| (i, pos)).collect()
            }
            OpCode::CPUI_SUBPIECE => {
                let (Some(whole), Some(k)) = (op.get_in(0), op.get_in(1).and_then(|c| data.vbank().get(c))) else {
                    return false;
                };
                let Some(wsize) = size_of(whole) else { return false };
                if !k.is_constant() || k.get_offset().checked_add(vsize).is_none_or(|e| e > wsize) {
                    return false;
                }
                let at = if big { wsize - vsize - k.get_offset() } else { k.get_offset() };
                vec![(whole, at + pos)]
            }
            OpCode::CPUI_PIECE => {
                let (Some(hi), Some(lo)) = (op.get_in(0), op.get_in(1)) else { return false };
                let (Some(hsize), Some(lsize)) = (size_of(hi), size_of(lo)) else { return false };
                // The half at the lower address: `lo` on a little-endian file.
                let (first, fsize, second) = if big { (hi, hsize, lo) } else { (lo, lsize, hi) };
                if pos + width <= fsize {
                    vec![(first, pos)]
                } else if pos >= fsize {
                    vec![(second, pos - fsize)]
                } else {
                    return false;
                }
            }
            _ => return false,
        };
        for n in next {
            if !seen.contains(&n) {
                if seen.len() >= 64 {
                    return false;
                }
                seen.push(n);
                todo.push(n);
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
    leaves_register(data, data.get_call_specs(idx), addr, size)
}

/// Is `fc` a direct call whose decoded callee body never writes `[addr,
/// addr+size)`?
fn leaves_register(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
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

/// Does the callee of `spec`, whose list is a sound claim of arity, read the
/// float register `[addr, addr+size)`, in a convention that fills its float
/// registers on their own?
///
/// The call then passes a value there. Where nothing in the function writes the
/// register it is the function's own parameter, and so is every float register
/// in front of it, which its caller filled first whether or not the function
/// reads them.
fn float_read(data: &Funcdata, spec: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let entry = spec.get_entry_address();
    vector_file(spec.proto(), addr, size) == Some(true)
        && !grouped(spec.proto(), addr)
        && data.kuna_binding_statement(entry).is_some_and(|t| t.arity_sound)
        && crate::kuna_entryreads::body_reads(data, entry, addr, size, true)
}

/// Does the float register `[addr, addr+size)` hold the function's own value at
/// the call `op`, though other calls may run before it: does every other call
/// of the function leave it alone ([`leaves_register`])?
///
/// The callee of `op` reads it, and the claim stands or falls with that, so a
/// list the claim cannot fill has every argument behind the float refused.
fn survives_calls(data: &Funcdata, op: OpId, addr: &Address, size: int4) -> bool {
    data.get_call_specs_index(op).is_some_and(|i| float_read(data, data.get_call_specs(i), addr, size))
        && (0..data.num_calls())
            .map(|i| data.get_call_specs(i))
            .all(|fc| fc.get_op() == op || leaves_register(data, fc, addr, size))
}

/// Is the last register of `run`, the start of the list the callee of `op`
/// states, one more member of the float struct the call just before `op`
/// returned?
///
/// AArch64 returns `struct { float x, y, c, s; }` in `s0`..`s3` and takes one in
/// the same registers, so `make(b, id, get(b), def, type)` hands four floats on
/// with no move, and only `s0` is the stated result. Both ends must show it:
/// the producer's body writes each float register of the run on its way out,
/// and the callee's reads it.
fn returned_member(data: &Funcdata, op: OpId, run: &[(Address, int4)]) -> bool {
    let Some(spec) = data.get_call_specs_index(op).map(|i| data.get_call_specs(i)) else { return false };
    let proto = spec.proto();
    let vector = |(a, n): &(Address, int4)| vector_file(proto, a, *n) == Some(true) && !grouped(proto, a);
    let floats: Vec<_> = run.iter().filter(|r| vector(r)).collect();
    if floats.len() < 2 || !run.last().is_some_and(vector) {
        return false;
    }
    let Some(writes) = producing_call(data, op)
        .and_then(|c| data.get_call_specs_index(c))
        .and_then(|i| data.kuna_callee_ret_writes(data.get_call_specs(i).get_entry_address()))
    else {
        return false;
    };
    floats.iter().all(|(addr, size)| {
        let index = addr.get_space().map(|s| s.get_index());
        let end = addr.get_offset() + *size as u64;
        writes.written_ranges().iter().any(|&(space, off, n)| {
            Some(space) == index && off <= addr.get_offset() && end <= off + n.max(0) as u64
        }) && data.kuna_binding_statement(spec.get_entry_address()).is_some()
            && crate::kuna_entryreads::body_reads(data, spec.get_entry_address(), addr, *size, true)
    })
}

/// Is `addr` in an entry of `proto`'s input list that shares its slot with
/// another register, as Windows x64 `xmm0` does with `rcx`?
fn grouped(proto: &crate::fspec::FuncProto, addr: &Address) -> bool {
    proto.has_model()
        && proto.model().input_opt().is_some_and(|l| l.get_entry().iter().any(|e| e.intersects(addr, 1) && e.is_grouped()))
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
/// Positions in the function's own list count within one register file of the
/// call's model ([`register_file`]): SysV x86-64 and
/// AAPCS64 fill float and core registers apart, so a `double` the function
/// loads into `xmm0` for the call is no hole in front of the `edi` it hands on
/// (`halve(a, 9.0)`), and the claim gives the function its `int` as its first
/// parameter whatever the float registers hold. Grouped entries (Windows x64,
/// where `xmm0` and `rcx` are one slot) are one file, and still count.
///
/// The evidence is one-sided, as everywhere this walk is read: a body the walk
/// cannot settle keeps the claim.
fn no_hole_before(
    data: &Funcdata,
    proto: &crate::fspec::FuncProto,
    stated: &[(Address, int4)],
    pos: usize,
    claims: &[PassThroughClaim],
) -> bool {
    if pos == 0 {
        return true;
    }
    let Some(facts) = data.kuna_callee_entry_dead(data.get_address()) else { return true };
    let file = register_file(proto, &stated[pos].0, stated[pos].1);
    stated[..pos]
        .iter()
        .filter(|(a, sz)| file.is_none() || register_file(proto, a, *sz) == file)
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
    let mut holes: Vec<(Address, int4, VarnodeId)> = Vec::new();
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
            if let Some((at, width)) = read_general(data, fc, &addr, size, vn) {
                candidates.push((at, width, vn));
            }
            continue;
        }
        match stated_width(data, fc, &addr, size) {
            Some(width) => candidates.push((addr, width, vn)),
            None => holes.push((addr, size, vn)),
        }
    }
    for (addr, size, vn) in holes {
        let passed = |a: &Address, _| {
            let same = |b: &Address| same_slot(fc.proto(), b, a);
            let trials = fc.active_input();
            candidates.iter().any(|(c, _, _)| same(c))
                || (0..trials.get_num_trials()).map(|i| trials.get_trial(i)).any(|t| t.is_used() && same(t.get_address()))
        };
        if let Some(width) = hole_width(data, fc, &addr, size, passed) {
            candidates.push((addr, width, vn));
        }
    }
    for i in retire {
        fc.get_active_input().get_trial_mut(i).mark_no_use();
    }
    let body_blocked = !candidates.is_empty() && body_boundary_loaded(fc, data);
    (!candidates.is_empty()).then_some(PendingPassThrough { op, candidates, body_blocked })
}

/// How many bytes of the general register `[addr, addr+size)` the callee of `fc`
/// takes in front of an argument the call has `passed`, by a list that is a
/// sound claim of arity?
///
/// [`stated_width`] waits for proof that the callee takes the register, and a
/// callee in a call cycle may state its list before the callee it hands the
/// register to has stated its own. Mid-list the register is a parameter either
/// way, and without it the arguments behind it have no place: mujs's
/// `jsV_tointeger(J, v)` printed `jsV_tonumber()`. A callee that hands it to a
/// jump table's targets never reads it by name (lua `luaK_dischargevars` on
/// PowerPC).
fn hole_width(
    data: &Funcdata,
    fc: &FuncCallSpecs,
    addr: &Address,
    size: int4,
    passed: impl Fn(&Address, int4) -> bool,
) -> Option<int4> {
    let entry = fc.get_entry_address();
    if entry == data.get_address() || fc.is_input_locked() || fc.is_dotdotdot() || !general_purpose(fc.proto(), addr, size) {
        return None;
    }
    let types = data.kuna_binding_statement(entry).filter(|t| t.arity_sound && !t.vararg_tail.contains(addr))?;
    let at = types.inputs.iter().position(|(a, n, _)| a == addr && *n <= size)?;
    let width = types.inputs[at].1;
    (types.inputs[at + 1..].iter().any(|(a, n, _)| passed(a, *n)) && !callee_never_reads(data, fc, addr, width))
        .then_some(width)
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
        || handed_call_result(data, op, vn, addr, size)
        || crate::kuna_armfloatargs::is_forwarded_input(data, vn, addr, size)
        || reassembled(data, vn, addr, size)
}

/// Is `vn` the output of another call, in exactly the storage `[addr,
/// addr+size)` the call `op` reads it from: a result handed straight on? The
/// value is that call's result, written by nothing since, so a callee that
/// states a parameter there is passed it. libpng `png_get_sCAL_fixed` calls
/// `strtod` and hands its `double` in `xmm0` to `png_fixed(png_ptr,fp,text)`
/// with no move; the caller's own scoring left that trial inactive, and
/// `png_fixed(png_ptr,text)` bound the pointer to the `double`.
fn handed_call_result(data: &Funcdata, op: OpId, vn: VarnodeId, addr: &Address, size: int4) -> bool {
    data.vbank().get(vn).is_some_and(|v| {
        *v.get_addr() == *addr
            && v.get_size() == size
            && v.get_def().is_some_and(|d| {
                d != op
                    && data
                        .obank()
                        .get(d)
                        .is_some_and(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
            })
    })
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

/// What `forceInactiveChain` reads at call spec `fc`: the registers the call may
/// pass without a trial that shows it, and what the caller's stack store and the
/// callee's body say about the ones behind them.
#[derive(Clone, Debug, Default)]
pub(crate) struct ForwardedEvidence {
    /// The caller fills the first stack-argument slot ([`stores_first_stack_arg`]).
    pub stored: bool,
    /// The registers the callee takes ([`stated_registers`]).
    pub takes: Vec<Address>,
    /// The argument registers the callee's complete decode shows it never takes.
    pub untaken: Vec<Address>,
    /// The registers the call passes because it fills the stack parameters behind
    /// them ([`passes_last`]).
    pub before_stack: Vec<Address>,
    /// The stack parameters the callee states, where [`Self::before_stack`] names
    /// a register: by that evidence, no other stack slot is an argument.
    pub stated_stack: Vec<Address>,
}

/// The [`ForwardedEvidence`] of `fc`, empty where no trial is
/// [`mark_forwarded`] and no register is passed by [`passes_last`].
pub(crate) fn forwarded_evidence(data: &Funcdata, fc: &FuncCallSpecs) -> ForwardedEvidence {
    let active = fc.active_input();
    let (before_stack, stated_stack) = passes_last(data, fc).unwrap_or_default();
    if before_stack.is_empty() && !(0..active.get_num_trials()).any(|i| active.get_trial(i).is_forwarded()) {
        return ForwardedEvidence::default();
    }
    let entry = fc.get_entry_address();
    let untaken = match data.kuna_callee_entry_dead(entry) {
        Some(dead) if fc.proto().has_model() => general_arg_registers(fc.proto().model())
            .into_iter()
            .filter(|(a, s)| dead.never_takes(a, *s) || dead.returns_untouched(a, *s))
            .map(|(a, _)| a)
            .collect(),
        _ => Vec::new(),
    };
    ForwardedEvidence {
        stored: data.kuna_passthrough_stack_arg_calls().contains(&fc.get_op()),
        takes: stated_registers(data, fc.proto(), entry, fc.get_op()).unwrap_or_default(),
        untaken,
        before_stack,
        stated_stack,
    }
}

/// The registers the callee of `fc` takes, when the caller fills every stack
/// parameter the callee states, with those: the call then passes the registers in
/// front of them as well. Another slot in front of the last of them may be padding
/// or the caller's scratch space, and no argument list is built over it.
///
/// The callee's body has to read or store each register. One it never touches may
/// be the padding in front of an aligned 64-bit argument. A store is enough: a
/// callee that keeps a parameter in its frame does nothing else with the register.
fn passes_last(data: &Funcdata, fc: &FuncCallSpecs) -> Option<(Vec<Address>, Vec<Address>)> {
    let entry = fc.get_entry_address();
    if !data.get_arch().pass_through || entry == data.get_address() || fc.is_input_locked() || fc.is_dotdotdot() {
        return None;
    }
    let stated = data.kuna_binding_statement(entry).filter(|s| s.vararg_tail.is_empty() && s.spilled.is_empty())?;
    let stack = filled_stack(&stated.inputs, fc.active_input())?;
    let registers: Vec<Address> = stated
        .inputs
        .iter()
        .filter(|(a, n, _)| is_register(a) && crate::kuna_entryreads::callee_takes(data, entry, a, *n, false))
        .map(|(a, _, _)| a.clone())
        .collect();
    (!registers.is_empty()).then_some((registers, stack))
}

/// The stack slots of the parameters `inputs`, when the last parameter is one,
/// an active trial of `active` fills each, and no other stack trial in front of
/// the last is still open.
fn filled_stack<T>(inputs: &[(Address, int4, T)], active: &crate::fspec::ParamActive) -> Option<Vec<Address>> {
    let on_stack = crate::p4_calls::kuna_stackarggap::address_is_spacebase;
    let trials = || (0..active.get_num_trials()).map(|i| active.get_trial(i));
    let (last, _, _) = inputs.last().filter(|(a, _, _)| on_stack(a))?;
    let mut stack = Vec::new();
    for (addr, size, _) in inputs.iter().filter(|(a, _, _)| on_stack(a)) {
        if !trials().any(|t| t.is_active() && t.get_address() == addr && t.get_size() >= *size) {
            return None;
        }
        stack.push(addr.clone());
    }
    let open = trials().any(|t| {
        let a = t.get_address();
        on_stack(a) && a.get_offset() < last.get_offset() && !t.is_definitely_not_used() && !stack.contains(a)
    });
    (!open).then_some(stack)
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
/// Runs last in `ActionActiveParam::apply`, after the upstream scoring and the
/// sibling and body rescues settled the list. Against a `protoorder` statement
/// the list is bound to the stated one by position ([`positional_plan`]): the
/// forwarded registers go where the stated list has them, in front of the
/// call's own arguments too, and an argument of the call's own no slot binds
/// truthfully is refused with a warning at the call, as is a forwarded register
/// past a stated one the call neither passes nor forwards (`bits_tail` hands
/// `rdi` to `bits(xmm0, rdi)` but cannot forward the `xmm0` it states as an
/// integer, and `bits(a0)` would bind the pointer to the double). Against a callee's body
/// reads or an indirect call's targets, which name only the registers they
/// take, the list is only extended, along the run that follows it.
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
        Some(o) if !o.is_dead() && o.code() == OpCode::CPUI_CALL => o.num_input(),
        _ => return false,
    };
    if nin != current.len() as int4 + 1 {
        return false;
    }
    let stacked = current.iter().any(|(a, _)| !is_register(a));
    let proto = data.get_call_specs(idx).proto();
    let from_body = body_registers(data, proto, &entry, p.op).is_some();
    let Some(stated) = stated_registers(data, proto, &entry, p.op) else { return false };
    let have: Vec<Address> = current.iter().map(|(a, _)| a.clone()).collect();
    let offered: Vec<Address> = p.candidates.iter().map(|(a, _, _)| a.clone()).collect();
    let positional = !from_body && entry != *data.get_address();
    let types = positional.then(|| data.kuna_binding_statement(&entry).filter(|t| binds_by_storage(&t.inputs))).flatten();
    // A list extended along the callee's body reads names registers only, and
    // is extended past the call's own registers: a stack argument there would
    // end up in front of them.
    if stacked && types.is_none() {
        return false;
    }
    // A forwarded register the callee states that the bound list cannot place:
    // past a stated register the call neither passes nor forwards, it would bind
    // to the parameter in front of its own, so it is refused with a warning.
    let mut unplaced: Vec<(Address, int4)> = Vec::new();
    let plan = match types {
        Some(types) => {
            let Some(plan) = fixed_plan(data, idx, &current, &types.inputs, &offered) else { return false };
            let proven = body_proves(data, &entry, &types.inputs);
            unplaced = p
                .candidates
                .iter()
                .enumerate()
                .filter(|(k, (a, _, _))| {
                    (types.arity_sound || proven)
                        && stated.iter().any(|s| same_slot(proto, s, a))
                        && !have.iter().any(|h| same_slot(proto, h, a))
                        && !plan.picks.contains(&Pick::Offered(*k))
                })
                .map(|(_, (a, w, _))| (a.clone(), *w))
                .collect();
            plan
        }
        None => {
            let mut picks: Vec<Pick> = (0..have.len()).map(Pick::Have).collect();
            let mut added = extension(&have, &stated, &offered);
            let cut = data.kuna_protoorder_types(&entry).filter(|t| positional && t.cut_short);
            if let Some(types) = cut.filter(|_| have.len() + added.len() < stated.len()) {
                let files: Vec<_> = types.inputs.iter().map(|(a, s, _)| register_file(proto, a, *s)).collect();
                let wider = extension_past_gaps(&have, &stated, &offered, |k| files.get(k).copied().flatten(), |kept| {
                    placed_as_stated(data, proto, &types.inputs, kept)
                });
                if wider.len() > added.len() {
                    added = wider;
                }
            }
            picks.extend(added.into_iter().map(Pick::Offered));
            Plan { bound: picks.len(), picks, refused: Vec::new(), dropped: Vec::new(), complete: true }
        }
    };
    let added = plan.picks.iter().filter(|k| matches!(k, Pick::Offered(_))).count();
    if (added == 0 && plan.refused.is_empty() && plan.dropped.is_empty() && unplaced.is_empty())
        || (from_body && (p.body_blocked || have.len() + added != stated.len()))
    {
        return false;
    }
    let mut refused: Vec<(Address, int4)> = plan.left_out().map(|h| current[h].clone()).collect();
    refused.extend(unplaced);
    let (plan, bound) = (plan.picks, plan.bound);
    let old: Vec<VarnodeId> = (0..nin).filter_map(|i| data.obank().get(p.op).and_then(|o| o.get_in(i))).collect();
    if old.len() != nin as usize {
        return false;
    }
    let mut newparam = vec![old[0]];
    let mut storage = Vec::with_capacity(plan.len());
    for pick in plan {
        let k = match pick {
            Pick::Have(h) => {
                newparam.push(old[h + 1]);
                storage.push(current[h].clone());
                continue;
            }
            Pick::Offered(k) => k,
        };
        let (addr, width, vn) = p.candidates[k].clone();
        let Some(vsize) = data
            .vbank()
            .get(vn)
            .filter(|v| {
                (v.is_input() && *v.get_addr() == addr)
                    || forwarded_own_input(data, vn, &addr, v.get_size())
                    || forwarded_call_result(data, p.op, vn, &addr, v.get_size())
                    || handed_call_result(data, p.op, vn, &addr, v.get_size())
                    || crate::kuna_armfloatargs::is_forwarded_input(data, vn, &addr, width)
                    || reassembled(data, vn, &addr, v.get_size())
                    || (v.get_size() >= width && read_general(data, data.get_call_specs(idx), &addr, width, vn).is_some())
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
    if !rebind(data, idx, &old, &newparam, &current) {
        return false;
    }
    data.get_call_specs_mut(idx).set_final_input_storage(storage);
    warn_refused(data, idx, &stated, &refused, false, bound);
    true
}

/// Bind every call to a callee that states its parameter list to that list
/// by position, once every rule has settled the call's arguments: the last
/// step of `ActionActiveParam`, after [`extend_pending`].
///
/// An argument is printed in the slot where the C, a unit's declaration of the
/// callee and the facts' argument index all bind it: its position in the
/// call's list. That binds it to the callee's parameter at the same position,
/// so a call whose list puts an argument in a slot the callee states for
/// other storage states a wrong fact about the callee's parameter. SysV x86-64
/// and AAPCS64 list the float registers first, so a call that loses a float the
/// callee takes moves every integer argument into a float slot (`f(7)` for
/// `double f(double a0,int a1)`), and one that keeps a float the callee does
/// not take moves the integers the other way (`mix(2.5)` for `int mix(int a0)`).
/// The call's arguments are put in the stated order ([`positional_plan`]); an
/// argument that would still bind to another parameter's slot -- one past a
/// stated register the call does not pass, or one the callee does not state
/// in front of one it does -- is refused and named in a warning at the call,
/// since nothing places it truthfully.
///
/// A callee whose recovered prototype is variadic states only its named
/// parameters' storage ([`crate::kuna_protoorder::park_recovered`]): the call's
/// arguments in them go first, in their order, and the rest follow as the
/// variadic ones (`err(tif,module,fmt,x)` passes `x` in `xmm0`, which the
/// call's own list puts first).
///
/// Only an unlocked direct call whose arguments are registers, or registers
/// followed by stack slots, is bound: a locked or variadic call's list is its
/// declaration, and a call through a pointer or to the function itself states
/// no list here. A stack argument binds to the stated parameter in its
/// position, which must be the same stack slot ([`bound_plan`]), and one that
/// would bind to another parameter is refused like a register. A list that is a leading run of the
/// stated one, or the stated one followed by more, is already bound.
pub fn bind_to_statement(data: &mut Funcdata) {
    for idx in 0..data.num_calls() {
        let (op, entry, current) = {
            let fc = data.get_call_specs(idx);
            (fc.get_op(), fc.get_entry_address().clone(), fc.final_input_storage().to_vec())
        };
        let fc = data.get_call_specs(idx);
        if current.is_empty()
            || fc.is_input_locked()
            || fc.is_dotdotdot()
            || entry == *data.get_address()
        {
            continue;
        }
        let nin = match data.obank().get(op) {
            Some(o) if !o.is_dead() && o.code() == OpCode::CPUI_CALL => o.num_input(),
            _ => continue,
        };
        if nin != current.len() as int4 + 1 {
            continue;
        }
        let proto = fc.proto();
        let (stated, plan, closed) = if let Some(types) = data.kuna_binding_statement(&entry) {
            if !binds_by_storage(&types.inputs) {
                continue;
            }
            let stated: Vec<Address> = types.inputs.iter().map(|(a, _, _)| a.clone()).collect();
            let plan = fixed_plan(data, idx, &current, &types.inputs, &[]);
            (stated, plan, false)
        } else if let Some(named) = data.kuna_protoorder_variadic(&entry) {
            if named.params.iter().any(|(a, _, _)| a.get_space().is_none_or(|s| s.get_type() == spacetype::IPTR_JOIN)) {
                continue;
            }
            let stated: Vec<Address> = named.params.iter().map(|(a, _, _)| a.clone()).collect();
            let sized: Vec<(Address, int4)> = named.params.iter().map(|(a, n, _)| (a.clone(), *n)).collect();
            let reads_named = |k: usize| crate::kuna_entryreads::body_reads(data, &entry, &sized[k].0, sized[k].1, false);
            let rank = |a: &Address| model_rank(proto, a);
            match bound_plan(&current, &sized, &[], true, rank, |_| true, |_| false, reads_named, |_| true) {
                Some(plan) => {
                    let (plan, closed) = close_variadic_tail(plan, proto, &current, named);
                    (stated, Some(plan), closed)
                }
                None => continue,
            }
        } else {
            continue;
        };
        let Some(plan) = plan else { continue };
        let unchanged = plan.refused.is_empty()
            && plan.dropped.is_empty()
            && plan.picks.iter().enumerate().all(|(i, p)| *p == Pick::Have(i));
        if unchanged {
            if plan.bound < current.len() {
                data.kuna_note_bound_arguments(op, plan.bound as u32);
            }
            continue;
        }
        let old: Vec<VarnodeId> = (0..nin).filter_map(|i| data.obank().get(op).and_then(|o| o.get_in(i))).collect();
        if old.len() != nin as usize {
            continue;
        }
        let mut newparam = vec![old[0]];
        let mut storage = Vec::new();
        for pick in &plan.picks {
            if let Pick::Have(h) = *pick {
                newparam.push(old[h + 1]);
                storage.push(current[h].clone());
            }
        }
        if !rebind(data, idx, &old, &newparam, &current) {
            continue;
        }
        data.get_call_specs_mut(idx).set_final_input_storage(storage);
        let refused: Vec<(Address, int4)> = plan.left_out().map(|h| current[h].clone()).collect();
        warn_refused(data, idx, &stated, &refused, closed, plan.bound);
    }
}

/// Keep the arguments `plan` puts past a variadic callee's named list only
/// where each one's place is proven, else refuse from the first one in doubt on
/// ([`crate::kuna_protoorder::NamedParams`]). The named parameters print first,
/// in storage order, and the variadic ones after them; within one register
/// file the named registers come first, and the prologue proves how many of a
/// file's registers are named where that file has a save area. An argument past
/// the list holds its place unless:
/// - a named argument lies on the stack, past every register, where an
///   argument behind the list would take its place;
/// - the call passes fewer registers of a file than the prologue proves named
///   there: a named argument the call does not pass goes in front of every
///   variadic one (`vfd(1.0, 5, 2.5)` loses the `5` its callee never reads, and
///   the `2.5` printed in its place);
/// - it is, or may be, a named parameter the list lacks (one the prologue
///   proves named, or any argument of a file it proves nothing about), ranked
///   in front of the list's last parameter or printed behind an argument of the
///   other register file, in front of which a named one belongs (jansson's
///   `jsonp_error_set` prints `(...)`, and a call's `double` printed in front of
///   its six named integers; `vfd(double d, int n, ...)` prints `(double
///   a0,...)`, and `vfd(1.0, 5, 2.5)` printed its `2.5` in `n`'s place);
/// - the call passes no argument in a register of its file ranked below it, or
///   in a stack slot below it ([`lost_below`]): the call lost an argument there;
/// - an argument in front of it was refused already, so it would take that one's
///   place.
///
/// Where a file's save area is absent, the prologue proves nothing about it,
/// and the list stands for that file as a fixed list stands for its callee: an
/// argument of the file holds its place where nothing in the call contradicts
/// it, named or variadic (`v_sum(3, a, a + 1, a + 2)` on AArch64, whose body
/// reads no float `va_arg`, so gcc saves no vector register).
///
/// A call that passes integers only has one order for them, whatever the list
/// lacks: OpenSSH's `sshlog(file, func, line, showfunc, level, suffix, fmt,
/// ...)` has a named argument on the stack and prints `(...)`, and its calls
/// keep all their arguments. Says whether it refused any.
fn close_variadic_tail(
    mut plan: Plan,
    proto: &crate::fspec::FuncProto,
    current: &[(Address, int4)],
    named: &crate::kuna_protoorder::NamedParams,
) -> (Plan, bool) {
    let in_list = |a: &Address| named.params.iter().any(|(s, _, _)| same_slot(proto, s, a));
    let lead = plan.picks.iter().take_while(|p| matches!(**p, Pick::Have(h) if in_list(&current[h].0))).count();
    // One the list states and the call lacks, which the callee never reads.
    let unread = lead < named.params.len() && plan.complete;
    if plan.picks.len() <= lead {
        return (plan, false);
    }
    let extras: Vec<usize> = plan.picks[lead..].iter().filter_map(|p| if let Pick::Have(h) = *p { Some(h) } else { None }).collect();
    let kept: Vec<(Address, int4)> =
        plan.picks.iter().filter_map(|p| if let Pick::Have(h) = *p { Some(current[h].clone()) } else { None }).collect();
    let file = |h: usize| vector_file(proto, &current[h].0, current[h].1);
    let last = named.params.iter().filter_map(|(a, _, _)| model_rank(proto, a)).max();
    let (general, vector) = (file_registers(proto, false), file_registers(proto, true));
    let count = |v: bool| if v { named.named_vector } else { named.named_general };
    let registers = |v: bool| if v { &vector } else { &general };
    // How many of a file's registers, in order from its first, the call passes.
    let passed = |v: bool| registers(v).iter().take_while(|e| kept.iter().any(|(k, n)| e.intersects(k, *n))).count();
    let missing = |v: bool| {
        count(v).is_some_and(|k| {
            let absent = |e: &&crate::fspec::ParamEntry| !kept.iter().any(|(a, n)| e.intersects(a, *n));
            let stated = |e: &crate::fspec::ParamEntry| named.params.iter().any(|(a, n, _)| e.intersects(a, *n));
            passed(v) < k as usize && !(unread && registers(v).iter().take(k as usize).copied().filter(absent).all(stated))
        })
    };
    let possibly_named = |h: usize| match file(h) {
        None => named.stack_named,
        Some(v) => {
            let index = registers(v).iter().position(|e| e.intersects(&current[h].0, 1));
            match (count(v), index) {
                (Some(k), Some(i)) => i < k as usize,
                _ => true,
            }
        }
    };
    let misplaced = |i: usize| {
        let h = extras[i];
        let (a, _) = &current[h];
        let in_front = match (model_rank(proto, a), last) {
            (Some(r), Some(l)) => r < l,
            (_, None) => false,
            (None, Some(_)) => true,
        };
        lost_below(proto, &kept, a)
            || (possibly_named(h) && (in_front || extras[..i].iter().any(|&g| file(g) != file(h))))
    };
    let proven = plan.refused.is_empty()
        && !named.stack_named
        && !missing(false)
        && !missing(true)
        && !(0..extras.len()).any(misplaced);
    if proven {
        return (plan, false);
    }
    // Every register the prologue proves named is passed, and the call lost
    // none: the list lacks a named parameter, not the call. The named registers
    // go first, in the convention's order, then the other general registers and
    // the stack, and the variadic floats last: the convention places those by
    // their own file wherever they print. A named one on the stack leaves the
    // order of the slots behind it and the floats unknown.
    if plan.refused.is_empty()
        && !named.stack_named
        && !missing(false)
        && !missing(true)
        && !extras.iter().any(|&h| lost_below(proto, &kept, &current[h].0))
    {
        let in_named = |h: usize| {
            let a = &current[h].0;
            in_list(a)
                || file(h).is_some_and(|v| registers(v).iter().take(count(v).unwrap_or(0) as usize).any(|e| e.intersects(a, 1)))
        };
        let group = |h: usize| match file(h) {
            Some(false) => 1,
            None => 2,
            Some(true) => 3,
        };
        let place = |p: &Pick| match *p {
            Pick::Have(h) => {
                let rank = model_rank(proto, &current[h].0).unwrap_or(usize::MAX);
                (if in_named(h) { 0 } else { group(h) }, rank, h)
            }
            Pick::Offered(o) => (3, usize::MAX, o),
        };
        plan.picks.sort_by_key(place);
        let names: Vec<Address> = named.params.iter().map(|(a, _, _)| a.clone()).collect();
        let have: Vec<Address> = current.iter().map(|(a, _)| a.clone()).collect();
        plan.bound = bound_run(&plan.picks, &have, &names, &[], |a, b| same_slot(proto, a, b));
        return (plan, false);
    }
    // The arguments in front of the first one whose place is in doubt keep
    // theirs: the general registers in their order, then the stack slots. A
    // vector argument has no place among them, so where the call passes one, or
    // lacks a named one, only the arguments proven named are certain, and only
    // where the prologue proves no vector register named.
    let floats = missing(true) || extras.iter().any(|&h| file(h) == Some(true));
    // A named integer reaches the stack past every general register, so a
    // prologue that saves none of them there has them all named.
    let every_general = named.named_general.map_or(named.stack_named, |k| k as usize == general.len());
    let first_slot = extras.iter().copied().find(|&h| file(h).is_none());
    let holds = |h: usize| {
        let (a, _) = &current[h];
        let index = general.iter().position(|e| e.intersects(a, 1));
        let proven_named = match (named.named_general, index) {
            (Some(k), Some(i)) => i < k as usize,
            // No save area: `va_arg` never fetches an integer register.
            (None, Some(_)) => true,
            (_, None) => named.stack_named && every_general && first_slot == Some(h),
        };
        let in_front = possibly_named(h) && matches!((model_rank(proto, a), last), (Some(r), Some(l)) if r < l);
        !lost_below(proto, &kept, a)
            && !in_front
            && (file(h) == Some(false) || (!missing(false) && (!every_general || passed(false) == general.len())))
            && (!floats || (named.named_vector == Some(0) && proven_named))
            && (!named.stack_named || every_general || proven_named)
    };
    plan.picks.truncate(lead);
    let mut open = plan.refused.is_empty();
    for h in extras {
        if file(h) == Some(true) {
            plan.refused.push(h);
            continue;
        }
        open = open && holds(h);
        if open {
            plan.picks.push(Pick::Have(h));
        } else {
            plan.refused.push(h);
        }
    }
    plan.refused.sort_unstable();
    plan.refused.dedup();
    plan.bound = plan.picks.len();
    let refused = !plan.refused.is_empty();
    (plan, refused)
}

/// The argument registers of one file of `proto`'s model, in the order the
/// convention fills them: the float and vector file for `vector`, else the
/// general one.
fn file_registers(proto: &crate::fspec::FuncProto, vector: bool) -> Vec<&crate::fspec::ParamEntry> {
    use crate::dtype::type_class::{TYPECLASS_FLOAT, TYPECLASS_GENERAL, TYPECLASS_PTR, TYPECLASS_VECTOR};
    let Some(entries) = proto.has_model().then(|| proto.model().input_opt()).flatten().map(|l| l.get_entry()) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter(|e| e.get_space().get_type() == spacetype::IPTR_PROCESSOR && !e.is_grouped())
        .filter(|e| match e.get_type() {
            TYPECLASS_FLOAT | TYPECLASS_VECTOR => vector,
            TYPECLASS_GENERAL | TYPECLASS_PTR => !vector,
            _ => false,
        })
        .collect()
}

/// The argument registers `proto`'s model assigns after `[a, a+size)` in its file.
pub(crate) fn registers_behind(proto: &crate::fspec::FuncProto, a: &Address, size: int4) -> Vec<(Address, int4)> {
    let Some(vector) = vector_file(proto, a, size) else { return Vec::new() };
    let file = file_registers(proto, vector);
    let after = file.iter().position(|e| e.intersects(a, size)).map_or(file.len(), |k| k + 1);
    file[after..].iter().map(|e| (Address::new(std::rc::Rc::clone(e.get_space()), e.get_base()), e.get_size())).collect()
}

/// The register file of the argument `[a, a+size)`: `Some(true)` for the float
/// and vector one, `Some(false)` for the general one, `None` for a stack slot.
pub(crate) fn vector_file(proto: &crate::fspec::FuncProto, a: &Address, size: int4) -> Option<bool> {
    use crate::dtype::type_class::{TYPECLASS_FLOAT, TYPECLASS_VECTOR};
    (!is_stack(a)).then(|| matches!(register_file(proto, a, size), Some(TYPECLASS_FLOAT | TYPECLASS_VECTOR)))
}

/// Does a call that passes `kept` lose an argument below `a`: a register of
/// `proto`'s model ranked below `a`'s in its file, or, for a stack slot, a slot
/// from the model's first stack argument up to `a`, that no argument of `kept`
/// passes? Arguments of one file are assigned in order, so the call passed one
/// there that its list does not hold.
fn lost_below(proto: &crate::fspec::FuncProto, kept: &[(Address, int4)], a: &Address) -> bool {
    use crate::dtype::type_class::{TYPECLASS_FLOAT, TYPECLASS_GENERAL, TYPECLASS_PTR, TYPECLASS_VECTOR};
    let Some(entries) = proto.has_model().then(|| proto.model().input_opt()).flatten().map(|l| l.get_entry()) else {
        return true;
    };
    if is_stack(a) {
        let Some(base) = entries.iter().find(|e| e.get_space().get_type() == spacetype::IPTR_SPACEBASE).map(|e| e.get_base()) else {
            return true;
        };
        let mut slots: Vec<(u64, u64)> = kept
            .iter()
            .filter(|(k, _)| is_stack(k) && k.get_offset() <= a.get_offset())
            .map(|(k, n)| (k.get_offset(), (*n).max(1) as u64))
            .collect();
        slots.sort_unstable();
        let mut next = base;
        for (off, size) in slots {
            // Each stack argument starts at the next eight-byte boundary.
            if off > next.saturating_add(7) / 8 * 8 {
                return true;
            }
            next = next.max(off.saturating_add(size));
        }
        return false;
    }
    let Some(rank) = entries.iter().position(|e| e.intersects(a, 1)) else { return true };
    let group = |t| match t {
        TYPECLASS_FLOAT | TYPECLASS_VECTOR => Some(true),
        TYPECLASS_GENERAL | TYPECLASS_PTR => Some(false),
        _ => None,
    };
    let Some(mine) = group(entries[rank].get_type()) else { return false };
    entries[..rank].iter().any(|e| {
        e.get_space().get_type() == spacetype::IPTR_PROCESSOR
            && !e.is_grouped()
            && group(e.get_type()) == Some(mine)
            && !kept.iter().any(|(k, n)| e.intersects(k, *n))
    })
}

/// The plan every call to a callee with a fixed stated list `inputs` is bound
/// by, whichever path binds it ([`extend_one`] with the forwarded registers
/// `offered`, [`bind_to_statement`] with none): [`bound_plan`] in the model's
/// fill order, an insertion only where the model places the kept list as
/// stated ([`placed_as_stated`]), and a trailing argument dropped only where the
/// callee provably never reads it ([`callee_never_reads`]).
fn fixed_plan(
    data: &Funcdata,
    idx: int4,
    current: &[(Address, int4)],
    inputs: &[(Address, int4, std::rc::Rc<crate::dtype::Datatype>)],
    offered: &[Address],
) -> Option<Plan> {
    let fc = data.get_call_specs(idx);
    let proto = fc.proto();
    let stated: Vec<(Address, int4)> = inputs.iter().map(|(a, n, _)| (a.clone(), *n)).collect();
    let types = data.kuna_protoorder_types(fc.get_entry_address());
    let strict = !types.is_some_and(|t| t.arity_sound);
    let spills = data.kuna_passthrough_stub_jump() != Some(fc.get_op()) && types.is_some_and(|t| spills_registers(proto, t));
    let saved = |a: &Address| spills && types.is_some_and(|t| t.spilled.iter().any(|s| same_slot(proto, s, a)));
    // An input no op has written or read yet only fills the gap in front of an
    // argument the call does pass, and reading its register this late starts the
    // function over.
    let op = fc.get_op();
    let filler = |h: usize| {
        let vn = data.obank().get(op).and_then(|o| o.get_in(h as int4 + 1)).and_then(|v| data.vbank().get(v));
        vn.is_some_and(|v| !v.is_written() && !v.is_input() && !v.is_constant())
    };
    // Position alone makes a register an argument on some conventions.
    let positional = |a: &Address, n: int4| {
        crate::p4_calls::kuna_pointerslots::is_slot(proto, a, n) || crate::p4_calls::kuna_sharedslots::is_slot(proto, a, n)
    };
    let never = |h: usize| {
        let (at, size) = &current[h];
        if positional(at, *size) {
            return false;
        }
        filler(h)
            || callee_never_reads(data, fc, at, *size)
            // `x8` holds no argument, and the finished callee writes no result
            // through it, nor leaves it for a callee of its own that does.
            || (hidden_return_slot(fc, at, *size)
                && types.and_then(|t| t.live.as_ref()).is_some_and(|l| !crate::kuna_entryreads::overlaps(l, at, *size))
                && !data.kuna_callee_forward(fc.get_entry_address()).is_some_and(|f| f.reaches_read(at, *size)))
    };
    // A call that sets no argument itself loses none by ending at a register the
    // body shows it uses, if only to store it.
    let only_forwards = (0..current.len()).all(|h| {
        let vn = data.obank().get(op).and_then(|o| o.get_in(h as int4 + 1));
        vn.is_some_and(|v| carries_own_value(data, op, v, &current[h].0, current[h].1))
    });
    let read = |k: usize| {
        use crate::kuna_entryreads::{body_reads, body_uses};
        let (at, size) = &stated[k];
        if positional(at, *size) {
            return true;
        }
        let entry = fc.get_entry_address();
        // AArch64 `x8` is no argument register, so a call that shows none in it
        // still places every argument it passes.
        !saved(at) && !hidden_return_slot(fc, at, *size) && (body_reads(data, entry, at, *size, strict) || (only_forwards && body_uses(data, entry, at, *size)))
    };
    let plan = bound_plan(
        current,
        &stated,
        offered,
        false,
        |a| model_rank(proto, a),
        |kept| placed_as_stated(data, proto, inputs, kept),
        |h| {
            let (at, size) = &current[h];
            // AArch64 `x8` carries no argument, only where a result goes.
            (hidden_return_slot(fc, at, *size) || leftover_register(data, fc.get_op(), h, &current[h]))
                && callee_never_reads(data, fc, at, *size)
        },
        read,
        never,
    )?;
    let have: Vec<Address> = current.iter().map(|(a, _)| a.clone()).collect();
    let names: Vec<Address> = stated.iter().map(|(a, _)| a.clone()).collect();
    if !strict {
        return Some(plan);
    }
    // The callee prints no parameter for an argument its list does not name, so
    // that goes last, a float behind the others as a variadic one.
    let behind = |h: usize| match vector_file(proto, &have[h], current[h].1) {
        _ if names.iter().any(|s| same_slot(proto, s, &have[h])) => 0,
        Some(true) => 2,
        _ => 1,
    };
    if only_forwards && body_proves(data, fc.get_entry_address(), inputs) {
        return Some(plan);
    }
    let same = |a: &Address, b: &Address| same_slot(proto, a, b);
    // A register the callee only saves is no parameter for sure, so none is
    // handed on.
    let offered: Vec<Address> = offered.iter().filter(|a| !saved(a)).cloned().collect();
    let offered = offered.as_slice();
    if plan.complete
        && !(offered.is_empty() && plan.picks.iter().any(|p| matches!(p, Pick::Offered(_))))
        && !refuses_stated(proto, &plan, &have, &names)
    {
        return Some(plan);
    }
    Some(unproven_plan(&have, &names, offered, same, |a| model_rank(proto, a), read, never, behind))
}

/// Does the body of the callee at `entry` use every register its recovered list
/// `inputs` names ([`crate::kuna_entryreads::body_uses`])? The list is then
/// proven, whether or not it is an arity claim by itself.
fn body_proves(data: &Funcdata, entry: &Address, inputs: &[(Address, int4, std::rc::Rc<crate::dtype::Datatype>)]) -> bool {
    inputs.iter().all(|(a, n, _)| crate::kuna_entryreads::body_uses(data, entry, a, *n))
}

/// Does the value of the input `input` end only in `data`'s own frame, where no
/// op reads it back by name?
fn only_spilled(data: &Funcdata, input: VarnodeId) -> bool {
    let mut seen = vec![input];
    let mut spilled = false;
    let mut k = 0;
    while let Some(&v) = seen.get(k) {
        k += 1;
        let Some(vn) = data.vbank().get(v) else { return false };
        for op in vn.descend_iter() {
            let Some(o) = data.obank().get(op) else { return false };
            let in_frame = o.get_out().and_then(|w| data.vbank().get(w)).is_some_and(|n| is_stack(n.get_addr()));
            let moves = match o.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_CAST => true,
                // A call or a join merges what the frame slot holds.
                OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL => in_frame,
                // A register left in place for a callee that never reads it.
                OpCode::CPUI_CALL if v == input => {
                    let Some(fc) = data.get_call_specs_index(op).map(|i| data.get_call_specs(i)) else { return false };
                    if !is_register(vn.get_addr()) || !callee_never_reads(data, fc, vn.get_addr(), vn.get_size()) {
                        return false;
                    }
                    continue;
                }
                _ => false,
            };
            let Some(out) = o.get_out().filter(|_| moves && seen.len() < 256) else { return false };
            spilled |= in_frame;
            if !seen.contains(&out) {
                seen.push(out);
            }
        }
    }
    spilled
}

/// The registers of the stated parameters `storage` whose value the finished
/// function `data` uses only to copy it into its own frame. In the frame of a
/// variadic function `va_arg` reads them back through a pointer; a fixed
/// parameter `-O0` spills is read back by name, so the copy is gone.
pub fn spilled_inputs(data: &Funcdata, storage: &[(Address, int4)]) -> Vec<Address> {
    let inputs: Vec<(VarnodeId, Address, int4)> = data
        .vbank()
        .iter_def_flag(crate::varnode::varnode_flags::input)
        .filter_map(|v| data.vbank().get(v).map(|n| (v, n.get_addr().clone(), n.get_size())))
        .collect();
    storage
        .iter()
        .filter(|(a, n)| {
            let mut held = inputs
                .iter()
                .filter(|(_, b, m)| is_register(a) && (within(a, *n, b, *m) || within(b, *m, a, *n)))
                .peekable();
            held.peek().is_some() && held.all(|(v, _, _)| only_spilled(data, *v))
        })
        .map(|(a, _)| a.clone())
        .collect()
}

/// May the list `types` be a variadic function's register save area
/// ([`states_save_area`])? Which of its registers are parameters is then
/// unknown.
pub(crate) fn spills_registers(proto: &crate::fspec::FuncProto, types: &crate::kuna_protoorder::RecoveredTypes) -> bool {
    !types.arity_sound && states_save_area(proto, types.inputs.iter().map(|(a, n, _)| (a, *n)), &types.spilled)
}

/// Do the parameters `stated` fill the general argument registers or the vector
/// ones, with the last of the file among the `spilled` ([`spilled_inputs`])? A
/// variadic function's prologue spills every unnamed register, the floats behind
/// `al` on x86-64. A function whose parameters fill the file, as four do on ARM,
/// reads the last of them.
pub(crate) fn states_save_area<'a>(
    proto: &crate::fspec::FuncProto,
    stated: impl Iterator<Item = (&'a Address, int4)> + Clone,
    spilled: &[Address],
) -> bool {
    [false, true].iter().any(|&vector| {
        let file = file_registers(proto, vector);
        file.iter().all(|e| stated.clone().any(|(a, n)| e.intersects(a, n)))
            && file.last().is_some_and(|e| spilled.iter().any(|a| e.intersects(a, 1)))
    })
}

/// The plan for a call that lacks a register its callee's list states, where
/// the list is no sound claim of arity: the statement is in doubt as much as
/// the call. The call keeps its own arguments in its own order, less those the
/// callee provably `never` reads, with the `offered` registers its body does
/// `read` in their places in the convention's order, and then those `behind`
/// ranks above 0, by that rank.
fn unproven_plan(
    have: &[Address],
    stated: &[Address],
    offered: &[Address],
    same: impl Fn(&Address, &Address) -> bool,
    rank: impl Fn(&Address) -> Option<usize>,
    read: impl Fn(usize) -> bool,
    never: impl Fn(usize) -> bool,
    behind: impl Fn(usize) -> u8,
) -> Plan {
    let at = |p: &Pick| match *p {
        Pick::Have(h) => have[h].clone(),
        Pick::Offered(o) => offered[o].clone(),
    };
    let taken = |a: &Address| (0..stated.len()).any(|k| same(&stated[k], a) && read(k));
    let named = |a: &Address| stated.iter().any(|s| same(s, a));
    let (refused, kept): (Vec<usize>, Vec<usize>) = (0..have.len()).partition(|&h| !named(&have[h]) && never(h));
    let mut picks: Vec<Pick> = kept.iter().copied().filter(|&h| behind(h) == 0).map(Pick::Have).collect();
    for (o, a) in offered.iter().enumerate() {
        if !taken(a) || have.iter().any(|h| same(h, a)) {
            continue;
        }
        let later = |p: &Pick| matches!((rank(&at(p)), rank(a)), (Some(x), Some(y)) if x > y) || is_stack(&at(p));
        let slot = picks.iter().position(later);
        picks.insert(slot.unwrap_or(picks.len()), Pick::Offered(o));
    }
    let mut last: Vec<usize> = kept.into_iter().filter(|&h| behind(h) > 0).collect();
    last.sort_by_key(|&h| behind(h));
    picks.extend(last.into_iter().map(Pick::Have));
    let bound = bound_run(&picks, have, stated, offered, same);
    Plan { picks, refused, dropped: Vec::new(), complete: false, bound }
}

/// How many of `picks`, from the first, stand where `stated` has them, or past
/// the whole of it.
fn bound_run(
    picks: &[Pick],
    have: &[Address],
    stated: &[Address],
    offered: &[Address],
    same: impl Fn(&Address, &Address) -> bool,
) -> usize {
    let at = |p: &Pick| match *p {
        Pick::Have(h) => &have[h],
        Pick::Offered(o) => &offered[o],
    };
    let run = picks.iter().zip(stated).take_while(|(p, s)| same(at(p), s)).count();
    if run == stated.len() {
        picks.len()
    } else {
        run
    }
}

/// Does the call `op`'s argument register `at` only happen to hold the value of
/// its argument `h`, which the callee never reads?
///
/// It does where something past the call reads the register: gcc's IPA-RA knows
/// the callee leaves it alone, and set `rdi` and `esi` for the next call before
/// calling `fscale(float)`. So does the second result of an instruction run for
/// its first, the remainder `idiv` leaves in `rdx`, and so does a register the
/// function neither writes nor reads and hands to no callee that reads it: no
/// code names it, and passing it on would give the function a parameter too.
/// Any other value is the caller's argument as far as the caller shows: bash's
/// `hash_remove(name, functions, 0)` passes a `0` it ignores, and u-boot's
/// `ubifs_debugging_init(c)` its `c`, and both calls keep it.
fn leftover_register(data: &Funcdata, op: OpId, h: usize, at: &(Address, int4)) -> bool {
    const MAX_VALUES: usize = 64;
    let Some(call) = data.obank().get(op) else { return false };
    let Some(vn) = call.get_in(h as int4 + 1) else { return false };
    let Some(v) = data.vbank().get(vn) else { return false };
    let moves = |c: OpCode| matches!(c, OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL);
    // The register's own value, which nothing in the function reads or writes.
    // Another call it reaches the same way is no reader, nor is one whose own
    // list is still open.
    if !v.is_written() && v.get_addr() == &at.0 {
        let ignored = |d: OpId| {
            data.get_call_specs_index(d).map(|i| data.get_call_specs(i)).is_some_and(|other| {
                other.is_input_active() || callee_never_reads(data, other, &at.0, at.1)
            })
        };
        let uses = |d: OpId| d != op && data.obank().get(d).is_some_and(|o| !moves(o.code())) && !ignored(d);
        if !register_touch(data, &at.0, at.1, |v| v.get_def().is_some_and(uses) || v.descend_iter().any(uses)) {
            return true;
        }
    }
    let def = v.get_def();
    if def.and_then(|d| data.obank().get(d)).is_some_and(|d| second_result(data, call.get_addr(), d)) {
        return true;
    }
    let carries = |o: &crate::op::PcodeOp| {
        o.code() == OpCode::CPUI_INDIRECT
            && !o.is_indirect_creation()
            && o.get_out().and_then(|v| data.vbank().get(v)).is_some_and(|v| v.intersects_range(&at.0, at.1))
    };
    let mut values: Vec<VarnodeId> = data
        .obank()
        .iter_at(call.get_addr())
        .filter_map(|(_, id)| data.obank().get(id))
        .filter(|o| carries(o))
        .filter_map(|o| o.get_out())
        .collect();
    // Past other calls and merges that leave the register alone.
    let mut next = 0;
    while next < values.len() && values.len() <= MAX_VALUES {
        for o in data.descend_snapshot(values[next]).into_iter().filter_map(|d| data.obank().get(d)) {
            if !moves(o.code()) {
                return true;
            }
            values.extend(o.get_out().filter(|v| !values.contains(v)));
        }
        next += 1;
    }
    false
}

/// Is the output of `def` one result of an instruction that computes two: a
/// quotient beside its remainder, or the high half of a widened product?
fn second_result<'a>(data: &'a Funcdata, call: &Address, mut def: &'a crate::op::PcodeOp) -> bool {
    use OpCode::{CPUI_INT_DIV, CPUI_INT_MULT, CPUI_INT_REM, CPUI_INT_SDIV, CPUI_INT_SREM};
    let divides = |c: OpCode| matches!(c, CPUI_INT_DIV | CPUI_INT_REM | CPUI_INT_SDIV | CPUI_INT_SREM);
    let mut at = def.get_addr().clone();
    let mut high = false;
    // The masks are what a zero extension of a part turns into.
    while matches!(def.code(), OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_AND | OpCode::CPUI_SUBPIECE) {
        high |= def.code() == OpCode::CPUI_SUBPIECE
            && def.get_in(1).and_then(|v| data.vbank().get(v)).is_some_and(|v| v.get_offset() != 0);
        let from = def.get_in(0).and_then(|v| data.vbank().get(v)).and_then(|v| v.get_def());
        // Heritage cuts the register the call reads at the call itself.
        match from.and_then(|d| data.obank().get(d)).filter(|o| *o.get_addr() == at || at == *call) {
            Some(o) => {
                def = o;
                at = o.get_addr().clone();
            }
            None => return false,
        }
    }
    (high && def.code() == CPUI_INT_MULT)
        || (divides(def.code())
            && data
                .obank()
                .iter_at(&at)
                .filter_map(|(_, id)| data.obank().get(id))
                .any(|o| divides(o.code()) && o.code() != def.code()))
}

/// Does `plan` refuse one of the call's arguments `have` that `stated` names?
/// It does so only for a stated parameter in front of it that the call does not
/// pass, which is evidence against the statement as much as against the call:
/// a list that is no sound claim of arity
/// ([`crate::kuna_protoorder::RecoveredTypes::arity_sound`]) may hold a
/// parameter the callee does not have. clang's AArch64 prologue of a variadic
/// function stores `q0`, which jansson's `error_set` recovered as its first
/// parameter, and `error_set(error, lex, code, msg)` lost all four arguments to
/// it. Such a list orders a call's arguments, but does not remove one it names.
fn refuses_stated(proto: &crate::fspec::FuncProto, plan: &Plan, have: &[Address], stated: &[Address]) -> bool {
    plan.refused.iter().any(|&h| stated.iter().any(|s| same_slot(proto, s, &have[h])))
}

/// [`positional_plan`] for a settled list `current` that may end in stack
/// arguments; `None` for any other storage, which position says nothing about.
///
/// The registers are planned against the stated list's leading registers. A
/// stack argument is kept where every stated register is kept, the call passes
/// each stated stack parameter in front of it, and it holds part of a stated
/// one or lies past the whole stated list; the others are refused. The bytes
/// decide, not the count: a 32-bit callee may state a `double` as two words
/// that its caller passes as one, or the other way, and the list is then in
/// the stated order with nothing lost. A register past the stated registers is
/// refused where a stated stack parameter follows them, since it would bind to
/// that one. Nothing is dropped from such a list.
fn bound_plan(
    current: &[(Address, int4)],
    stated: &[(Address, int4)],
    offered: &[Address],
    open: bool,
    rank: impl Fn(&Address) -> Option<usize>,
    placed: impl Fn(&[usize]) -> bool,
    unread: impl Fn(usize) -> bool,
    read: impl Fn(usize) -> bool,
    never: impl Fn(usize) -> bool,
) -> Option<Plan> {
    let have: Vec<Address> = current.iter().map(|(a, _)| a.clone()).collect();
    let regs = have.iter().take_while(|a| is_register(a)).count();
    if regs == have.len() {
        let stated: Vec<Address> = stated.iter().map(|(a, _)| a.clone()).collect();
        return Some(positional_plan(&have, &stated, offered, open, rank, placed, unread, read, never));
    }
    if !have[regs..].iter().all(is_stack) {
        return None;
    }
    let lead = stated.iter().take_while(|(a, _)| is_register(a)).count();
    let stated_regs: Vec<Address> = stated[..lead].iter().map(|(a, _)| a.clone()).collect();
    let slot = |h: usize| stated_regs.iter().any(|s| *s == have[h] || rank(s).is_some_and(|r| rank(&have[h]) == Some(r)));
    let takes: Vec<bool> = (0..regs).map(|h| slot(h) || !never(h)).collect();
    let last = (0..regs).filter(|&h| slot(h)).filter_map(|h| rank(&have[h])).max();
    let late = |h: usize| !slot(h) && (stated.len() > lead || rank(&have[h]).zip(last).is_some_and(|(r, l)| r < l));
    let late: Vec<bool> = (0..regs).map(late).collect();
    let plan = positional_plan(&have[..regs], &stated_regs, offered, open, &rank, placed, |_| false, read, never);
    let mut plan = place_stack_tail(plan, current, regs, &stated[lead..], &takes);
    // An argument the list does not name goes behind the stack slots too.
    let behind = |p: &Pick| matches!(*p, Pick::Have(h) if h < regs && late[h]);
    let moved = plan.picks.iter().filter(|p| behind(p)).count();
    if moved > 0 && !open {
        plan.picks.sort_by_key(behind);
        plan.bound = plan.bound.min(plan.picks.len() - moved);
    }
    Some(plan)
}

/// Append the stack arguments `current[regs..]` to `plan`, the plan of the
/// registers in front of them against the stated list's leading registers,
/// which `tail`, the rest of the stated list, follows (see [`bound_plan`]).
/// `takes` says which registers the callee states, or may read all the same.
fn place_stack_tail(mut plan: Plan, current: &[(Address, int4)], regs: usize, tail: &[(Address, int4)], takes: &[bool]) -> Plan {
    let complete = plan.complete;
    if complete && !tail.is_empty() {
        let untaken = |p: &Pick| matches!(*p, Pick::Have(h) if !takes[h]);
        plan.refused.extend(plan.picks.iter().filter_map(|p| match *p {
            Pick::Have(h) if untaken(p) => Some(h),
            _ => None,
        }));
        plan.picks.retain(|p| !untaken(p));
        plan.bound = plan.bound.min(plan.picks.len());
    }
    let whole = plan.bound == plan.picks.len();
    let args = &current[regs..];
    let holds = |(a, n): &(Address, int4), (s, m): &(Address, int4)| same_stack_slot(a, *n, s, *m);
    let passed = if complete { tail.iter().take_while(|t| args.iter().any(|a| holds(a, t))).count() } else { 0 };
    let past = |(a, _): &(Address, int4)| tail.last().is_none_or(|(s, m)| a.get_offset() >= s.get_offset().saturating_add((*m).max(0) as u64));
    for (k, arg) in args.iter().enumerate() {
        let bound = complete && (tail[..passed].iter().any(|t| holds(arg, t)) || (passed == tail.len() && past(arg)));
        if bound {
            plan.picks.push(Pick::Have(regs + k));
        } else {
            plan.refused.push(regs + k);
        }
    }
    if whole {
        plan.bound = plan.picks.len();
    }
    plan.refused.sort_unstable();
    plan
}

/// Are `[a, a+n)` and `[b, b+m)` the same stack slot: both in the stack space,
/// overlapping? A callee states a narrower parameter in a call's wider slot
/// (libtiff `TIFFWriteDirectoryTagData`'s `uint32` at `stack:8`, which its
/// callers pass as eight bytes).
fn same_stack_slot(a: &Address, n: int4, b: &Address, m: int4) -> bool {
    let index = |x: &Address| x.get_space().filter(|s| s.get_type() == spacetype::IPTR_SPACEBASE).map(|s| s.get_index());
    index(a).is_some()
        && index(a) == index(b)
        && a.get_offset() < b.get_offset().saturating_add(m.max(0) as u64)
        && b.get_offset() < a.get_offset().saturating_add(n.max(0) as u64)
}

/// Is `addr` in the stack space?
fn is_stack(addr: &Address) -> bool {
    addr.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE)
}

/// Replace the inputs `old` of call `idx`'s op, whose storage is `current`,
/// with `inputs`, all or nothing ([`rebind_op`]). Both binding paths rewrite a
/// call through it.
fn rebind(data: &mut Funcdata, idx: int4, old: &[VarnodeId], inputs: &[VarnodeId], current: &[(Address, int4)]) -> bool {
    let op = data.get_call_specs(idx).get_op();
    let callee = data.get_call_specs(idx).get_name().to_string();
    rebind_op(data, op, &callee, old, inputs, current)
}

/// [`rebind`] for the call op `op` to `callee`. Where relinking fails part way,
/// the op gets `old` back, a warning at the call says its arguments are not
/// bound, and the call is recorded with every old input refused
/// ([`Funcdata::kuna_note_unbound_call`]): the binding found that list wrong,
/// so a host takes none of the op's inputs as bound. The binding's decisions
/// are made before any input changes, so no valid list reaches the failure.
fn rebind_op(
    data: &mut Funcdata,
    op: OpId,
    callee: &str,
    old: &[VarnodeId],
    inputs: &[VarnodeId],
    current: &[(Address, int4)],
) -> bool {
    let Err(why) = set_inputs_or_restore(data, op, old, inputs) else { return true };
    if let Some(at) = data.obank().get(op).map(|o| o.get_addr().clone()) {
        data.warning(&format!("arguments not bound to {callee}'s recovered parameters: {why}"), &at);
    }
    data.kuna_note_unbound_call(op);
    data.kuna_note_bound_arguments(op, 0);
    for (a, size) in current {
        let name = storage_name(data, a, *size);
        data.kuna_note_refused_argument(op, a.clone(), *size, name);
    }
    false
}

/// The name a warning gives the argument storage `[a, a+size)`: a stack slot by
/// its offset, a register by the processor spec's name, else its offset.
fn storage_name(data: &Funcdata, a: &Address, size: int4) -> String {
    use crate::database::DatabaseArch;
    if is_stack(a) {
        return format!("stack slot {:#x}", a.get_offset());
    }
    a.get_space()
        .map(|sp| data.get_arch().translate().get_register_name(sp, a.get_offset(), size))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("{:#x}", a.get_offset()))
}

/// [`Funcdata::op_set_all_input`] that puts the op's inputs `old` back when it
/// fails part way, as the error.
fn set_inputs_or_restore(data: &mut Funcdata, op: OpId, old: &[VarnodeId], inputs: &[VarnodeId]) -> Result<(), String> {
    let Err(e) = data.op_set_all_input(op, inputs) else { return Ok(()) };
    match data.op_set_all_input(op, old) {
        Ok(()) => Err(e.to_string()),
        Err(again) => Err(format!("{e}, and its old inputs did not relink either: {again}")),
    }
}

/// Is every parameter of a stated list in one register or one stack slot, so a
/// call's argument in the same storage is the same parameter? A parameter
/// joined from several registers (a 16-byte struct in `rdi:rsi`) is passed as
/// pieces a call's list holds one by one, and position says nothing there.
fn binds_by_storage(inputs: &[(Address, int4, std::rc::Rc<crate::dtype::Datatype>)]) -> bool {
    inputs.iter().all(|(a, _, _)| a.get_space().is_some_and(|s| s.get_type() != spacetype::IPTR_JOIN))
}

/// The parameter in the low bytes of the general register `[addr, addr+size)`
/// that the callee of `fc` states, in a list that is a sound claim of arity,
/// and its body reads. For a constant `vn` it is enough that the finished
/// callee uses the register, where its first act may be to store it in its own
/// frame: a leftover is rarely a constant.
///
/// What the caller holds there is then the argument, whatever else it does with
/// the value: sqlite's `sqlite3ExprListDup(db, p, 0)` takes the zero of a
/// register the caller also stores, and a trial whose value has another use is
/// scored inactive. The call takes it as it takes a forwarded register, where
/// the list has it.
fn read_general(
    data: &Funcdata,
    fc: &FuncCallSpecs,
    addr: &Address,
    size: int4,
    vn: VarnodeId,
) -> Option<(Address, int4)> {
    let entry = fc.get_entry_address();
    if entry.is_invalid()
        || entry == data.get_address()
        || fc.is_input_locked()
        || fc.is_dotdotdot()
        || !general_purpose(fc.proto(), addr, size)
    {
        return None;
    }
    let types = data.kuna_binding_statement(entry).filter(|t| t.arity_sound)?;
    let (at, width) = types.inputs.iter().map(|(a, n, _)| (a, *n)).find(|(a, n)| in_low_bytes(a, *n, addr, size))?;
    let named = !types.vararg_tail.contains(at) && !types.spilled.contains(at);
    let set = |v: VarnodeId| data.vbank().get(v).is_some_and(|n| n.is_constant());
    let copied = || {
        let def = data.vbank().get(vn).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d));
        def.filter(|o| o.code() == OpCode::CPUI_COPY).and_then(|o| o.get_in(0)).is_some_and(set)
    };
    let uses = || {
        types.live.as_ref().is_some_and(|l| crate::kuna_entryreads::overlaps(l, at, width)) && (set(vn) || copied())
    };
    let read = named && (crate::kuna_entryreads::body_reads(data, entry, at, width, true) || uses());
    read.then(|| (at.clone(), width))
}

/// Is the parameter `[at, at+width)` the low bytes of the register `[addr,
/// addr+size)`: Windows x64 `edx` of the `rdx` a call sets?
fn in_low_bytes(at: &Address, width: int4, addr: &Address, size: int4) -> bool {
    let big_endian = addr.get_space().is_some_and(|s| s.is_big_endian());
    let above = if big_endian { (size - width) as i64 } else { 0 };
    width > 0 && width <= size && *at == addr + above
}

/// Is trial `i` of the call `idx` a float register that the callee's
/// `protoorder` statement names and its body reads?
///
/// The callee's read settles the question whatever the caller does with the
/// value. A float register is read even where the caller's flow holds no value
/// it knows (`realistic` is false): a whole `xmm0` handed on whose low half the
/// callee states, or the second float of a struct an earlier call returned.
/// Without it every later float leaves the list, and every integer after them
/// binds to the wrong parameter. A list that is no sound claim of arity does
/// not turn what an earlier call left in a register into an argument.
fn read_by_statement(data: &Funcdata, idx: int4, i: int4, realistic: bool) -> bool {
    use crate::dtype::type_class::TYPECLASS_FLOAT;
    let fc = data.get_call_specs(idx);
    let t = fc.active_input().get_trial(i);
    let (addr, size) = (t.get_address(), t.get_size());
    let entry = fc.get_entry_address();
    if entry.is_invalid()
        || entry == data.get_address()
        || !is_register(addr)
        || fc.is_input_locked()
        || fc.is_dotdotdot()
        || !fc.proto().has_model()
    {
        return false;
    }
    let names = |list: &[(Address, int4, std::rc::Rc<crate::dtype::Datatype>)]| {
        list.iter().any(|(a, n, ty)| {
            a == addr && size <= *n && !crate::kuna_armfloatargs::partial_float(data, *n, ty, size)
        })
    };
    let Some(types) = data.kuna_binding_statement(entry) else {
        // A variadic callee's named float.
        return vector_file(fc.proto(), addr, size) == Some(true)
            && !left_by_call(data, fc.get_op(), t.get_slot())
            && data.kuna_protoorder_variadic(entry).is_some_and(|n| names(&n.params))
            && crate::kuna_entryreads::body_reads(data, entry, addr, size, false);
    };
    if !names(&types.inputs) || types.vararg_tail.iter().any(|a| a == addr) || spills_registers(fc.proto(), types) {
        return false;
    }
    let float = fc.proto().model().input().get_entry().iter().any(|e| {
        e.get_type() == TYPECLASS_FLOAT && e.justified_contain(addr, size) == 0
    });
    if !types.arity_sound && left_by_call(data, fc.get_op(), t.get_slot()) {
        return false;
    }
    let strict = !types.arity_sound || !realistic;
    float && crate::kuna_entryreads::body_reads(data, entry, addr, size, strict)
}

/// May input `slot` of the call `op` be only what an earlier call left in its
/// register, whole or a part of it, or, where paths join in front of the call,
/// what the function was entered with?
fn left_by_call(data: &Funcdata, op: OpId, slot: int4) -> bool {
    let Some(arg) = data.obank().get(op).and_then(|o| o.get_in(slot)) else { return false };
    let mut seen = vec![arg];
    let mut joined = false;
    let mut k = 0;
    while let Some(&v) = seen.get(k) {
        k += 1;
        let Some(vn) = data.vbank().get(v) else { return false };
        let Some(def) = vn.get_def().and_then(|d| data.obank().get(d)) else {
            if joined && vn.is_input() {
                return true;
            }
            continue;
        };
        let from = match def.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE => 0..1,
            OpCode::CPUI_MULTIEQUAL => {
                joined = true;
                0..def.num_input()
            }
            // One more register of the struct that call returned is its result.
            OpCode::CPUI_INDIRECT if def.is_indirect_creation() => {
                let call = def.get_in(1).and_then(|i| data.vbank().get(i));
                let call = call.map(|i| OpId::from(slotmap::KeyData::from_ffi(i.get_offset())));
                if call.is_some_and(|c| data.kuna_returns_member(c, vn.get_addr(), vn.get_size())) {
                    continue;
                }
                return true;
            }
            OpCode::CPUI_INDIRECT if joined => 0..1,
            _ => continue,
        };
        for u in from.filter_map(|i| def.get_in(i)) {
            if !seen.contains(&u) && seen.len() < 64 {
                seen.push(u);
            }
        }
    }
    false
}

/// Is trial `i` of the call `idx` a float argument slot that the callee's
/// `protoorder` statement names and its body reads, in a register that holds a
/// realistic value at the call ([`stated_width`],
/// [`crate::kuna_entryreads::callee_takes`])?
///
/// Trial scoring takes such a register as an argument only where the call is
/// the value's one use (`onlyOpUse`). A float slot is its own resource
/// section, so a float trial scored inactive is never brought in by the
/// integer arguments after it, and the stated list then binds those to the
/// slot in front of them. jansson `pack` loads a `double` into `rbp`, calls
/// `json_real`, then `movq %rbp,%xmm0` for `json_real_set(json, value)`; the
/// callee leaves `xmm0` alone, so the value merges on past the call into the
/// loop and the scoring left `xmm0` out, refusing the `json_t *`. The callee's
/// body reads the register at its entry, so whatever the register holds there
/// is its argument, whatever else the value does: gcc's IPA-RA also sets `d0`
/// before calls it knows leave it alone (`i_mixed(g_buf, 1, 1.0, 2)`), and the
/// call passes the `d0` it reaches with, unknown as it is.
pub(crate) fn stated_taken(data: &Funcdata, idx: int4, i: int4, realistic: bool) -> bool {
    if !data.get_arch().pass_through {
        return false;
    }
    if read_by_statement(data, idx, i, realistic) {
        return true;
    }
    if !realistic {
        return false;
    }
    let fc = data.get_call_specs(idx);
    let t = fc.active_input().get_trial(i);
    let (addr, size) = (t.get_address(), t.get_size());
    let entry = fc.get_entry_address();
    !entry.is_invalid()
        && !data.kuna_protoorder_types(entry).is_some_and(|s| spills_registers(fc.proto(), s))
        && fc.proto().has_model()
        && fc.proto().model().input().get_entry().iter().any(|e| {
            e.get_type() == crate::dtype::type_class::TYPECLASS_FLOAT && e.justified_contain(addr, size) == 0
        })
        && stated_width(data, fc, addr, size).is_some()
        && crate::kuna_entryreads::callee_takes(data, entry, addr, size, false)
}

/// Can the body a call reaches be another object's at run time? It can where
/// the call goes through the dynamic linker: it was built past a PLT stub, or
/// it is an indirect transfer the decompile turned direct (a GOT slot's `call
/// *f@GOTPCREL(%rip)`, AArch64's `adrp; ldr; blr`), to a shared library's
/// function exported with default visibility
/// ([`kuna_sleigh::loadimage::LoadImage::is_interposable_function`]).
///
/// A direct branch's target is fixed when the image is linked, and a linker
/// branches straight to a symbol another object can interpose only through a
/// PLT entry: a direct branch to the definition (`-Bsymbolic-functions`, as
/// Ubuntu links libjansson; gcc's `-fno-semantic-interposition` alias; a
/// protected or hidden symbol) always runs that body.
pub(crate) fn interposable(data: &Funcdata, call: &FuncCallSpecs) -> bool {
    if call.plt_stub().is_some() {
        return true;
    }
    call.through_slot()
        && data.get_arch().loader.as_ref().is_some_and(|l| {
            l.try_borrow().is_ok_and(|l| l.is_interposable_function(call.get_entry_address()))
        })
}

/// Does the callee of `call` provably never read `[addr, addr+size)`: its
/// complete entry walk sees every path write it first or return with it
/// untouched, or hand it unwritten only to direct calls that do not read it
/// either?
///
/// The walk ends each path at the body's first call, and a register still
/// unwritten there is handed to that call's target: musl's `__copy_tls` reaches
/// `memcpy` with the caller's `x8`, and its `vsnprintf` reaches `vfprintf` so.
/// What a target does with it is asked of the target's body in turn, through
/// its own calls, by the forward summary `argclobber` reads
/// ([`crate::kuna_calleedeadarg::ForwardTransfer::transfer_free`]): a bounded
/// walk over bodies in which a recursive component, an import, an indirect
/// transfer or a body the run did not decompile is a hole. A target with a
/// source declaration answers by its declaration, and the callee's own
/// recovered list then names what that hands on, so it must name none of it.
///
/// Only for the body that runs: a shared library's function exported with
/// default visibility is the body a call through the dynamic linker reaches
/// only until another object interposes the symbol, and the body that wins
/// then may read the register, so nothing is proven there. That covers a call
/// built past its PLT stub, and one through its GOT slot (`-fno-plt`'s `call
/// *f@GOTPCREL(%rip)`, AArch64's `adrp; ldr; blr`); a direct branch to the
/// definition runs it ([`interposable`]).
pub(crate) fn callee_never_reads(data: &Funcdata, call: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let entry = call.get_entry_address();
    if interposable(data, call) || data.kuna_protoorder_types(entry).is_some_and(|s| s.cut_short) {
        return false;
    }
    let Some(dead) = data.kuna_callee_entry_dead(entry).filter(|d| d.answers()) else { return false };
    if dead.never_takes(addr, size) {
        return true;
    }
    let names = |s: &crate::kuna_protoorder::RecoveredTypes| {
        let named: Vec<(Address, int4)> = s.inputs.iter().map(|(a, n, _)| (a.clone(), *n)).collect();
        crate::kuna_entryreads::overlaps(&named, addr, size)
            || crate::kuna_entryreads::overlaps(&s.reads, addr, size)
            || crate::kuna_entryreads::overlaps(&s.passes, addr, size)
    };
    dead.never_takes_but_handed(addr, size).is_some()
        && data.kuna_callee_forward(entry).is_some_and(|f| f.transfer_free(addr, size))
        && data.kuna_protoorder_types(entry).is_some_and(|s| !names(s))
}

/// Are `a` and `b` one slot of `proto`'s input list: the same address, or in
/// the same input entry? A big-endian model states a narrower parameter at the
/// high end of its register (PowerPC64 `int` at `r3 + 4`), where the call's
/// trial starts at the register itself. One input entry holds every stack
/// slot, so a stack slot is only the same address.
fn same_slot(proto: &crate::fspec::FuncProto, a: &Address, b: &Address) -> bool {
    a == b || (!is_stack(a) && !is_stack(b) && model_rank(proto, a).is_some_and(|r| model_rank(proto, b) == Some(r)))
}

/// The index of the first entry of `proto`'s input list holding `addr`: the
/// order the convention fills, which is the order a call's arguments print in.
/// Grouped entries are one slot, so they have the first one's index: Windows
/// x64 passes its second argument in `rdx` or `xmm1`, and a call that hands on
/// the bits of a `double` recovered as an integer passes it in the same place.
fn model_rank(proto: &crate::fspec::FuncProto, addr: &Address) -> Option<usize> {
    if !proto.has_model() {
        return None;
    }
    let entries = proto.model().input_opt()?.get_entry();
    let at = entries.iter().position(|e| e.intersects(addr, 1))?;
    if !entries[at].is_grouped() {
        return Some(at);
    }
    entries[..=at].iter().position(|e| e.is_grouped() && e.group_overlap(&entries[at]))
}

/// Name each argument [`positional_plan`] refused at the call `idx` in a
/// warning there: one the callee's stated list does not take, or one past the
/// first stated register the call does not pass.
fn warn_refused(
    data: &mut Funcdata,
    idx: int4,
    stated: &[Address],
    refused: &[(Address, int4)],
    unplaced_tail: bool,
    bound: usize,
) {
    if refused.is_empty() {
        if bound < data.get_call_specs(idx).final_input_storage().len() {
            let op = data.get_call_specs(idx).get_op();
            data.kuna_note_bound_arguments(op, bound as u32);
        }
        return;
    }
    let (at, callee, gap, stated_slot) = {
        let fc = data.get_call_specs(idx);
        let at = data.obank().get(fc.get_op()).map(|o| o.get_addr().clone());
        let have: Vec<Address> = fc.final_input_storage().iter().map(|(a, _)| a.clone()).collect();
        let proto = fc.proto();
        // The gap is named at a word, or at its input entry's own size where a
        // word names no register: ARM's 4-byte `r0`.
        let entry_size = |s: &Address| {
            proto.has_model().then(|| proto.model().input_opt()).flatten().and_then(|l| {
                l.get_entry().iter().find(|e| e.intersects(s, 1)).map(|e| e.get_size())
            })
        };
        let gap = stated
            .iter()
            .find(|s| !have.iter().any(|h| same_slot(proto, h, s)))
            .map(|s| (s.clone(), entry_size(s)));
        let stated_slot: Vec<bool> =
            refused.iter().map(|(a, _)| stated.iter().any(|s| same_slot(proto, s, a))).collect();
        (at, fc.get_name().to_string(), gap, stated_slot)
    };
    let Some(at) = at else { return };
    let op = data.get_call_specs(idx).get_op();
    let name = |a: &Address, size: int4| storage_name(data, a, size);
    let gap = gap.map(|(s, size)| {
        let word = name(&s, 8);
        match size {
            Some(size) if size != 8 && word.starts_with("0x") => name(&s, size),
            _ => word,
        }
    });
    let texts: Vec<String> = refused
        .iter()
        .zip(stated_slot)
        .map(|((a, size), in_stated)| {
            let reg = name(a, *size);
            match (&gap, in_stated) {
                (Some(gap), true) => format!(
                    "argument in {reg} not printed: {callee}'s recovered parameters take {gap} in front of it, which this call does not pass"
                ),
                _ if unplaced_tail => format!(
                    "argument in {reg} not printed: {callee}'s recovered named parameters are not all of them, so nothing places it"
                ),
                _ => format!("argument in {reg} not printed: {callee}'s recovered parameters do not take it"),
            }
        })
        .collect();
    let names: Vec<String> = refused.iter().map(|(a, size)| name(a, *size)).collect();
    for text in texts {
        data.warning(&text, &at);
    }
    for ((a, size), reg) in refused.iter().zip(names) {
        data.kuna_note_refused_argument(op, a.clone(), *size, reg);
    }
    debug_assert!(data.obank().get(op).is_some_and(|o| o.num_input() as usize > bound));
    data.kuna_note_bound_arguments(op, bound as u32);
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
/// indices into `offered`: how a callee whose body was cut short is forwarded
/// to, since [`positional_plan`] needs a body that proves its list.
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

/// One argument of the list [`positional_plan`] plans for a call: the call's
/// own settled argument at that index of its list, or the offered register at
/// that index of the offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// The call's own argument `have[i]`.
    Have(usize),
    /// The forwarded register `offered[i]`.
    Offered(usize),
}

/// The argument list a call ends with once it is bound to its callee's stated
/// list ([`positional_plan`]), and the call's own arguments it refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The arguments in the order they print.
    pub picks: Vec<Pick>,
    /// The indices into `have` of the arguments no slot binds truthfully.
    pub refused: Vec<usize>,
    /// The indices into `have` of the arguments past the whole stated list that
    /// the callee provably never reads: no arguments, though the call holds
    /// something there, so a warning names them all the same.
    pub dropped: Vec<usize>,
    /// Does the call pass every stated register the callee's body reads?
    pub complete: bool,
    /// How many of `picks`, from the first, stand at the position the stated
    /// list has them: all, unless the list names a register the callee's body
    /// does not read, or lacks one that it may.
    pub bound: usize,
}

impl Plan {
    /// The call's own arguments the plan leaves out, in the call's order.
    fn left_out(&self) -> impl Iterator<Item = usize> {
        let mut out: Vec<usize> = self.refused.iter().chain(&self.dropped).copied().collect();
        out.sort_unstable();
        out.into_iter()
    }
}

/// The call's argument list bound by position to the callee's stated list:
/// every stated register in the stated order, from the call's own arguments
/// `have` or the forwarded registers `offered`, up to the first stated
/// register neither holds.
///
/// Parameters are positional across register files. AAPCS-VFP, AAPCS64 and
/// SysV x86-64 fill float and core registers apart, but the list prints the
/// float registers first, and an argument binds to the parameter at its
/// position in the list: in the C, in a unit's declaration of the callee and
/// in the facts' argument index alike. A forwarded register therefore goes
/// where the stated list has it, in front of the call's own arguments too (a
/// wrapper that hands its `double` on and loads an `int` passes `xmm0` ahead of
/// the `edi` it set, `scale(x, 7)`), and a stated register the call neither
/// passes nor forwards ends the list: an argument past it would bind to the
/// parameter in front of its own. Of the call's own arguments the stated list
/// does not name, those `rank` puts after every argument kept, once the whole
/// stated list is kept, follow it, and then the others the callee may read, for
/// which its definition prints no parameter to bind to: gcc -O0's `f0(long,
/// int, int, double, double, double unused)` stores `xmm2` and reads it no
/// more. One it `never` reads, and every argument past the end of the kept run,
/// is refused, except that one `unread` says the callee's
/// body never reads, past the whole stated list, is dropped without a word: it
/// is no argument (gcc's IPA-RA sets `rdi` and `esi` for the next call before
/// calling `fscale(float)`, which never reads them). Only a trailing run of
/// them is dropped: an unread one that a kept argument follows holds its slot
/// (`count(seed, kind, id)` never reads `seed`, and `count(2, id)` would bind
/// `2` to it). An `open` list is a variadic callee's
/// named parameters: once they are all kept, every other argument of the call
/// is a variadic one and follows them in the call's own order, a `double` in
/// `xmm0` too, which the list would otherwise print first. An insertion in front of the call's own
/// arguments moves them, so it is made only where `placed` says the model
/// puts the kept list, `have` included, exactly in its stated storage
/// ([`placed_as_stated`]), which a float slot that also consumes a core one
/// (Windows x64, MIPS o32) does not.
pub fn positional_plan(
    have: &[Address],
    stated: &[Address],
    offered: &[Address],
    open: bool,
    rank: impl Fn(&Address) -> Option<usize>,
    placed: impl Fn(&[usize]) -> bool,
    unread: impl Fn(usize) -> bool,
    read: impl Fn(usize) -> bool,
    never: impl Fn(usize) -> bool,
) -> Plan {
    let mut kept: Vec<usize> = Vec::new();
    let mut picks = Vec::new();
    let mut taken = vec![false; have.len()];
    let mut complete = true;
    let mut bound = usize::MAX;
    // One input entry is one slot: a big-endian model states a narrower
    // parameter at the high end of its register (PowerPC64 `int` at `r3 + 4`),
    // where the call's trial starts at the register itself.
    let same = |a: &Address, b: &Address| a == b || rank(a).is_some_and(|r| rank(b) == Some(r));
    for (k, addr) in stated.iter().enumerate() {
        if let Some(h) = have.iter().position(|a| same(a, addr)) {
            taken[h] = true;
            kept.push(k);
            picks.push(Pick::Have(h));
            continue;
        }
        if let Some(pos) = offered.iter().position(|a| same(a, addr)) {
            kept.push(k);
            let skipped = bound != usize::MAX;
            if (!skipped && taken.iter().all(|&t| t)) || placed(&kept) {
                picks.push(Pick::Offered(pos));
                continue;
            }
            kept.pop();
            if skipped {
                continue;
            }
        }
        if !read(k) {
            bound = bound.min(picks.len());
            continue;
        }
        complete = false;
        break;
    }
    let last = picks
        .iter()
        .filter_map(|p| match *p {
            Pick::Have(h) => rank(&have[h]),
            Pick::Offered(o) => rank(&offered[o]),
        })
        .max();
    let mut refused = Vec::new();
    let mut dropped = Vec::new();
    let mut behind = Vec::new();
    let extras: Vec<usize> = (0..have.len()).filter(|&h| !taken[h]).collect();
    let droppable: Vec<bool> = (0..have.len()).map(|h| complete && !open && !taken[h] && unread(h)).collect();
    // Dropping an argument moves every one after it a slot forward, so only a
    // trailing run goes: each extra ranked after it must go too.
    let trailing = |h: usize| {
        let r = rank(&have[h]);
        extras.iter().all(|&g| g == h || droppable[g] || matches!((r, rank(&have[g])), (Some(r), Some(q)) if q < r))
    };
    for &h in &extras {
        let after = match (rank(&have[h]), last) {
            (Some(r), Some(l)) => r > l,
            (_, None) => true,
            (None, Some(_)) => false,
        };
        if droppable[h] && trailing(h) {
            dropped.push(h);
        } else if complete && (after || open) {
            picks.push(Pick::Have(h));
        } else if complete && !never(h) {
            behind.push(Pick::Have(h));
        } else {
            refused.push(h);
        }
    }
    picks.append(&mut behind);
    Plan { bound: bound.min(picks.len()), picks, refused, dropped, complete }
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
