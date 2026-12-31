//! (kuna) Keep a call argument the caller also tests when the callee's own body
//! reads it.
//!
//! # The symptom
//!
//! ```text
//!   int t9(int *p) { int x = *p + 2; if (x) return ext(x) + 1; return 5; }
//!
//!   mov  (%rdi),%eax
//!   lea  0x2(%rax),%edi        ; x, computed straight into the argument register
//!   test %edi,%edi             ; ... and tested there
//!   je   L
//!   call ext
//! ```
//!
//! kuna printed `return ext() + 1;`. gcc's `int fwd(int *p) { int x = *p; if (x
//! > 5) return x; return getk(x); }` loses `getk`'s argument the same way: the
//! value it loads into `edi` is compared, returned on one path and tail-called
//! on the other.
//!
//! # Why the argument is lost
//!
//! `FuncCallSpecs::checkInputTrialUse` (`fspec.cc:5592`) activates a register
//! trial only when `Funcdata::onlyOpUse` (`funcdata_varnode.cc:1851`) finds the
//! value reaching the CALL and nothing else. A value the caller also branches
//! on, stores, dereferences or returns is refused, and with nothing active
//! behind it the argument list ends before it. On the caller's side that is the
//! right call: relaxing it would invent an argument at every `test; jz; call`.
//!
//! # The evidence
//!
//! The callee's body settles it. The bounded entry decode
//! [`crate::p4_calls::kuna_calleedeadarg`] takes for every direct call, cached
//! per callee, shows whether some path reads the register's LOW byte before
//! writing it, for a value that can reach something
//! ([`CalleeEntryDead::reads_low_byte`]); whatever the caller left there is then
//! what the callee receives. That read leaves out a wide read past a low-byte
//! write (`mov 0x8(%rbx),%cl; lea -0x4(%rcx),%edx`, clang -Os), a register
//! compared with itself (`sbb %ecx,%ecx`), a register stored by an instruction
//! that stores several (gcc's `push {r0, r1, r4, lr}` reserving stack with dead
//! registers), on ARM and AArch64 a register the callee only stores (callers
//! there mark no variadic call, and gcc bounds a variadic callee's save to the
//! `va_arg` it can reach: `str x2, [sp, #24]`), and every read of a walk that met
//! an undecodable instruction (a body decoded in the wrong instruction set). A refused general-purpose
//! register trial whose value the caller wrote (`AncestorRealistic` accepted it)
//! qualifies, at a direct `CALL` to a known entry with an unlocked, non-variadic
//! prototype, unless one of these says the read is not an argument:
//!
//! * the callee reads the LAST general-purpose argument register: a variadic
//!   register-save prologue reads every one through the last, and an LLVM `-Oz`
//!   prologue that reserves stack by pushing dead registers takes them downward
//!   from the first saved one, so it reaches the last argument register first.
//!   The register is a parameter only where the callee's own list states it and
//!   its walk uses the value without also saving it (`takes_last`): clang
//!   computes with the `va_arg` still in a register that it has just saved, and
//!   a system-call shim moves a register that its list does not state. A callee
//!   that stated no list has to use the value on a walk that finished, and the
//!   caller to pass it in an earlier register too (`passed_twice`);
//! * the caller set the call up as variadic (SysV's `xor %eax,%eax`): gcc saves
//!   only the registers `va_arg` can reach, so gnulib `open_safer(char const *,
//!   int, ...)` reads `rdx` alone;
//! * the calling function is or may be variadic itself (it reads `al` in its
//!   entry block other than to store it, as `test %al,%al` does and clang's
//!   alignment `push %rax` does not, or its own entry reads its last argument
//!   register only to store it): an argument supplied there can be the
//!   `va_list` (`cliPrintf` handing `cliPrintfva` its saved `r1`-`r3`), and
//!   once the save area escapes through it the function's own recovery takes
//!   every saved register as a parameter. A register-save prologue only stores
//!   the registers, so an entry that reads the last one some other way (clang's
//!   `mov %r9d,%r14d` keeping a sixth parameter) takes it as a named parameter.
//!   A function whose locked prototype states a fixed list (DWARF, a header)
//!   has no save area, so its store of that register is a spill or gcc's
//!   `push {r3, lr}` alignment pad, and does not decline the rule. Nor does a
//!   store of it together with a register above it, which is that pad again:
//!   a save stores the argument registers on their own, the last one highest,
//!   beneath the incoming stack arguments (`push {r0, r1, r2, r3}; push
//!   {lr}`), unless the entry also stores it that way: clang -Oz pads with
//!   `push {r3, r4, lr}` and saves with `stm r0!, {r1, r2, r3}`.
//!
//! Where the walk cannot finish, the callee's `protoorder` statement answers
//! instead with what its first heritage saw it read, for the registers it
//! states as parameters; beside a complete walk, the statement adds the
//! registers the callee hands on to a declared parameter or a callee that takes
//! them ([`crate::kuna_entryreads`]). A function calling itself reads its own.
//! A list that only that statement extends passes no earlier call's leftover
//! result: gcc -O2 keeps a value in `rdx` across a call it knows leaves `rdx`
//! alone, and the register then reads as the call's clobber, an uninitialised
//! local.
//!
//! Behind a full row of registers the list goes on in the stack slots in which the
//! callee's own list states parameters ([`stack_row`]): a run of refused registers ends
//! the list before them, and a slot the caller pops into a register it reads later is
//! refused itself. Delphi fills the stack slots whatever registers are free, so there a
//! list that has a stack argument gains only registers.
//!
//! Floating-point registers are left alone: a callee that only moves its
//! `double` (`lua_pushnumber` stores `xmm0`) is recovered with an integer
//! parameter, and handing it the caller's `floor()` result reads that result as
//! an integer, which un-floats `floor` itself. The caller's own incoming
//! register is `passthrough`'s.
//!
//! # The mechanism
//!
//! The trial is not re-scored: `ParamListStandard::forceInactiveChain` reads a
//! run of inactive trials as the end of a list, and a trial turned active there
//! can unblock a spurious later one (on Cortex-M, the constant a caller loads
//! for `msr basepri` and the slot its own `push` wrote) and drag it in with
//! every hole before it. [`capture`] records, in `buildInputFromTrials`, each
//! general-purpose register trial with the value the CALL carried there, and
//! [`extend_pending`] runs at the end of `ActionActiveParam`, after the sibling
//! and body rules and before `passthrough`. A final list whose general-purpose
//! registers are a leading run of the model's gains the entries after it up to
//! the last one the callee reads, each as wide as the callee reads it. An entry
//! in between is the callee's parameter too, since it reads a later one, but its
//! value must be one the caller wrote, or the caller's own incoming register
//! where the callee reads it: clang drops an argument its callee never reads, so
//! `g3(1, 0, x)` leaves `esi` holding the caller's own second parameter, which
//! is a leftover. No more than two such entries may stand in a row, the chain
//! upstream's positional rule tolerates.

use std::collections::HashSet;

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class;
use crate::fspec::FuncCallSpecs;
use crate::funcdata::Funcdata;
use crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead;

/// How many entries in a row may stand between the list and the register the
/// callee reads (upstream `fillinMap`'s `maxchain`).
const MAX_HOLES: usize = 2;

/// One model register entry of a captured call, with the trial standing at it.
#[derive(Clone, Debug)]
pub struct Slot {
    /// The trial's index in prototype order.
    pub index: int4,
    /// The trial's storage.
    pub addr: Address,
    /// The trial's size in bytes.
    pub size: int4,
    /// How many low bytes of it to pass: as many as the callee reads, or the
    /// whole trial for a register it does not read.
    pub width: int4,
    /// The value the CALL carried in the trial's slot, when it may be passed:
    /// the caller wrote it, or it is the caller's own incoming register and
    /// the callee reads it. clang drops an argument its callee never reads
    /// (`g3(1, 0, x)` leaves `esi` alone), so the caller's own incoming
    /// register there is a leftover, not an argument.
    pub vn: Option<VarnodeId>,
    /// Does the callee read this register as an argument, for a value the
    /// caller's scoring refused?
    pub reads: bool,
}

/// A call whose callee reads a register the caller's scoring refused, held
/// until every other rule has settled the call's argument list.
pub struct PendingReadArg {
    op: OpId,
    /// The model's general-purpose register entries in order, with the trial
    /// standing at each (`None`: no trial, a hole nothing can fill).
    row: Vec<Option<Slot>>,
    /// Every trial's storage with its index in prototype order, which places
    /// the arguments the list already has.
    order: Vec<(Address, int4)>,
    /// How many entries in a row may stand between the list and a slot that
    /// extends it ([`MAX_HOLES`] here, none for `importtestedarg`).
    holes: usize,
    /// The register gcc's alignment pad pushes in a callee this rule takes
    /// past the pad ([`pads`]), which its body reads no other way and
    /// overwrites before every call it makes.
    pad: Option<Address>,
}

impl PendingReadArg {
    /// A capture of call `op` whose `row` extends its list through at most
    /// `holes` entries in a row that do not.
    pub(crate) fn new(op: OpId, row: Vec<Option<Slot>>, order: Vec<(Address, int4)>, holes: usize) -> Self {
        PendingReadArg { op, row, order, holes, pad: None }
    }

    /// The captured CALL op.
    pub(crate) fn op(&self) -> OpId {
        self.op
    }

    /// The padded register of the callee, which is no argument
    /// (`passthrough` leaves it alone at this call).
    pub fn pad(&self) -> Option<&Address> {
        self.pad.as_ref()
    }
}

/// Is `addr` in the `register` space the callee-body summary answers for?
fn is_register(addr: &Address) -> bool {
    addr.get_space().map(|s| s.get_name() == "register").unwrap_or(false)
}

/// Does the callee summary `live` show `[addr, addr+size)` consumed as an
/// argument: its low byte read on entry, with `last`, the final register of its
/// storage class, left unread? A register the callee only pushes for its next
/// call, with nothing reading the slot back, is not read.
pub(crate) fn reads_as_argument(
    live: &CalleeEntryDead,
    addr: &Address,
    size: int4,
    last: Option<&(Address, int4)>,
    stores: bool,
) -> bool {
    let Some(last) = last else { return false };
    live.reads_low_byte(addr, size, stores, true) && !reads_last(live, last)
}

/// Does the callee summary `live` read `last`, the final register of the
/// argument class, the way a variadic register save or a dead-register pad
/// does? gcc's alignment pad stores `last` alone beneath a higher register
/// (Thumb `push {r3, r4, r5, lr}` in front of `env_removevar(env, index)`), and
/// is no save. An LLVM `-Oz` pad of two or more dead registers pushes them
/// downward from the first saved one, so it also stores the register beneath
/// `last` that way (`push {r2, r3, r4, lr}`), and still declines. Only the
/// entry walk's own reads are weighed this way: the list `protoorder` states
/// for a padded callee is that callee's own recovery, which takes the pushed
/// `r3` as a parameter (cleanflight's two-argument `i2c_OLED_send_byte`
/// recovers four), so a stated read still declines on any read of `last` in a
/// callee that does not take it ([`takes_last`]).
pub(crate) fn reads_last(live: &CalleeEntryDead, last: &(Address, int4)) -> bool {
    live.proves_read(&last.0, last.1) && !pads(live, last)
}

/// Is `last`, the final argument register, a parameter of the callee whose own list
/// is `stated`? Its entry `walk`, finished or not, has to use the value (zlib
/// `inflate_table`'s `mov %r9,%r13`) and not save it as well: a variadic callee does
/// both where clang computes with the `va_arg` it has just saved (`str r3, [sp, #4]`
/// beside `add r1, r3, r3, lsl #1`). A use alone is no parameter either: PowerPC
/// `subfe r10,r10,r10` reads no value, and glibc's `syscall` moves an `x7` that its
/// list lacks.
///
/// Where the callee stated no list, the caller's value answers for it
/// ([`passed_twice`]).
fn takes_last(walk: &CalleeEntryDead, stated: &[(Address, int4)], last: &(Address, int4)) -> bool {
    crate::kuna_entryreads::overlaps(stated, &last.0, last.1) && uses_last(walk, last)
}

/// Does the callee's `walk` use the value of `last` without saving it?
fn uses_last(walk: &CalleeEntryDead, (a, s): &(Address, int4)) -> bool {
    walk.prefix_reads_low_byte(a, *s) && !walk.saves_low_byte(a, *s)
}

/// Does `fc` pass the value the caller wrote to `last` in another argument register as well
/// (`lea r9,[buf]; mov r8,r9; call mix`)? The trial of `last` is refused only because
/// `checkCallDoubleUse` counts that argument as the value's other use.
fn passed_twice(data: &Funcdata, fc: &FuncCallSpecs, (a, s): &(Address, int4)) -> bool {
    let Some(o) = data.obank().get(fc.get_op()) else { return false };
    let root = |slot: int4| {
        let mut vn = o.get_in(slot)?;
        for _ in 0..MAX_COPIES {
            let v = data.vbank().get(vn)?;
            match v.get_def().and_then(|d| data.obank().get(d)) {
                Some(d) if d.code() == OpCode::CPUI_COPY => vn = d.get_in(0)?,
                _ => return (v.is_written() || v.is_constant()).then_some(vn),
            }
        }
        None
    };
    let trials = || (0..fc.active_input().get_num_trials()).map(|i| fc.active_input().get_trial(i)).filter(|t| t.get_slot() >= 1);
    let Some(own) = trials().find(|t| t.get_address() == a && t.get_size() <= *s) else { return false };
    let Some(value) = root(own.get_slot()) else { return false };
    let constant = |vn: VarnodeId| data.vbank().get(vn).filter(|v| v.is_constant()).map(|v| v.get_offset());
    trials().any(|t| {
        t.get_address() != a
            && t.is_active()
            && root(t.get_slot()).is_some_and(|v| v == value || constant(v).is_some_and(|c| constant(value) == Some(c)))
    })
}

/// Copies [`passed_twice`] follows.
const MAX_COPIES: usize = 4;

/// Does the callee summary `live` store `last` beneath a higher register with
/// the register below it not stored that way: gcc's alignment pad, not an
/// LLVM `-Oz` one ([`reads_last`])?
fn pads(live: &CalleeEntryDead, (a, s): &(Address, int4)) -> bool {
    let below = a + -i64::from(*s);
    live.stores_below_another(a, *s) && !live.stores_below_another(&below, *s)
}

/// Is the calling function declared with a fixed parameter list: a locked
/// prototype (DWARF, a header, `--assert prototype`) that is not variadic? Its
/// entry then saves no register-argument area, so a store of its last
/// argument register is a spill or a pad (gcc's `push {r3, lr}`).
fn declared_fixed(data: &Funcdata) -> bool {
    let proto = data.get_func_proto();
    proto.is_input_locked() && !proto.is_dotdotdot()
}

/// May the calling function's own entry `own` be a variadic register save:
/// does it read `last`, its final argument register, only to store it, other
/// than only together with a register above it (gcc's `push {r3, lr}` pad)?
pub(crate) fn may_save_varargs(own: &CalleeEntryDead, (a, s): &(Address, int4)) -> bool {
    own.proves_read(a, *s) && !own.reads_low_byte(a, *s, false, false) && !own.stores_below_another(a, *s)
}

/// Does the calling function's own entry walk `own`, finished or not, show `last` saved
/// and used no other way? [`may_save_varargs`] needs a finished walk, and that of a
/// variadic function which ends in a call that does not return stops early (mujs
/// `js_error` on Windows x64). The `va_list` it hands on in `last` would make every
/// register it saves a parameter, and its callers forward registers they never set.
fn only_saves_last(own: &CalleeEntryDead, (a, s): &(Address, int4)) -> bool {
    own.saves_low_byte(a, *s) && !own.prefix_reads_low_byte(a, *s)
}

/// Record the calls this rule must leave alone, before heritage folds the
/// writes that identify them away: each call the function sets up as variadic
/// (SysV's `xor %eax,%eax` vector-register count), and every call of a function
/// that is variadic itself (`test %al,%al` in its entry block).
///
/// In a variadic function an argument this rule supplies can be the
/// `va_list` (`luaG_runerror` hands `&argp` to `luaO_pushvfstring`), and once
/// the register-save area escapes through it the function's own recovery takes
/// every saved register as a parameter, fourteen of them on x86-64.
/// Called at the end of `ActionFuncLink`, next to `passthrough`'s own record,
/// which that option skips in a function that is variadic itself.
pub fn record_variadic_setups(data: &mut Funcdata) {
    let variadic = crate::p4_calls::kuna_passthrough::reads_the_vararg_count(data);
    let ops: Vec<OpId> = (0..data.num_calls())
        .filter(|&i| variadic || crate::p4_calls::kuna_passthrough::set_up_as_variadic(data, i))
        .map(|i| data.get_call_specs(i).get_op())
        .collect();
    data.kuna_set_readarg_vararg_calls(ops);
}

/// Record the register trials of a call about to be finalized, when the callee
/// reads one the caller's scoring refused.
///
/// Called from `build_input_from_trials` while the trials and the CALL's
/// pre-rewrite inputs are both intact. `None` whenever the rule cannot apply:
/// locked or variadic prototype, a call the caller set up as
/// variadic or made from a function that is or may be variadic, not a live
/// direct CALL to a known entry, no body summary, or no refused register the
/// callee reads.
pub fn capture(fc: &FuncCallSpecs, data: &Funcdata) -> Option<PendingReadArg> {
    if fc.is_input_locked() || fc.is_dotdotdot() || !fc.proto().has_model() {
        return None;
    }
    let op = fc.get_op();
    let o = data.obank().get(op)?;
    if o.is_dead() || o.code() != OpCode::CPUI_CALL || data.kuna_readarg_vararg_calls().contains(&op) {
        return None;
    }
    let entry = fc.get_entry_address();
    if entry.is_invalid() {
        return None;
    }
    let live = data.kuna_callee_entry_dead(entry).filter(|f| f.is_complete());
    let seen = if live.is_none() { crate::kuna_entryreads::callee_reads(data, entry) } else { None };
    let passes = crate::kuna_entryreads::callee_passes(data, entry);
    let stated = |a: &Address| {
        *entry == *data.get_address()
            || data.kuna_protoorder_types(entry).is_some_and(|s| s.inputs.iter().any(|(x, _, _)| x == a))
    };
    if live.is_none() && seen.is_none() {
        return None;
    }
    let regs: Vec<_> = fc
        .proto()
        .model()
        .input()
        .get_entry()
        .iter()
        .filter(|e| e.get_type() == type_class::TYPECLASS_GENERAL && e.get_space().get_name() == "register")
        .collect();
    let last = regs
        .last()
        .map(|e| (Address::new(std::rc::Rc::clone(e.get_space()), e.get_base()), e.get_size()));
    let list: Vec<(Address, int4)> = data
        .kuna_binding_statement(entry)
        .map_or_else(Vec::new, |s| s.inputs.iter().map(|(a, size, _)| (a.clone(), *size)).collect());
    let own = data.kuna_callee_entry_dead(data.get_address()).filter(|_| !declared_fixed(data));
    let last_taken = last.as_ref().zip(data.kuna_callee_entry_dead(entry)).is_some_and(|(l, walk)| {
        let unstated = data.kuna_protoorder_types(entry).is_none();
        (takes_last(walk, &list, l) || (unstated && walk.is_complete() && uses_last(walk, l) && passed_twice(data, fc, l)))
            && !own.is_some_and(|own| only_saves_last(own, l))
    });
    if let (Some(own), Some(last)) = (own, last.as_ref()) {
        if may_save_varargs(own, last) {
            return None;
        }
    }
    // A read that only stores the register is evidence only where callers mark
    // their variadic calls: the convention returns in a register that carries
    // no argument (x86-64 `al`). AArch64 gcc bounds a variadic callee's save to
    // the one `va_arg` it can reach (`str x2, [sp, #24]`), and nothing at the
    // call says the register is optional.
    let stores = fc.proto().model().output().get_entry().iter().any(|e| {
        e.get_type() == type_class::TYPECLASS_GENERAL
            && e.get_space().get_name() == "register"
            && !fc.proto().possible_input_param(
                &Address::new(std::rc::Rc::clone(e.get_space()), e.get_base()),
                e.get_size(),
            )
    });
    let takes = |f: &CalleeEntryDead, a: &Address, s: int4| {
        reads_as_argument(f, a, s, last.as_ref(), stores) || (last_taken && f.reads_low_byte(a, s, stores, true))
    };
    let active = fc.active_input();
    // A callee only the alignment-pad exception admits was `passthrough`'s
    // alone, and a register `passthrough` forwards to it stays so, with that
    // option on or off: it forwards the float registers beside it as well, and
    // cleanflight's `biquadFilterUpdate` printed three of the five arguments it
    // hands `biquadFilterInit` when this rule added the integer ones first.
    let padded = live.zip(last.as_ref()).is_some_and(|(f, l)| f.proves_read(&l.0, l.1) && pads(f, l));
    let mut any = false;
    let mut fresh = false;
    let mut row: Vec<Option<Slot>> = Vec::new();
    for e in &regs {
        let found = (0..active.get_num_trials()).find(|&i| {
            let t = active.get_trial(i);
            is_register(t.get_address()) && e.justified_contain(t.get_address(), t.get_size()) >= 0
        });
        let Some(i) = found else {
            row.push(None);
            continue;
        };
        let t = active.get_trial(i);
        let (addr, size) = (t.get_address().clone(), t.get_size());
        let callee_reads = match (live, &seen) {
            (Some(f), _) => {
                f.reads_low_byte(&addr, size, stores, true)
                    || (stated(&addr) && crate::kuna_entryreads::overlaps(&passes, &addr, size))
            }
            (None, Some(r)) => stated(&addr) && crate::kuna_entryreads::overlaps(r, &addr, size),
            _ => false,
        };
        let vn = if t.is_definitely_not_used() || t.is_unref() || t.get_slot() < 1 {
            None
        } else {
            o.get_in(t.get_slot()).filter(|v| {
                data.vbank().get(*v).is_some_and(|x| {
                    x.get_size() >= size && (x.is_written() || x.is_constant() || callee_reads)
                })
            })
        };
        let width = match (callee_reads, live, &seen) {
            (true, Some(f), _) => f.live_input_width(&addr, size).unwrap_or(size),
            (true, None, Some(r)) => r.iter().find(|(a, _)| *a == addr).map_or(size, |(_, w)| (*w).min(size)),
            _ => size,
        };
        let refused =
            !t.is_used() && !t.is_active() && (t.has_ancestor_realistic() || t.has_ancestor_solid());
        let as_argument = match (live, &seen) {
            (Some(f), _) => {
                takes(f, &addr, size)
                    || (stated(&addr)
                        && crate::kuna_entryreads::overlaps(&passes, &addr, size)
                        && last.as_ref().is_some_and(|(a, s)| last_taken || !f.proves_read(a, *s)))
            }
            (None, Some(r)) => {
                callee_reads
                    && last.as_ref().is_some_and(|(a, s)| last_taken || !crate::kuna_entryreads::overlaps(r, a, *s))
            }
            _ => false,
        };
        let forwarded =
            padded && vn.is_some_and(|v| crate::p4_calls::kuna_passthrough::forwards(data, fc, v, &addr, size));
        let reads = refused && vn.is_some() && as_argument && !forwarded;
        any |= reads;
        fresh |= reads && !live.is_some_and(|f| takes(f, &addr, size));
        row.push(Some(Slot { index: i, addr, size, width, vn, reads }));
    }
    if fresh {
        for s in row.iter_mut().flatten() {
            if s.vn.is_some_and(|v| crate::p4_calls::kuna_calleedeadarg::is_leftover_call_result(data, v, 0)) {
                s.vn = None;
                s.reads = false;
            }
        }
        any = row.iter().flatten().any(|s| s.reads);
    }
    // A variadic callee states every slot its `va_arg`s can reach, and only the System V
    // x86-64 convention marks a variadic call: the caller's own locals may lie there.
    let may_be_variadic = data.get_arch().vararg_floats != crate::p4_calls::kuna_varargretreg::VarargFloats::VectorCount
        && last.as_ref().zip(data.kuna_callee_entry_dead(entry)).is_some_and(|((a, s), walk)| walk.saves_low_byte(a, *s));
    if !row.is_empty() && !may_be_variadic {
        // Delphi's stack arguments do not wait for the registers to fill up: one the list
        // has already must not stand behind the registers it lacks.
        let mut trials = (0..active.get_num_trials()).map(|i| active.get_trial(i));
        let has_stack = trials.any(|t| t.is_used() && !is_register(t.get_address()));
        if !(data.get_arch().delphi_register && has_stack) {
            row.extend(stack_row(data, fc));
        }
        any |= row.iter().flatten().any(|s| s.reads);
    }
    let order = (0..active.get_num_trials())
        .map(|i| (active.get_trial(i).get_address().clone(), i))
        .collect();
    // The pad itself is no argument where the callee also overwrites it
    // before every call, though its own recovery may state it (sqlite's
    // `sqlite3KeyInfoAlloc(db, N, X)` opens with `push {r3, r4, ..., lr}` and
    // sets `r3` for `sqlite3DbMallocRawNN`, yet recovers four): once this rule
    // extends a list up to it, `passthrough` would hand the pad the caller's
    // own `r3`, and `multiSelectOrderByKeyInfo` would take two parameters it
    // does not have. A callee that still holds `r3` at a call may hand it on
    // there (`fwd4(e, a, b, c)` calling `inner4(e[0], a, b, c)`).
    let pad = live
        .zip(last.as_ref())
        .filter(|&(f, (a, s))| padded && !f.reads_low_byte(a, *s, stores, true) && f.writes_before_leaving(a, *s))
        .map(|(_, (a, _))| a.clone());
    any.then(|| PendingReadArg { pad, ..PendingReadArg::new(op, row, order, MAX_HOLES) })
}

/// The stack slots in which the callee of `fc` states a parameter, in order, each with the
/// trial standing there (`None`: no trial of that place and at least that size). What the
/// caller stored in one for this call is the argument, whatever else it does with the
/// value ([`crate::p4_calls::kuna_stackargstores`]); a slot it did not store holds what an
/// earlier call was handed, which a variadic callee's list states too.
fn stack_row(data: &Funcdata, fc: &FuncCallSpecs) -> Vec<Option<Slot>> {
    let Some(stated) = data.kuna_binding_statement(fc.get_entry_address()) else { return Vec::new() };
    let active = fc.active_input();
    let slot = |at: &Address, width: int4| {
        let index = (0..active.get_num_trials()).find(|&i| {
            let t = active.get_trial(i);
            t.get_address() == at && (t.get_size() == width || t.get_size() > width && !at.is_big_endian())
        })?;
        let t = active.get_trial(index);
        let stored = data.kuna_stack_arg_stores().covers(fc.get_op(), at.get_offset() as i64, width);
        let used = stored && !t.is_definitely_not_used() && !t.is_unref() && t.get_slot() >= 1;
        let vn = data.obank().get(fc.get_op()).filter(|_| used).and_then(|o| o.get_in(t.get_slot()));
        let vn = vn.filter(|&v| data.vbank().get(v).is_some_and(|x| x.is_written() || x.is_constant()));
        let refused = !t.is_used() && !t.is_active() && (t.has_ancestor_realistic() || t.has_ancestor_solid());
        Some(Slot { index, addr: at.clone(), size: t.get_size(), width, vn, reads: refused && vn.is_some() })
    };
    stated.inputs.iter().filter(|(at, _, _)| !is_register(at)).map(|(at, width, _)| slot(at, *width)).collect()
}

/// Which slots of the general-purpose row extend the list, given the trial indices
/// the call's final list already uses: the entries after a leading run of used
/// ones, up to the last the callee reads, through at most `max_holes` entries
/// in a row it does not.
pub(crate) fn extension<'a>(row: &'a [Option<Slot>], used: &HashSet<int4>, max_holes: usize) -> Vec<&'a Slot> {
    let is_used = |e: &Option<Slot>| e.as_ref().is_some_and(|s| used.contains(&s.index));
    let k = row.iter().take_while(|e| is_used(e)).count();
    if row[k..].iter().any(is_used) {
        return Vec::new();
    }
    let mut run: Vec<&Slot> = Vec::new();
    let mut take = 0;
    let mut holes = 0;
    for e in &row[k..] {
        let Some(s) = e else { break };
        if s.vn.is_none() {
            break;
        }
        if s.reads {
            holes = 0;
            run.push(s);
            take = run.len();
        } else {
            holes += 1;
            if holes > max_holes {
                break;
            }
            run.push(s);
        }
    }
    run.truncate(take);
    run
}

/// Extend each captured call's final argument list with the registers its
/// callee reads, once every other rule has settled it. Returns how many calls
/// gained arguments.
pub fn extend_pending(data: &mut Funcdata, pending: &[PendingReadArg]) -> int4 {
    pending.iter().filter(|p| extend_one(data, p)).count() as int4
}

/// Keep the stack slot `vn` of an added argument from becoming a local, as upstream's
/// `buildInputFromTrials` does for the ones it passes.
fn unmap_stack_slot(data: &mut Funcdata, vn: VarnodeId) {
    let Some(v) = data.vbank().get(vn) else { return };
    let (space, offset, size) = (v.get_space().clone(), v.get_offset(), v.get_size());
    if space.get_type() == kuna_base::space::spacetype::IPTR_SPACEBASE {
        data.scope_local_mark_not_mapped(&space, offset, size, true);
    }
}

/// [`extend_pending`] for one call.
pub(crate) fn extend_one(data: &mut Funcdata, p: &PendingReadArg) -> bool {
    let Some(idx) = data.get_call_specs_index(p.op) else { return false };
    let current = data.get_call_specs(idx).final_input_storage().to_vec();
    let inputs: Vec<VarnodeId> = match data.obank().get(p.op) {
        Some(o) if !o.is_dead() && o.code() == OpCode::CPUI_CALL => {
            (0..o.num_input()).filter_map(|i| o.get_in(i)).collect()
        }
        _ => return false,
    };
    if inputs.len() != current.len() + 1 {
        return false;
    }
    let mut have: Vec<(int4, VarnodeId, (Address, int4))> = Vec::new();
    for (k, (a, s)) in current.iter().enumerate() {
        let Some(&(_, index)) = p.order.iter().find(|(x, _)| x == a) else { return false };
        have.push((index, inputs[k + 1], (a.clone(), *s)));
    }
    if have.windows(2).any(|w| w[0].0 >= w[1].0) {
        return false;
    }
    let used: HashSet<int4> = have.iter().map(|h| h.0).collect();
    let added: Vec<Slot> = extension(&p.row, &used, p.holes).into_iter().cloned().collect();
    if added.is_empty() {
        return false;
    }
    for s in &added {
        let Some(vn) = s.vn else { return false };
        unmap_stack_slot(data, vn);
        let Some(vsize) = data.vbank().get(vn).map(|v| v.get_size()) else { return false };
        let arg = if vsize > s.width {
            match crate::p4_calls::kuna_passthrough::truncate_before(data, vn, s.width, p.op) {
                Some(v) => v,
                None => return false,
            }
        } else {
            vn
        };
        let addr = if s.addr.is_big_endian() { &s.addr + (s.size - s.width) as i64 } else { s.addr.clone() };
        have.push((s.index, arg, (addr, s.width)));
    }
    have.sort_by_key(|h| h.0);
    let mut newparam = vec![inputs[0]];
    newparam.extend(have.iter().map(|h| h.1));
    if data.op_set_all_input(p.op, &newparam).is_err() {
        return false;
    }
    data.get_call_specs_mut(idx).set_final_input_storage(have.into_iter().map(|h| h.2).collect());
    true
}

#[cfg(test)]
#[path = "kuna_calleereadarg/tests.rs"]
mod tests;
