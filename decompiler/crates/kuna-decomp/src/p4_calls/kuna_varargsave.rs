//! (kuna) `varargsave` — the x86-64 System V register-save prologue of a
//! variadic function is how `va_start` is implemented, not program logic.
//!
//! A function that calls `va_start` stores the argument registers a caller may
//! have filled past the named parameters into a register save area `R` in its
//! frame, so `va_arg` can read them through the `va_list`:
//!
//! ```text
//!   mov  %rsi,0x28(%rsp)   ; general registers from the first unnamed one
//!   ...                    ; to r9, at R + 8*k
//!   mov  %r9,0x48(%rsp)
//!   test %al,%al           ; the caller's count of vector registers used
//!   je   1f
//!   movaps %xmm0,0x50(%rsp)  ; xmm registers at R + 48 + 16*j
//!   ...
//!   movaps %xmm7,0xc0(%rsp)
//! 1:
//! ```
//!
//! Printed as code it is an `if (al) { … }` the source does not have, eight
//! `xmm` parameters and five more integer ones: `mprintf(const char *fmt, ...)`
//! decompiled with fourteen parameters.
//!
//! [`fold`] runs right after the first heritage pass, when the registers are
//! in SSA form but the stack is not yet, so every store is still the raw
//! `STORE` of an incoming register to the entry stack pointer plus a constant.
//! It matches the prologue exactly:
//!
//! * a `CBRANCH` on `(al & al) == 0`, where `al` is the incoming value of the
//!   register (also after the `push %rax; pop %rax` gcc puts in front of a
//!   no-return variadic function), jumping over a block that holds nothing but stores of the
//!   incoming `xmm` registers `m..m+c-1`, each to the slot `R + 48 + 16*j` of
//!   one save area `R`, and rejoins the jump target;
//! * the stores of the incoming general argument registers `n..n+g-1`
//!   (`rdi`..`r9` are 0..5) to `R + 8*k`, a contiguous run, in the block that
//!   tests `al` or the straight line of blocks before it.
//!
//! The fold is for a function whose own body never reads the save area: one
//! that hands its `va_list` to a callee (`vfprintf(f, fmt, ap)`). [`frame`]
//! follows the entry stack pointer forward to every value that holds it plus a
//! constant, and the fold is refused when
//!
//! * a load reads a saved slot (gcc folds a `va_arg` whose offset it knows into
//!   `mov 0x28(%rsp),%eax`), or a value pointing into a saved slot is loaded
//!   through, passed on or turned into another 64-bit value ([`carries_pointer`];
//!   a flag or the `eax` half `xor %eax,%eax` reads is neither);
//! * the save area's address `R` is used that way other than as the value a
//!   store puts in a frame slot (the `va_list`'s `reg_save_area` field), such as
//!   indexed by a `gp_offset` held in a register;
//! * a load reads a `va_list` whose `reg_save_area` field is filled with `R`
//!   (an unoptimized `va_arg` reloads `gp_offset` and `reg_save_area`, and the
//!   constants it reloads resolve the read to a saved slot);
//! * the stack pointer is realigned (`and $-16,%rsp`), so a frame offset no
//!   longer names one slot.
//!
//! The edit removes the jump's edge into the `xmm` block (the block becomes
//! unreachable and goes with its stores) and destroys the general-register
//! stores. The flag computation and the stored registers then have no reader,
//! so `al`, the `xmm` registers and the unnamed general registers are not
//! parameters. [`mark_variadic`] gives the recovered prototype its `...`.
//!
//! x86-64 System V (`VarargFloats::VectorCount`) and AArch64: Windows x64
//! spills its four argument registers to the caller's home area without an
//! `al` test, and Apple's arm64 ABI passes variadic arguments on the stack.
//!
//! AArch64 ([`fold_aapcs64`]) has no guard: gcc's `va_start`
//! (`aarch64_setup_incoming_varargs`) stores the incoming general registers from the first unnamed one to `x7` into slots
//! that end at the entry stack pointer (`__gr_top`), `x(k)` at `-8 * (8 - k)`,
//! and, when the prologue has them, the vector
//! registers from the first unnamed one to `q7` into 16-byte slots that end
//! where the general area, rounded up to 16 bytes, begins (`__vr_top`), each
//! as one 16-byte store or two 8-byte halves. AAPCS64 leaves the frame layout
//! open, and clang allocates both areas as ordinary stack objects, which this
//! does not match, so a clang build keeps its parameters. The fold destroys
//! those stores, and turns each `va_list` initialisation it matched into one
//! `va_start` op that defines the 32 bytes of the object and prints
//! `va_start(<va_list>, <last named>)` ([`start_site`]); [`mark_named`] keeps the
//! layout's named registers in the prototype, and [`coalesce`] makes the object
//! and the copy handed on 32-byte frame variables. It is refused when a load reads a saved slot,
//! and when a pointer into a saved slot or at either area's top is put to any
//! use but one: storing exactly a top into a frame slot outside the areas, the
//! `va_list` field it fills (an inline `va_arg` adds `__gr_offs` to
//! `__gr_top`; a pointer into the middle of a saved slot is refused wherever it
//! is stored, since its reload is not followed). A load of such a field is a raw
//! top: it may be stored again, or returned, and a call that takes it needs the
//! proof below, stored or not; a `va_arg` that reloads `__gr_top` is refused.
//! A store that is not one of the matched register saves and can overlap a
//! saved slot (a constant, or an address [`untracked_values`] cannot resolve)
//! refuses as well, and so does a load through an address [`untracked_values`]
//! cannot resolve, which may read a saved slot, since the printed `va_start` builds a new save area that
//! would not take it. The fold also refuses, with a stated reason ([`refusal`]),
//! when the prototype is locked without `...`, or the function or a callee has
//! the name of a `<stdarg.h>` macro or type, or the export holds a function with
//! such a name (`Architecture::kuna_stdarg_clash`); the five `va_list` field stores
//! are replaced only where no other operation reads or writes the object
//! between the first and the last of them ([`list_untouched`]), and only for a
//! `__stack` that is the entry stack pointer, since a prototype that accounts
//! for named stack arguments is not recovered.
//! A call that takes a `va_list` and another frame address may write that
//! address (a `va_copy` done by a helper), so the span [`object_from`] bounds
//! counts as fields too.
//! The body must store `__gr_top` into a field, as `va_start` does. Two uses
//! stay allowed because a register still holds the value when the first
//! heritage pass lists every argument register as a call's trial input: a
//! top (the value the body stored into a field, or one computed for the call)
//! in a general argument register of a call, but only where [`leftover_proven`]
//! proves the register no argument of that call (a direct call whose callee has
//! an arity-sound recovered prototype with no parameter there and a body that
//! never reads it), and a top may be returned. Any other call, an indirect one
//! included, may read below the top as its argument, which the pass cannot rule
//! out and so refuses.
//! A `va_list` handed to a callee is not refused: the recovered `...` stands for
//! what `va_start` saved, as on System V. Windows ARM64 spills all eight
//! argument registers, so it is excluded with Apple. gcc moves an
//! immediate into a temporary before it adds it to the stack pointer, so
//! [`frame`] follows such copies here. Apple images are left alone.

use std::collections::{HashMap, HashSet};

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::fspec::ParamActive;
use crate::funcdata::Funcdata;
use crate::kuna_varargretreg::VarargFloats;
use crate::userop::BUILTIN_VA_START;

/// The general argument registers in System V order.
const GP_ARGS: [&str; 6] = ["RDI", "RSI", "RDX", "RCX", "R8", "R9"];
/// The vector argument registers in System V order.
const XMM_ARGS: [&str; 8] = [
    "XMM0", "XMM1", "XMM2", "XMM3", "XMM4", "XMM5", "XMM6", "XMM7",
];
/// Bytes of the general-register part of the save area.
const GP_AREA: i64 = 48;
/// Bytes of a `va_list` before its `reg_save_area` field, and of the field.
const VA_LIST_HEAD: i64 = 16;
const VA_LIST_FIELD: i64 = 8;
/// Bytes of an AAPCS64 `va_list`.
const VA_LIST_SIZE: i64 = 32;
/// Most frame offsets one value may hold before it counts as a walk.
const OFFSET_CAP: usize = 8;
/// Most values [`frame`] follows before it gives up.
const VALUE_CAP: usize = 20_000;

#[derive(Clone)]
struct Reg {
    space: usize,
    offset: u64,
    size: int4,
}

struct Plan {
    guard: BlockId,
    edge: int4,
    gp_stores: Vec<OpId>,
    /// The first unnamed general and vector register, as in [`Match::Named`].
    named: (u32, u32),
    /// The bytes of named arguments on the stack ([`sysv_named_stack_bytes`]).
    named_stack: Option<i64>,
}

/// What a matched register-save prologue gives the function: a fold, or, where
/// the body may still read the saves ([`body_reads_save_area`],
/// [`aapcs64_body_reads`]), only its named parameters: the first unnamed
/// general register and the first unnamed vector one, as indices into the
/// convention's argument registers, and the bytes of named arguments on the
/// stack where a `va_list` initialisation states them ([`named_stack_bytes`]).
enum Match<T> {
    Fold(T),
    Named(u32, u32, Option<i64>),
}

/// Fold the prologue of `fd` when it matches; called once, right after the
/// first heritage pass.
pub(crate) fn fold(fd: &mut Funcdata) -> bool {
    if fd.get_heritage_pass() != 1 || !fd.get_arch().vararg_save || fd.kuna_vararg_save {
        return false;
    }
    if fd.get_arch().vararg_save_aapcs64 {
        return fold_aapcs64(fd);
    }
    if fd.get_arch().vararg_floats != VarargFloats::VectorCount {
        return false;
    }
    let Some((found, named)) = find(fd) else { return false };
    let plan = match found {
        Match::Fold(plan) => plan,
        Match::Named(gp, vectors, stack) => {
            fd.kuna_vararg_named = Some((gp, vectors));
            fd.kuna_vararg_layout = Some((gp, vectors));
            note_sysv_named_stack(fd, stack);
            crate::p4_calls::kuna_varargnamed::hand_on(fd, &named);
            return false;
        }
    };
    if fd.remove_branch(plan.guard, plan.edge).is_err()
        || fd.remove_unreachable_blocks(false, true).is_err()
    {
        return false;
    }
    for op in plan.gp_stores {
        if fd.obank().get(op).is_some_and(|o| o.get_parent().is_some()) {
            fd.op_destroy(op);
        }
    }
    fd.kuna_vararg_save = true;
    fd.kuna_vararg_layout = Some(plan.named);
    note_sysv_named_stack(fd, plan.named_stack);
    crate::p4_calls::kuna_varargnamed::hand_on(fd, &named);
    true
}

/// A System V prologue whose `va_list` initialisation puts named arguments on
/// the stack ([`sysv_named_stack_bytes`]): [`judge_named_stack`] says, once the
/// prototype is recovered, whether the named list holds them.
fn note_sysv_named_stack(fd: &mut Funcdata, stack: Option<i64>) {
    fd.kuna_vararg_named_stack = stack;
}

/// Named arguments on the stack ([`sysv_named_stack_bytes`],
/// [`named_stack_bytes`]) follow every named register, so the named list is the
/// whole one only where the recovered prototype's stack parameters cover every
/// one of their bytes and each register file is whole ([`unproven_files`]).
/// gcc's `f7(long a, ..., long f, long g, ...)` passes `g` on the stack: where
/// its body never reads `g` it prints `a0`-`a5` and `...`, and a call's `double`
/// printed in `g`'s place, bound to it; where the body reads `g` it prints `a6`
/// at `stack:8` too, the whole named list, and a call binds `g` to it. An
/// incomplete list says so, and its callers refuse every argument past it
/// ([`crate::kuna_protoorder::NamedParams`]).
fn judge_named_stack(fd: &mut Funcdata) {
    let Some(bytes) = fd.kuna_vararg_named_stack.take() else { return };
    let aapcs = fd.get_arch().vararg_save_aapcs64;
    // AArch64's first stack argument is at the entry stack pointer, System V's
    // past the return address.
    let start: u64 = if aapcs { 0 } else { 8 };
    let end = start.saturating_add(bytes.max(0) as u64);
    let whole = {
        let proto = fd.get_func_proto();
        let mut slots: Vec<(u64, u64)> = (0..proto.num_params())
            .filter_map(|i| proto.get_param(i))
            .filter(|p| p.get_address().get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE))
            .map(|p| (p.get_address().get_offset(), p.get_size().max(0) as u64))
            .collect();
        slots.sort_unstable();
        let mut covered = start;
        for (off, size) in slots {
            if off <= covered {
                // A stack argument takes a whole eight-byte slot whatever its
                // size (System V's eightbytes, AAPCS64's NSAA rounded up to 8),
                // so an `int g` at `stack:8` holds the slot up to 16.
                covered = covered.max(off.saturating_add(size).saturating_add(7) / 8 * 8);
            }
        }
        covered >= end && unproven_files(fd, proto) == (false, false)
    };
    if whole {
        return;
    }
    fd.kuna_vararg_incomplete = true;
    fd.warning_header(&if aapcs {
        format!(
            "Did not fold the va_start register saves: a named argument is on the stack (__stack is the entry stack pointer plus {bytes:#x}), so the named parameters printed are not all of them"
        )
    } else {
        format!(
            "A named argument is on the stack (overflow_arg_area is the entry stack pointer plus {end:#x}), so the named parameters printed are not all of them"
        )
    });
}

/// Mark inactive the trial of each call input in `leftovers`: a register the
/// fold showed holds `va_start`'s value, not an argument the call is handed.
fn retire_leftovers(fd: &mut Funcdata, leftovers: &[(OpId, VarnodeId)]) {
    for &(op, vn) in leftovers {
        let Some(idx) = fd.get_call_specs_index(op) else { continue };
        let Some(slot) = fd.obank().get(op).and_then(|o| (1..o.num_input()).find(|&i| o.get_in(i) == Some(vn))) else {
            continue;
        };
        let active = fd.get_call_specs_mut(idx).get_active_input();
        if let Some(i) = (0..active.get_num_trials()).find(|&i| active.get_trial(i).get_slot() == slot as int4) {
            active.get_trial_mut(i).mark_inactive();
        }
    }
}

/// AArch64 (AAPCS64): destroy the register saves [`find_aapcs64`] matched, and
/// turn each `va_list` initialisation it matched into one `va_start` op that
/// defines the whole object (see [`VaStart`]).
fn fold_aapcs64(fd: &mut Funcdata) -> bool {
    let found = match find_aapcs64(fd) {
        Some(Match::Fold(found)) => found,
        Some(Match::Named(gp, vectors, stack)) => {
            if refusal(fd).is_none() {
                fd.kuna_vararg_named = Some((gp, vectors));
                fd.kuna_vararg_layout = Some((gp, vectors));
                // The registers below the saves are named, but a named argument
                // on the stack follows parameters the prologue may not show (the
                // vector registers in front of it, unless the body reads them):
                // [`judge_named_stack`] says whether the list holds them.
                fd.kuna_vararg_named_stack = stack;
            }
            return false;
        }
        None => return false,
    };
    if let Some(reason) = refusal(fd) {
        fd.warning_header(&format!("Did not fold the va_start register saves: {reason}"));
        return false;
    }
    let named = (found.first, found.vectors.unwrap_or(AAPCS_VR.len() as u32));
    let Some(stack) = fd.get_arch().manage().get_stack_space().cloned() else { return false };
    let mut whole = true;
    let leftovers = found.leftovers;
    for init in found.va_lists {
        whole &= start_site(fd, init, &stack, found.first, found.vectors);
    }
    if !whole {
        fd.warning_header("Could not rewrite a va_list initialisation; its register saves stay");
        return false;
    }
    for op in found.saves {
        if fd.obank().get(op).is_some_and(|o| o.get_parent().is_some()) {
            fd.op_destroy(op);
        }
    }
    retire_leftovers(fd, &leftovers);
    fd.kuna_vararg_save = true;
    fd.kuna_vararg_layout = Some(named);
    true
}

/// Names `<stdarg.h>` declares, which a recovered function or callee of the same name
/// would meet in an export that includes it for a folded function's `va_list`.
pub const STDARG_NAMES: [&str; 5] = ["va_start", "va_arg", "va_end", "va_copy", "va_list"];

/// Why a matched prologue must keep its stores although it matched, checked before
/// any store is removed: a locked prototype without `...` cannot take the variadic
/// signature the op's printed `va_start` needs, and an export that includes
/// `<stdarg.h>` for the fold cannot also hold this function or one of its callees
/// under a name that header defines. The export's own names are checked too: the
/// header is shared, so one function named like a stdarg macro anywhere in the
/// export makes every fold in it refuse, and the header then leaves stdarg out.
fn refusal(fd: &Funcdata) -> Option<String> {
    let proto = fd.get_func_proto();
    if proto.is_input_locked() && !proto.is_dotdotdot() {
        return Some("its prototype is locked without `...`".to_string());
    }
    if let Some(name) = &fd.get_arch().kuna_stdarg_clash {
        return Some(format!("the program holds a function named `{name}`, which <stdarg.h> defines"));
    }
    let clash = |name: &str| STDARG_NAMES.contains(&name);
    if clash(fd.get_name()) {
        return Some(format!("the function is named `{}`, which <stdarg.h> defines", fd.get_name()));
    }
    for op in fd.obank().iter_alive() {
        let Some(i) = fd.get_call_specs_index(op) else { continue };
        let name = fd.get_call_specs(i).get_name();
        if clash(name) {
            return Some(format!("it calls `{name}`, which <stdarg.h> defines"));
        }
    }
    None
}

/// `vectors` stands in the `va_start` op for a layout that saves no vector
/// register, which names none to the prototype.
const NO_VECTORS: u64 = 0xff;

/// Rewrite the store of `__stack` as `va_start(&ap, first, vectors)`, an op that
/// writes the 32 bytes of the object, so a later copy of the list reads it, and
/// destroy the stores of the other fields once the object is defined. `first` and
/// `vectors` are the named general and vector registers the matched layout proves:
/// the printed prototype must hold them for a recompiled `va_start` to rebuild the
/// offsets. Reports whether the rewrite completed; the stores stay when it did not.
fn start_site(
    fd: &mut Funcdata,
    init: VaStart,
    stack: &std::rc::Rc<kuna_base::space::AddrSpace>,
    first: u32,
    vectors: Option<u32>,
) -> bool {
    let index = fd.new_constant(4, BUILTIN_VA_START as u64);
    let named = fd.new_constant(4, u64::from(first));
    let vector = fd.new_constant(4, vectors.map_or(NO_VECTORS, u64::from));
    let callother = crate::typeop::type_op_for(OpCode::CPUI_CALLOTHER);
    fd.op_set_opcode(init.site, callother);
    fd.op_remove_input(init.site, 2);
    if fd.op_set_input(init.site, index, 0).is_err()
        || fd.op_insert_input(init.site, named, 2).is_err()
        || fd.op_insert_input(init.site, vector, 3).is_err()
    {
        return false;
    }
    let addr = Address::new(stack.clone(), stack.wrap_offset(init.at as u64));
    if fd.new_varnode_out(VA_LIST_SIZE as int4, &addr, init.site).is_err() {
        return false;
    }
    for op in init.rest {
        fd.op_destroy(op);
    }
    true
}

/// What [`find_aapcs64`] matched: the register saves, the named registers its
/// layout proves, and every `va_list` initialisation whose fields the saves back.
struct Found {
    saves: Vec<OpId>,
    va_lists: Vec<VaStart>,
    first: u32,
    vectors: Option<u32>,
    leftovers: Vec<(OpId, VarnodeId)>,
}

/// One `va_start`: `site` is the store of `__stack`, which becomes the op, `gr`
/// the store of `__gr_top`, `rest` the stores of the other fields, and `at` the
/// object's frame offset.
struct VaStart {
    site: OpId,
    gr: OpId,
    rest: Vec<OpId>,
    at: i64,
}

/// Is `op` the `va_start` [`start_site`] made: a CALLOTHER of the built-in with
/// the object's address and the two named counts.
pub(crate) fn is_va_start(fd: &Funcdata, op: OpId) -> bool {
    fd.obank().get(op).is_some_and(|o| {
        o.code() == OpCode::CPUI_CALLOTHER
            && o.num_input() == 4
            && o.get_in(0).and_then(|v| constant(fd, v)) == Some(BUILTIN_VA_START as u64)
    })
}

/// The type of the object `va_start` writes: the 32-byte symbol already mapped at
/// the object (a debug-info `va_list`), so the type pass inserts no cast and the
/// op stays a statement, else four unsigned 8-byte words.
pub(crate) fn output_type(fd: &Funcdata, op: OpId) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    if !is_va_start(fd, op) {
        return None;
    }
    let o = fd.obank().get(op)?;
    if let Some(out) = o.get_out().and_then(|v| fd.vbank().get(v)) {
        let held = fd
            .get_scope_local()
            .and_then(|lm| lm.query_container(out.get_addr(), VA_LIST_SIZE as int4, o.get_addr()))
            .filter(|e| e.first == out.get_offset() && e.size == VA_LIST_SIZE as int4);
        if let Some(e) = held {
            return Some(e.sym_type);
        }
    }
    let types = fd.get_arch().types()?;
    object_type(&*types)
}

/// The `va_list` object when no symbol types it: four unsigned 8-byte words, the
/// units its copy moves.
fn object_type<T: crate::dtype::TypeFactory + ?Sized>(types: &T) -> Option<std::rc::Rc<crate::dtype::Datatype>> {
    let word = types.get_base(8, crate::dtype::type_metatype::TYPE_UINT).ok()?;
    types.get_type_array((VA_LIST_SIZE / 8) as int4, word).ok()
}

/// The `va_list` objects that `copies` hold: the copied words, `(offset,
/// size)` in offset order, joined into runs of contiguous bytes, each word
/// starting where the run so far ends. A run a whole number of objects long
/// holds one at each multiple of `VA_LIST_SIZE` from its start. Offsets are
/// taken in the space's own arithmetic, so a run that ends at a 64-bit
/// stack's base (its last word at -8, 0xffff_ffff_ffff_fff8) does not pass
/// `u64::MAX`.
fn va_list_words(space: &AddrSpace, copies: &[(u64, u64)]) -> Vec<u64> {
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for &(offset, size) in copies {
        match runs.last_mut() {
            Some((start, len)) if offset == space.wrap_offset(start.wrapping_add(*len)) => *len += size,
            _ => runs.push((offset, size)),
        }
    }
    let object = VA_LIST_SIZE as u64;
    runs.into_iter()
        .filter(|&(_, len)| len % object == 0)
        .flat_map(|(start, len)| (0..len / object).map(move |k| space.wrap_offset(start.wrapping_add(k * object))))
        .collect()
}

/// Frame objects of a folded function: the `va_list` each `va_start` defines and
/// every copy of it (or of a copy) the body fills one word at a time, which is
/// handed on as a whole. Each 32-byte run of copied words is its own object, so a
/// list `va_copy`'d and handed on twice has three. Each is one 32-byte array hint,
/// so the C declares 32-byte objects, not the halves `ldp`/`stp` happen to touch.
/// A hint some other evidence locked stays.
pub(crate) fn coalesce(
    fd: &Funcdata,
    state: &mut crate::varmap::MapState,
    space: &std::rc::Rc<kuna_base::space::AddrSpace>,
) {
    use crate::varmap::{RangeType, SHARED_STORAGE, TYPELOCK};
    if !fd.kuna_vararg_save {
        return;
    }
    let Some(types) = fd.get_arch().types() else { return };
    let Some(array) = object_type(&*types) else { return };
    let in_stack = |vn: VarnodeId| {
        fd.vbank().get(vn).filter(|v| v.get_addr().get_space().is_some_and(|s| s.get_index() == space.get_index()))
    };
    let objects: Vec<u64> = fd
        .obank()
        .iter_alive()
        .filter(|&op| is_va_start(fd, op))
        .filter_map(|op| in_stack(fd.obank().get(op)?.get_out()?).map(|v| v.get_offset()))
        .collect();
    let mut targets: Vec<u64> = objects.clone();
    let mut next_source = 0;
    while next_source < targets.len() {
        let at = targets[next_source];
        next_source += 1;
        let inside = |off: u64| space.wrap_offset(off.wrapping_sub(at)) < VA_LIST_SIZE as u64;
        let mut copies: Vec<(u64, u64)> = Vec::new();
        for op in fd.obank().iter_alive() {
            let Some(o) = fd.obank().get(op) else { continue };
            if !matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE) {
                continue;
            }
            let (Some(src), Some(dst)) = (o.get_in(0).and_then(in_stack), o.get_out().and_then(in_stack)) else {
                continue;
            };
            if inside(src.get_offset()) && !inside(dst.get_offset()) && !targets.contains(&dst.get_offset()) {
                copies.push((dst.get_offset(), dst.get_size() as u64));
            }
        }
        copies.sort_unstable();
        copies.dedup();
        for word in va_list_words(space, &copies) {
            if !targets.contains(&word) {
                targets.push(word);
            }
        }
    }
    for at in targets {
        let lo = kuna_base::address::sign_extend(at as i64, space.get_addr_size() as int4 * 8 - 1);
        let hi = lo + VA_LIST_SIZE;
        let overlaps = |h: &crate::varmap::RangeHint| h.sstart < hi && h.sstart + h.size as i64 > lo;
        if !state.covers(at, VA_LIST_SIZE as int4)
            || state.hints_mut().iter().any(|h| overlaps(h) && h.flags & (TYPELOCK | SHARED_STORAGE) != 0)
        {
            continue;
        }
        state.hints_mut().retain(|h| !overlaps(h));
        state.add_range_pub(at, Some(std::rc::Rc::clone(&array)), 0, RangeType::Fixed, -1);
    }
}

/// The named registers of a folded function's `va_start` ops: how many general
/// and, when its layout saves vector registers, how many vector ones. Both come
/// from the matched layout, not the recovered prototype.
fn named_layout(fd: &Funcdata) -> Option<(u32, Option<u32>)> {
    fd.obank().iter_alive().find_map(|op| {
        if !is_va_start(fd, op) {
            return None;
        }
        let o = fd.obank().get(op)?;
        let vectors = constant(fd, o.get_in(3)?)?;
        Some((constant(fd, o.get_in(2)?)? as u32, (vectors != NO_VECTORS).then_some(vectors as u32)))
    })
}

/// Make each register `va_start` names an active trial of the function's own
/// input recovery, so a named parameter the body never reads stays in the
/// prototype: a recompiled `va_start` counts the prototype's registers. Where
/// the prologue matched but was not folded ([`mark_unnamed`]), the same holds
/// for the registers below the first one each save area stores: the compiler
/// starts a save at the first unnamed register, so the ones before it are
/// named. A file with no save area proves nothing (gcc saves none of a file
/// `va_arg` never reads), and none of its registers is made a parameter.
pub(crate) fn mark_named(fd: &Funcdata, active: &mut ParamActive) {
    let (gps, vrs) = arg_registers(fd);
    let named: Vec<&str> = if fd.kuna_vararg_save {
        let Some((first, vectors)) = named_layout(fd) else { return };
        (0..first as usize).map(|k| AAPCS_GP[k]).chain((0..vectors.unwrap_or(0) as usize).map(|j| AAPCS_VR[j])).collect()
    } else if let Some((gp, vectors)) = fd.kuna_vararg_named {
        let proven = |n: u32, len: usize| if (n as usize) < len { n as usize } else { 0 };
        gps[..proven(gp, gps.len())].iter().chain(&vrs[..proven(vectors, vrs.len())]).copied().collect()
    } else {
        return;
    };
    let Some(lookup) = fd.get_arch().manage().register_lookup() else { return };
    for name in named {
        let Some(r) = lookup.probe_register(name) else { continue };
        let Some(space) = r.space.clone() else { continue };
        let (addr, size) = (Address::new(space, r.offset), 8);
        if !fd.get_func_proto().possible_input_param(&addr, size) {
            continue;
        }
        let mut covered = false;
        for i in 0..active.get_num_trials() {
            let t = active.get_trial(i);
            let (a, n) = (t.get_address(), t.get_size());
            let same = a.get_space().map(|s| s.get_index()) == addr.get_space().map(|s| s.get_index());
            if same && a.get_offset() < addr.get_offset() + size as u64 && addr.get_offset() < a.get_offset() + n as u64 {
                covered = true;
                if !t.is_active() {
                    active.get_trial_mut(i).mark_active();
                }
            }
        }
        if !covered {
            let slot = active.get_num_trials();
            active.register_trial(&addr, size);
            let t = active.get_trial_mut(slot);
            t.mark_unref();
            t.mark_active();
        }
    }
}

/// Give the recovered prototype of a folded function its `...`, and of one
/// whose prologue matched but could not be folded ([`mark_unnamed`]).
pub(crate) fn mark_variadic(fd: &mut Funcdata) {
    if (fd.kuna_vararg_save || fd.kuna_vararg_named.is_some()) && !fd.get_func_proto().is_input_locked() {
        fd.get_func_proto_mut().set_dotdotdot(true);
    }
    judge_named_stack(fd);
}

/// Keep the registers a matched register-save prologue saves past the named
/// parameters out of the function's own parameter list, where the fold was
/// refused: the body may read the saves, or hand the save area to a call the
/// run cannot see, so they stay, but they are the variadic arguments a caller
/// may have filled, not parameters. libtiff `TIFFErrorExtR(tif,module,fmt,...)`
/// leaves `rcx` holding the save area at its error handler's call, which no
/// callee read proves harmless, and it printed fourteen parameters, the eight
/// `xmm` registers first, so every call bound `tif` to a `double`. The saves
/// now read the registers as unnamed inputs (`in_XMM0_Qa`) and the prototype
/// is the named ones and `...`.
pub(crate) fn mark_unnamed(fd: &Funcdata, active: &mut ParamActive) {
    let Some((gp, vectors)) = fd.kuna_vararg_named else { return };
    let (gps, vrs) = arg_registers(fd);
    let mut unnamed: Vec<Reg> = gps.iter().skip(gp as usize).chain(vrs.iter().skip(vectors as usize)).filter_map(|n| register(fd, n)).collect();
    if !fd.get_arch().vararg_save_aapcs64 {
        unnamed.extend(register(fd, "RAX"));
    }
    for i in 0..active.get_num_trials() {
        let t = active.get_trial(i);
        let (a, n) = (t.get_address(), t.get_size());
        let hit = unnamed.iter().any(|r| {
            a.get_space().is_some_and(|s| s.get_index() as usize == r.space)
                && a.get_offset() < r.offset + r.size as u64
                && r.offset < a.get_offset() + n as u64
        });
        if hit {
            active.get_trial_mut(i).mark_no_use();
        }
    }
}

/// Which register files, general and vector, the prototype `proto` of a
/// variadic function may lack named registers of. A file's named registers are
/// the ones below the first its save area stores (`kuna_vararg_layout`), and
/// the file is whole where `proto` takes each of them, or every register of the
/// file. A file with no save area proves nothing (gcc saves none of a file
/// `va_arg` never reads), and where no prologue matched neither file is known:
/// a call's argument in such a file may be a named parameter the list lacks.
pub(crate) fn unproven_files(fd: &Funcdata, proto: &crate::fspec::FuncProto) -> (bool, bool) {
    let Some((gp, vectors)) = fd.kuna_vararg_layout else { return (true, true) };
    let (gps, vrs) = arg_registers(fd);
    let takes = |name: &str| {
        register(fd, name).is_some_and(|r| {
            (0..proto.num_params()).filter_map(|i| proto.get_param(i)).any(|p| {
                let a = p.get_address();
                a.get_space().is_some_and(|s| s.get_index() as usize == r.space)
                    && a.get_offset() < r.offset.saturating_add(r.size.max(0) as u64)
                    && r.offset < a.get_offset().saturating_add(p.get_size().max(0) as u64)
            })
        })
    };
    let whole = |k: u32, regs: &[&str]| {
        let k = k as usize;
        (k < regs.len() && regs[..k].iter().all(|n| takes(n))) || regs.iter().all(|n| takes(n))
    };
    (!whole(gp, gps), !whole(vectors, vrs))
}

/// How many general and how many vector registers hold named parameters, as
/// a matched prologue proves it: the registers below the first one each save
/// area stores (`kuna_vararg_layout`). `None` for a file with no save area,
/// which proves nothing (gcc saves none of a file `va_arg` never reads), and for
/// both where no prologue matched.
pub(crate) fn named_counts(fd: &Funcdata) -> (Option<u32>, Option<u32>) {
    let Some((gp, vectors)) = fd.kuna_vararg_layout else { return (None, None) };
    let (gps, vrs) = arg_registers(fd);
    (((gp as usize) < gps.len()).then_some(gp), ((vectors as usize) < vrs.len()).then_some(vectors))
}

/// The general and the vector argument registers, in order, of the convention
/// whose save prologue the function matched: AAPCS64's or SysV x86-64's.
fn arg_registers(fd: &Funcdata) -> (&'static [&'static str], &'static [&'static str]) {
    if fd.get_arch().vararg_save_aapcs64 {
        (&AAPCS_GP, &AAPCS_VR)
    } else {
        (&GP_ARGS, &XMM_ARGS)
    }
}

fn register(fd: &Funcdata, name: &str) -> Option<Reg> {
    let r = fd
        .get_arch()
        .manage()
        .register_lookup()?
        .probe_register(name)?;
    Some(Reg {
        space: r.space?.get_index() as usize,
        offset: r.offset,
        size: r.size as int4,
    })
}

fn is_reg(fd: &Funcdata, vn: VarnodeId, reg: &Reg) -> bool {
    fd.vbank().get(vn).is_some_and(|v| {
        v.get_space().get_index() as usize == reg.space
            && v.get_offset() == reg.offset
            && v.get_size() == reg.size
    })
}

fn def(fd: &Funcdata, vn: VarnodeId) -> Option<&crate::op::PcodeOp> {
    fd.vbank()
        .get(vn)?
        .get_def()
        .and_then(|d| fd.obank().get(d))
}

fn constant(fd: &Funcdata, vn: VarnodeId) -> Option<u64> {
    fd.vbank()
        .get(vn)
        .filter(|v| v.is_constant())
        .map(|v| v.get_offset())
}

/// The incoming register `vn` holds, through copies and a reload of the
/// slot an earlier store of its block wrote (`push %rax; pop %rax`, which gcc
/// puts in front of a no-return variadic function's prologue).
fn incoming(fd: &Funcdata, mut vn: VarnodeId) -> Option<VarnodeId> {
    for _ in 0..4 {
        let v = fd.vbank().get(vn)?;
        if v.is_input() {
            return Some(vn);
        }
        let op = v.get_def()?;
        let o = fd.obank().get(op)?;
        vn = match o.code() {
            OpCode::CPUI_COPY => o.get_in(0)?,
            OpCode::CPUI_LOAD => reloaded(fd, op)?,
            _ => return None,
        };
    }
    None
}

/// The value the `LOAD` `op` reads back: the value of the last `STORE` before
/// it in its block through the same address value, with no call between.
fn reloaded(fd: &Funcdata, op: OpId) -> Option<VarnodeId> {
    let addr = fd.obank().get(op)?.get_in(1)?;
    let mut cur = fd.op_previous_op(op);
    while let Some(prev) = cur {
        let o = fd.obank().get(prev)?;
        match o.code() {
            OpCode::CPUI_STORE => {
                return if o.get_in(1)? == addr {
                    o.get_in(2)
                } else {
                    None
                }
            }
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => return None,
            _ => {}
        }
        cur = fd.op_previous_op(prev);
    }
    None
}

/// Is `vn` the incoming `al`: the input itself, or the low byte of the
/// incoming `rax`/`eax`?
fn incoming_al(fd: &Funcdata, vn: VarnodeId, al: &Reg) -> bool {
    if incoming(fd, vn).is_some_and(|v| is_reg(fd, v, al)) {
        return true;
    }
    let Some(op) = def(fd, vn) else { return false };
    if op.code() != OpCode::CPUI_SUBPIECE || op.get_in(1).and_then(|c| constant(fd, c)) != Some(0) {
        return false;
    }
    op.get_in(0)
        .and_then(|w| incoming(fd, w))
        .and_then(|w| fd.vbank().get(w))
        .is_some_and(|w| {
            w.get_space().get_index() as usize == al.space && w.get_offset() == al.offset
        })
}

/// Is `cond` the zero flag of `test %al,%al` on the incoming `al`?
fn al_is_zero(fd: &Funcdata, cond: VarnodeId, al: &Reg) -> bool {
    let Some(eq) = def(fd, cond) else {
        return false;
    };
    if eq.code() != OpCode::CPUI_INT_EQUAL {
        return false;
    }
    let (Some(a), Some(b)) = (eq.get_in(0), eq.get_in(1)) else {
        return false;
    };
    let tested = match (constant(fd, a), constant(fd, b)) {
        (_, Some(0)) => a,
        (Some(0), _) => b,
        _ => return false,
    };
    let Some(and) = def(fd, tested) else {
        return false;
    };
    and.code() == OpCode::CPUI_INT_AND
        && (0..2).all(|i| and.get_in(i).is_some_and(|x| incoming_al(fd, x, al)))
}

/// The frame offsets a value may hold, as the entry stack pointer plus each.
/// `wide` marks a value that took more than [`OFFSET_CAP`] of them (a pointer
/// stepped around a loop); `at` keeps the ones seen before that.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Offsets {
    at: Vec<i64>,
    wide: bool,
}

impl Offsets {
    fn shifted(&self, by: i64) -> Offsets {
        Offsets {
            at: self.at.iter().map(|a| a.wrapping_add(by)).collect(),
            wide: self.wide,
        }
    }

    fn merge(&mut self, other: &Offsets) -> bool {
        let mut changed = false;
        if other.wide && !self.wide {
            self.wide = true;
            changed = true;
        }
        if self.wide {
            return changed;
        }
        for &a in &other.at {
            if !self.at.contains(&a) {
                self.at.push(a);
                changed = true;
            }
        }
        if self.at.len() > OFFSET_CAP {
            self.wide = true;
        }
        changed
    }

    fn single(&self) -> Option<i64> {
        match self.at.as_slice() {
            [a] if !self.wide => Some(*a),
            _ => None,
        }
    }
}

/// Every value holding the entry stack pointer plus a constant, followed
/// forward from the stack pointer through copies, constant additions and
/// subtractions, phis and indirect effects, and every other read of one:
/// `(value, op, input slot)`.
struct Frame {
    values: HashMap<VarnodeId, Offsets>,
    uses: Vec<(VarnodeId, OpId, int4)>,
}

fn frame(fd: &Funcdata, sp: VarnodeId) -> Option<Frame> {
    frame_with(fd, sp, constant)
}

/// A constant, also one an AArch64 instruction moves into a temporary first
/// (`add x9, sp, #0x20` adds a copied immediate before constants propagate).
fn copied_constant(fd: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let mut vn = vn;
    for _ in 0..4 {
        if let Some(c) = constant(fd, vn) {
            return Some(c);
        }
        let o = def(fd, vn)?;
        if !matches!(o.code(), OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT) {
            return None;
        }
        let input = o.get_in(0)?;
        if o.code() == OpCode::CPUI_INT_SEXT {
            let (from, to) = (fd.vbank().get(input)?.get_size(), fd.vbank().get(o.get_out()?)?.get_size());
            let c = constant(fd, input)?;
            let bits = 8 * from as u32;
            let signed = ((c << (64 - bits)) as i64) >> (64 - bits);
            return (to <= 8).then_some(signed as u64);
        }
        vn = input;
    }
    None
}

/// The constant a `va_list` offset store writes: gcc's `mov wN, #imm` writes all
/// of `xN`, and the `stp wN, wM` after it reads `wN` through the `SUBPIECE`
/// heritage puts between them; the caller masks the value to the store's size.
fn stored_constant(fd: &Funcdata, vn: VarnodeId) -> Option<u64> {
    let mut vn = vn;
    for _ in 0..4 {
        if let Some(c) = copied_constant(fd, vn) {
            return Some(c);
        }
        let o = def(fd, vn)?;
        vn = match o.code() {
            OpCode::CPUI_COPY => o.get_in(0)?,
            OpCode::CPUI_SUBPIECE if o.get_in(1).and_then(|c| constant(fd, c)) == Some(0) => o.get_in(0)?,
            _ => return None,
        };
    }
    None
}

fn frame_with(fd: &Funcdata, sp: VarnodeId, constant: fn(&Funcdata, VarnodeId) -> Option<u64>) -> Option<Frame> {
    let mut values: HashMap<VarnodeId, Offsets> = HashMap::new();
    values.insert(
        sp,
        Offsets {
            at: vec![0],
            wide: false,
        },
    );
    let mut uses: HashSet<(VarnodeId, OpId, int4)> = HashSet::new();
    let mut work = vec![sp];
    while let Some(vn) = work.pop() {
        if values.len() > VALUE_CAP {
            return None;
        }
        let cur = values.get(&vn)?.clone();
        let readers: Vec<OpId> = fd.vbank().get(vn)?.descend_iter().collect();
        for op in readers {
            let Some(o) = fd.obank().get(op) else {
                continue;
            };
            for slot in (0..o.num_input()).filter(|&i| o.get_in(i) == Some(vn)) {
                let other = |i: int4| o.get_in(i).and_then(|x| constant(fd, x));
                let next = match o.code() {
                    OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL => Some(cur.clone()),
                    OpCode::CPUI_INDIRECT if slot == 0 => Some(cur.clone()),
                    OpCode::CPUI_INT_ADD => other(1 - slot).map(|c| cur.shifted(c as i64)),
                    OpCode::CPUI_INT_SUB if slot == 0 => {
                        other(1).map(|c| cur.shifted((c as i64).wrapping_neg()))
                    }
                    _ => None,
                };
                match (next, o.get_out()) {
                    (Some(next), Some(out)) => {
                        if values.entry(out).or_default().merge(&next) {
                            work.push(out);
                        }
                    }
                    _ => {
                        uses.insert((vn, op, slot));
                    }
                }
            }
        }
    }
    let mut uses: Vec<_> = uses.into_iter().collect();
    uses.sort_unstable();
    Some(Frame { values, uses })
}

/// A `STORE` of an incoming register: its address operand and the register.
fn store_of_incoming(fd: &Funcdata, op: OpId) -> Option<(VarnodeId, VarnodeId)> {
    let o = fd.obank().get(op)?;
    if o.code() != OpCode::CPUI_STORE {
        return None;
    }
    Some((o.get_in(1)?, incoming(fd, o.get_in(2)?)?))
}

/// The xmm save block: `(register index, frame offset)` of each store, when
/// the block holds nothing else.
fn xmm_saves(fd: &Funcdata, fr: &Frame, block: BlockId, xmm: &[Reg]) -> Option<Vec<(u32, i64)>> {
    let mut saves = Vec::new();
    for op in fd.bb_ops(block) {
        let o = fd.obank().get(op)?;
        match o.code() {
            OpCode::CPUI_STORE => {
                let (addr, reg) = store_of_incoming(fd, op)?;
                let j = xmm.iter().position(|r| is_reg(fd, reg, r))? as u32;
                saves.push((j, fr.values.get(&addr)?.single()?));
            }
            OpCode::CPUI_INDIRECT => {}
            OpCode::CPUI_COPY | OpCode::CPUI_INT_ADD => {
                let out = fd.vbank().get(o.get_out()?)?;
                if out.get_space().get_type() != spacetype::IPTR_INTERNAL {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(saves)
}

/// Does the guard's skipped successor look like the xmm save block?  Checked
/// before [`frame`] runs, so a function without the prologue pays nothing.
fn xmm_block_shape(fd: &Funcdata, block: BlockId, xmm: &[Reg]) -> bool {
    let ops = fd.bb_ops(block);
    !ops.is_empty()
        && ops
            .iter()
            .all(|&op| match fd.obank().get(op).map(|o| o.code()) {
                Some(OpCode::CPUI_STORE) => store_of_incoming(fd, op)
                    .is_some_and(|(_, reg)| xmm.iter().any(|r| is_reg(fd, reg, r))),
                Some(OpCode::CPUI_INDIRECT | OpCode::CPUI_COPY | OpCode::CPUI_INT_ADD) => true,
                _ => false,
            })
}

/// The blocks whose stores may be the general-register saves: the guard and
/// the straight line of blocks that reaches it from the entry.
fn prologue_blocks(fd: &Funcdata, guard: BlockId) -> Vec<BlockId> {
    let blocks = fd.bblocks_ref();
    let mut chain = vec![guard];
    let mut cur = guard;
    while blocks.block(cur).size_in() == 1 && chain.len() < 8 {
        let pred = blocks.block(cur).get_in(0);
        if blocks.block(pred).size_out() != 1 || chain.contains(&pred) {
            break;
        }
        chain.push(pred);
        cur = pred;
    }
    chain
}

/// Does the body read the save area at `area`, whose saved slots are
/// `saved`, itself?  See the module notes for what counts.
fn body_reads_save_area(
    fd: &Funcdata,
    fr: &Frame,
    sp: VarnodeId,
    area: i64,
    saved: &[(i64, i64)],
) -> bool {
    let sp_addr = fd.vbank().get(sp).map(|v| v.get_addr().clone());
    let mut fields: Vec<(i64, i64)> = Vec::new();
    let mut loads: Vec<(&Offsets, i64)> = Vec::new();
    for &(vn, op, slot) in &fr.uses {
        let Some(o) = fd.obank().get(op) else {
            continue;
        };
        let offsets = &fr.values[&vn];
        let to_base = offsets.at.contains(&area);
        let to_saved = offsets.at.iter().any(|&a| overlaps(a, 1, saved));
        match (o.code(), slot) {
            (OpCode::CPUI_STORE, 1) => continue,
            (OpCode::CPUI_STORE, 2) if to_base && !to_saved => {
                let field = o
                    .get_in(1)
                    .and_then(|a| fr.values.get(&a))
                    .and_then(|a| a.single());
                match field {
                    Some(f) => fields.push((f - VA_LIST_HEAD, f + VA_LIST_FIELD)),
                    None => return true,
                }
                continue;
            }
            (OpCode::CPUI_INT_AND, _)
                if o.get_out()
                    .and_then(|v| fd.vbank().get(v))
                    .map(|v| v.get_addr().clone())
                    == sp_addr =>
            {
                return true;
            }
            _ => {}
        }
        if (to_base || to_saved) && carries_pointer(fd, o) {
            return true;
        }
        if o.code() == OpCode::CPUI_LOAD && slot == 1 {
            let size = o
                .get_out()
                .and_then(|v| fd.vbank().get(v))
                .map_or(1, |v| v.get_size()) as i64;
            loads.push((offsets, size));
        }
    }
    loads.into_iter().any(|(offsets, size)| {
        offsets
            .at
            .iter()
            .any(|&a| overlaps(a, size, saved) || overlaps(a, size, &fields))
    })
}

/// The bound below which a constant mask leaves only a narrow piece of a value.
const NARROW_MASK: u64 = 0x1_0000;

/// Can `op` read memory through, hand on or compute a further pointer from
/// a pointer input?  A flag, a comparison or a narrow piece of a 64-bit stack
/// address (`xor %eax,%eax` reads the `eax` half of a `rax` that holds one)
/// cannot, nor can a mask by a constant below [`NARROW_MASK`]: the parity flag
/// of `sub $0xd0,%rsp` is `popcount(rsp & 0xff)`, which clang's frame, whose
/// stack pointer is the save area itself, otherwise counted as the area
/// handed on.
fn carries_pointer(fd: &Funcdata, op: &crate::op::PcodeOp) -> bool {
    if op.code() == OpCode::CPUI_INT_AND
        && (0..op.num_input()).any(|i| op.get_in(i).and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.is_constant() && v.get_offset() < NARROW_MASK))
    {
        return false;
    }
    matches!(
        op.code(),
        OpCode::CPUI_LOAD
            | OpCode::CPUI_STORE
            | OpCode::CPUI_CALL
            | OpCode::CPUI_CALLIND
            | OpCode::CPUI_CALLOTHER
            | OpCode::CPUI_RETURN
            | OpCode::CPUI_BRANCHIND
    ) || op
        .get_out()
        .and_then(|v| fd.vbank().get(v))
        .is_some_and(|v| v.get_size() >= 8)
}

/// The save area `R` of the sorted xmm stores `(j, frame offset)`, when they
/// are the registers `m..m+c-1` at `R + 48 + 16*j`.
fn save_area(saves: &[(u32, i64)]) -> Option<i64> {
    let &(first, at) = saves.first()?;
    let area = at - GP_AREA - 16 * first as i64;
    contiguous(saves.iter().map(|&(j, _)| j))
        .then_some(area)
        .filter(|_| {
            saves
                .iter()
                .all(|&(j, off)| off == area + GP_AREA + 16 * j as i64)
        })
}

/// Are the sorted register indices consecutive?
fn contiguous(regs: impl Iterator<Item = u32>) -> bool {
    let regs: Vec<u32> = regs.collect();
    regs.windows(2).all(|w| w[1] == w[0] + 1)
}

/// Does `[at, at + size)` overlap one of the `[lo, hi)` slots?
fn overlaps(at: i64, size: i64, slots: &[(i64, i64)]) -> bool {
    slots.iter().any(|&(lo, hi)| at < hi && lo < at + size)
}

/// The System V prologue of `fd`, and the general registers its `va_list` states as named
/// ([`sysv_named_general`]).
fn find(fd: &Funcdata) -> Option<(Match<Plan>, Vec<Address>)> {
    let al = register(fd, "AL")?;
    let xmm: Vec<Reg> = XMM_ARGS
        .iter()
        .map(|n| register(fd, n))
        .collect::<Option<_>>()?;
    let blocks = fd.bblocks_ref();
    let candidate = (0..fd.bblocks_get_size())
        .map(|i| fd.bblocks_get_block(i))
        .find(|&guard| {
            let g = blocks.block(guard);
            if g.size_out() != 2 || g.get_flip_path() {
                return false;
            }
            let Some(tail) = fd.bb_op_tail(guard).and_then(|t| fd.obank().get(t)) else {
                return false;
            };
            if tail.code() != OpCode::CPUI_CBRANCH
                || !tail.get_in(1).is_some_and(|c| al_is_zero(fd, c, &al))
            {
                return false;
            }
            let (save_block, join) = (g.get_false_out(), g.get_true_out());
            let s = blocks.block(save_block);
            s.size_in() == 1
                && s.size_out() == 1
                && s.get_out(0) == join
                && blocks.block(join).size_in() == 2
                && xmm_block_shape(fd, save_block, &xmm)
        })?;
    let gp: Vec<Reg> = GP_ARGS
        .iter()
        .map(|n| register(fd, n))
        .collect::<Option<_>>()?;
    let stack = fd.get_arch().manage().get_stack_space()?.clone();
    let sp = fd.find_spacebase_input(&stack)?;
    if fd.vbank().get(sp)?.get_size() != 8 {
        return None;
    }
    let fr = frame(fd, sp)?;
    let save_block = blocks.block(candidate).get_false_out();
    let mut xmm_saves = xmm_saves(fd, &fr, save_block, &xmm)?;
    xmm_saves.sort_unstable();
    let area = save_area(&xmm_saves)?;
    let mut gp_saves: Vec<(u32, OpId)> = Vec::new();
    for block in prologue_blocks(fd, candidate) {
        for op in fd.bb_ops(block) {
            let Some((addr, reg)) = store_of_incoming(fd, op) else {
                continue;
            };
            let Some(k) = gp.iter().position(|r| is_reg(fd, reg, r)) else {
                continue;
            };
            if fr.values.get(&addr).and_then(|a| a.single()) == Some(area + 8 * k as i64) {
                gp_saves.push((k as u32, op));
            }
        }
    }
    gp_saves.sort_unstable();
    if !contiguous(gp_saves.iter().map(|&(k, _)| k)) {
        return None;
    }
    let mut saved: Vec<(i64, i64)> = gp_saves
        .iter()
        .map(|&(k, _)| (area + 8 * k as i64, area + 8 * k as i64 + 8))
        .collect();
    saved.extend(xmm_saves.iter().map(|&(_, off)| (off, off + 16)));
    let gp_first = gp_saves.first().map_or(GP_ARGS.len() as u32, |&(k, _)| k);
    let vectors = xmm_saves.first().map_or(XMM_ARGS.len() as u32, |&(j, _)| j);
    let named_stack = sysv_named_stack_bytes(fd, &fr, area);
    let named_general = sysv_named_general(fd, &fr, area);
    if body_reads_save_area(fd, &fr, sp, area, &saved) {
        return Some((Match::Named(gp_first, vectors, named_stack), named_general));
    }
    #[cfg(feature = "semcheck-hooks")]
    crate::kuna_semcheck_hooks::varargs_matched(fd, area, gp_saves.iter().map(|s| s.0), &xmm_saves);
    let plan = Plan {
        guard: candidate,
        edge: blocks.block(candidate).get_out_index(save_block),
        gp_stores: gp_saves.into_iter().map(|(_, op)| op).collect(),
        named: (gp_first, vectors),
        named_stack,
    };
    Some((Match::Fold(plan), named_general))
}

/// The general registers that hold named parameters, as every `va_list` initialisation on
/// the save area `area` states them: `gp_offset`, the four bytes [`VA_LIST_HEAD`] bytes
/// before the field `reg_save_area` that `area` is stored in, is eight for each. None where
/// two of them differ or no constant is stored there.
fn sysv_named_general(fd: &Funcdata, fr: &Frame, area: i64) -> Vec<Address> {
    let offset = |vn: VarnodeId| fr.values.get(&vn).and_then(|a| a.single());
    let stores: Vec<(i64, VarnodeId)> = fr.uses.iter().filter(|&&(_, _, slot)| slot == 1).filter_map(|&(at, op, _)| {
        let o = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_STORE)?;
        Some((offset(at)?, o.get_in(2)?))
    }).collect();
    let counts: HashSet<Option<u64>> = stores
        .iter()
        .filter(|&&(_, value)| offset(value) == Some(area))
        .map(|&(field, _)| {
            let &(_, head) = stores.iter().find(|&&(at, _)| at.checked_add(VA_LIST_HEAD) == Some(field))?;
            copied_constant(fd, head).map(|c| c & 0xffff_ffff)
        })
        .collect();
    let bytes = match counts.into_iter().collect::<Vec<_>>()[..] {
        [Some(bytes)] if bytes % 8 == 0 && bytes <= 8 * GP_ARGS.len() as u64 => bytes,
        _ => return Vec::new(),
    };
    let address = |name: &&str| {
        let r = fd.get_arch().manage().register_lookup()?.probe_register(name)?;
        Some(Address::new(r.space?, r.offset))
    };
    GP_ARGS[..(bytes / 8) as usize].iter().filter_map(address).collect()
}

/// The bytes of named arguments on the stack that a System V `va_list`
/// initialisation states: a store into a field (`overflow_arg_area`) of the
/// entry stack pointer plus 8 (the return address) plus those bytes, whose next
/// word is stored the save area `area` itself (`reg_save_area`).
fn sysv_named_stack_bytes(fd: &Funcdata, fr: &Frame, area: i64) -> Option<i64> {
    let mut stored: Vec<(i64, i64)> = Vec::new();
    for &(vn, op, slot) in &fr.uses {
        if slot != 2 || !fd.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_STORE) {
            continue;
        }
        let Some(value) = fr.values.get(&vn).and_then(|a| a.single()) else { continue };
        let field = fd.obank().get(op).and_then(|o| o.get_in(1)).and_then(|a| fr.values.get(&a)).and_then(|a| a.single());
        if let Some(field) = field {
            stored.push((field, value));
        }
    }
    stored
        .iter()
        .filter(|&&(f, v)| v > 8 && stored.iter().any(|&(g, w)| f.checked_add(VA_LIST_FIELD) == Some(g) && w == area))
        .map(|&(_, v)| v - 8)
        .max()
}

/// The AAPCS64 argument registers, general and vector, in order.
const AAPCS_GP: [&str; 8] = ["x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7"];
const AAPCS_VR: [&str; 8] = ["q0", "q1", "q2", "q3", "q4", "q5", "q6", "q7"];

/// The AAPCS64 save stores: `x(n)`..`x7` at `-8 * (8 - k)` from the entry
/// stack pointer, so the general area ends at it (`__gr_top`), and, when
/// present, `q(m)`..`q7` at `vr_top - 16 * (8 - j)`, where `vr_top` is
/// the general area's size below it, rounded up to 16 (`__vr_top`). They lie
/// in the entry block or the straight line of blocks after it.
fn find_aapcs64(fd: &Funcdata) -> Option<Match<Found>> {
    let gp: Vec<Reg> = AAPCS_GP.iter().map(|n| register(fd, n)).collect::<Option<_>>()?;
    let vr: Vec<Reg> = AAPCS_VR.iter().map(|n| register(fd, n)).collect::<Option<_>>()?;
    let stack = fd.get_arch().manage().get_stack_space()?.clone();
    let sp = fd.find_spacebase_input(&stack)?;
    if fd.vbank().get(sp)?.get_size() != 8 {
        return None;
    }
    let fr = frame_with(fd, sp, copied_constant)?;
    let mut gp_saves: Vec<(u32, OpId)> = Vec::new();
    let mut vr_parts: Vec<(u32, i64, i64, OpId)> = Vec::new();
    for block in entry_line(fd) {
        for op in fd.bb_ops(block) {
            let Some((addr, reg)) = store_of_incoming(fd, op) else {
                continue;
            };
            let Some(at) = fr.values.get(&addr).and_then(|a| a.single()) else {
                continue;
            };
            if let Some(k) = gp.iter().position(|r| is_reg(fd, reg, r)) {
                if at == -8 * (8 - k as i64) {
                    gp_saves.push((k as u32, op));
                }
            } else if let Some((j, size)) = vector_part(fd, reg, &vr) {
                vr_parts.push((j, size, at, op));
            }
        }
    }
    gp_saves.sort_unstable();
    gp_saves.dedup_by_key(|&mut (k, _)| k);
    let first = gp_saves.first()?.0;
    if gp_saves.last()?.0 != 7 || !contiguous(gp_saves.iter().map(|&(k, _)| k)) {
        return None;
    }
    let vr_top = -((8 * (8 - first as i64) + 15) / 16 * 16);
    let slot = |j: u32| vr_top - 16 * (8 - j as i64);
    vr_parts.retain(|&(j, size, at, _)| at == slot(j) || (size == 8 && at == slot(j) + 8));
    let mut vr_saved: Vec<u32> = Vec::new();
    for j in 0..8u32 {
        let mut covered: Vec<(i64, i64)> = vr_parts
            .iter()
            .filter(|&&(k, _, _, _)| k == j)
            .map(|&(_, size, at, _)| (at, size))
            .collect();
        covered.sort_unstable();
        covered.dedup();
        if covered == [(slot(j), 16)] || covered == [(slot(j), 8), (slot(j) + 8, 8)] {
            vr_saved.push(j);
        }
    }
    if vr_saved.last().is_some_and(|&j| j != 7) || !contiguous(vr_saved.iter().copied()) {
        return None;
    }
    vr_parts.retain(|&(j, _, _, _)| vr_saved.contains(&j));
    let mut saved: Vec<(i64, i64)> = gp_saves.iter().map(|&(k, _)| (-8 * (8 - k as i64), -8 * (7 - k as i64))).collect();
    saved.extend(vr_saved.iter().map(|&j| (slot(j), slot(j) + 16)));
    let tops = [0, vr_top];
    let mut saves: Vec<OpId> = gp_saves.iter().map(|&(_, op)| op).collect();
    saves.extend(vr_parts.iter().map(|&(_, _, _, op)| op));
    let named = Match::Named(
        first,
        vr_saved.first().copied().unwrap_or(AAPCS_VR.len() as u32),
        named_stack_bytes(fd, &fr, &saved),
    );
    let mut leftovers: Vec<(OpId, VarnodeId)> = Vec::new();
    if aapcs64_body_reads(fd, &fr, sp, &saved, &tops, &saves, &mut leftovers) {
        return Some(named);
    }
    let gr_offs = (-8 * (8 - first as i64)) as i32 as u32;
    let vr_offs = vr_saved.first().map_or(0, |&j| (-16 * (8 - j as i64)) as i32 as u32);
    let va_lists = find_va_lists(fd, &fr, &saved, vr_top, gr_offs, vr_offs);
    // `__stack` is the entry stack pointer too when no named argument is on the stack.
    let converted: HashSet<OpId> = va_lists.iter().flat_map(|v| [v.site, v.gr]).collect();
    if top_stores(fd, &fr, &saved, &tops).iter().any(|&(_, top, _, op)| top == 0 && !converted.contains(&op)) {
        return Some(named);
    }
    let vectors = vr_saved.first().copied();
    Some(Match::Fold(Found { saves, va_lists, first, vectors, leftovers }))
}

/// The bytes of named arguments on the stack that a `va_list` initialisation
/// states: a store of the entry stack pointer plus that many bytes into a field
/// outside the save areas (`__stack`) whose next word is stored the entry
/// stack pointer itself (`__gr_top`). gcc's `ninth(double, ..., double, int
/// n, ...)` passes its ninth `double` on the stack, and `__stack` is the entry
/// stack pointer plus 8.
fn named_stack_bytes(fd: &Funcdata, fr: &Frame, saved: &[(i64, i64)]) -> Option<i64> {
    let mut stacks: Vec<(i64, i64)> = Vec::new();
    let mut tops: HashSet<i64> = HashSet::new();
    for &(vn, op, slot) in &fr.uses {
        if slot != 2 || !fd.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_STORE) {
            continue;
        }
        let Some(value) = fr.values.get(&vn).and_then(|a| a.single()) else { continue };
        let field = fd.obank().get(op).and_then(|o| o.get_in(1)).and_then(|a| fr.values.get(&a)).and_then(|a| a.single());
        let Some(field) = field.filter(|&f| f.checked_add(8).is_some() && !overlaps(f, 8, saved)) else { continue };
        match value.cmp(&0) {
            std::cmp::Ordering::Equal => {
                tops.insert(field);
            }
            std::cmp::Ordering::Greater => stacks.push((field, value)),
            std::cmp::Ordering::Less => {}
        }
    }
    stacks.into_iter().filter(|&(f, _)| f.checked_add(8).is_some_and(|g| tops.contains(&g))).map(|(_, v)| v).max()
}

/// The stores that fill a `va_list` object from the save areas, gcc's
/// `aarch64_expand_builtin_va_start`: `__stack` (the entry stack pointer plus
/// the named stack arguments' bytes), `__gr_top` (the entry stack pointer),
/// `__vr_top`, then `__gr_offs` and `__vr_offs` as two 4-byte stores or one
/// 8-byte one, at `f`, `f+8`, `f+16`, `f+24` and `f+28`. `__stack` must be the
/// entry stack pointer: a positive value means named arguments on the stack, which
/// the printed `va_start` could only rebuild from a prototype that accounts for
/// them, and [`mark_named`] makes no trial for an unused one, so that declines.
/// Each block is matched on its own (a `va_start` may follow an early return, and a
/// function may start several lists); a block yields a site when exactly one object
/// in it matches every field and [`list_untouched`] holds.
fn find_va_lists(fd: &Funcdata, fr: &Frame, saved: &[(i64, i64)], vr_top: i64, gr_offs: u32, vr_offs: u32) -> Vec<VaStart> {
    let mut sites = Vec::new();
    for i in 0..fd.bblocks_get_size() {
        let block_ops = fd.bb_ops(fd.bblocks_get_block(i));
        let mut stores: HashMap<i64, Vec<(OpId, VarnodeId, int4)>> = HashMap::new();
        for &op in &block_ops {
            let Some(o) = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_STORE) else {
                continue;
            };
            let (Some(addr), Some(value)) = (o.get_in(1), o.get_in(2)) else {
                continue;
            };
            let Some(at) = fr.values.get(&addr).and_then(|a| a.single()) else {
                continue;
            };
            let Some(size) = fd.vbank().get(value).map(|v| v.get_size()) else {
                continue;
            };
            stores.entry(at).or_default().push((op, value, size));
        }
        let one = |at: i64| match stores.get(&at).map(Vec::as_slice) {
            Some(&[store]) => Some(store),
            _ => None,
        };
        let pointer = |at: i64, want: &dyn Fn(i64) -> bool| {
            one(at)
                .filter(|&(_, value, size)| {
                    size == 8 && fr.values.get(&value).and_then(|a| a.single()).is_some_and(want)
                })
                .map(|(op, _, _)| op)
        };
        let word = |at: i64, size: int4, want: u64| {
            one(at)
                .filter(|&(_, value, got)| {
                    got == size && stored_constant(fd, value).is_some_and(|c| c & u64::MAX >> (64 - 8 * size as u32) == want)
                })
                .map(|(op, _, _)| op)
        };
        let mut found: Vec<VaStart> = Vec::new();
        for &at in stores.keys() {
            if overlaps(at, VA_LIST_SIZE, saved) {
                continue;
            }
            let (Some(site), Some(gr), Some(vr)) =
                (pointer(at, &|s| s == 0), pointer(at + 8, &|s| s == 0), pointer(at + 16, &|s| s == vr_top))
            else {
                continue;
            };
            let offsets = match word(at + 24, 8, (u64::from(vr_offs) << 32) | u64::from(gr_offs)) {
                Some(both) => vec![both],
                None => match (word(at + 24, 4, u64::from(gr_offs)), word(at + 28, 4, u64::from(vr_offs))) {
                    (Some(g), Some(v)) => vec![g, v],
                    _ => continue,
                },
            };
            let mut rest = vec![gr, vr];
            rest.extend(offsets);
            let matched: Vec<OpId> = std::iter::once(site).chain(rest.iter().copied()).collect();
            if !list_untouched(fd, fr, &block_ops, &matched, at) {
                continue;
            }
            found.push(VaStart { site, gr, rest, at });
        }
        if found.len() == 1 {
            sites.extend(found);
        }
    }
    sites
}

/// Between the first and the last of the `matched` stores of the list at frame
/// offset `at`, is there no other operation that may read or write any byte of its
/// 32? The rewrite defines the whole object at the `__stack` store and deletes the
/// other field stores, which moves each of them to that point, so an access in
/// between would see or leave other bytes than the original. The guard rejects a
/// load or a store whose address is a frame offset overlapping the 32 bytes, a load
/// or a store whose address is neither a frame offset the walk placed nor a
/// constant (`ap+24+index`: the walk stops at the nonconstant addition, so the
/// access may land anywhere in the frame), and any call or other user operation,
/// which may touch the list. A load or store at a placed offset outside the 32
/// bytes, or at a constant address, passes.
fn list_untouched(fd: &Funcdata, fr: &Frame, block_ops: &[OpId], matched: &[OpId], at: i64) -> bool {
    let positions: Vec<usize> = matched.iter().filter_map(|m| block_ops.iter().position(|o| o == m)).collect();
    let (Some(&lo), Some(&hi)) = (positions.iter().min(), positions.iter().max()) else { return false };
    let touches = |addr: VarnodeId, size: i64| match fr.values.get(&addr) {
        Some(offsets) => offsets.wide || offsets.at.iter().any(|&a| a < at + VA_LIST_SIZE && at < a + size),
        None => false,
    };
    block_ops[lo..=hi].iter().filter(|op| !matched.contains(op)).all(|&op| {
        let Some(o) = fd.obank().get(op) else { return true };
        let stored = o.get_in(2).and_then(|v| fd.vbank().get(v)).map_or(1, |v| v.get_size()) as i64;
        match o.code() {
            OpCode::CPUI_STORE => match o.get_in(1) {
                Some(addr) if fr.values.contains_key(&addr) => !touches(addr, stored),
                Some(addr) => constant(fd, addr).is_some(),
                None => false,
            },
            OpCode::CPUI_LOAD => {
                let size = o.get_out().and_then(|v| fd.vbank().get(v)).map_or(1, |v| v.get_size()) as i64;
                match o.get_in(1) {
                    Some(addr) if fr.values.contains_key(&addr) => !touches(addr, size),
                    Some(addr) => constant(fd, addr).is_some(),
                    None => false,
                }
            }
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER => false,
            _ => true,
        }
    })
}

/// The vector argument register `vn` is, whole or one 8-byte half of it (gcc
/// stores `q0` as two halves when it addresses the slot through another
/// register), and the bytes it holds.
fn vector_part(fd: &Funcdata, vn: VarnodeId, vr: &[Reg]) -> Option<(u32, i64)> {
    let v = fd.vbank().get(vn)?;
    let (space, offset, size) = (v.get_space().get_index() as usize, v.get_offset(), v.get_size());
    if size != 16 && size != 8 {
        return None;
    }
    let j = vr.iter().position(|r| {
        r.space == space && offset >= r.offset && offset + size as u64 <= r.offset + r.size as u64
    })?;
    Some((j as u32, size as i64))
}

/// The frame slots a value loaded from a `va_list` field is stored into,
/// through the copies and pieces [`only_stored`] follows (a `va_copy`'s
/// destination, which a later `va_arg` reloads); `false` when the tracking is
/// incomplete or a store's destination is not one resolved frame slot.
fn copied_into(fd: &Funcdata, fr: &Frame, vn: VarnodeId, depth: usize, out: &mut Vec<(i64, i64)>) -> bool {
    let Some(v) = fd.vbank().get(vn) else {
        return false;
    };
    let size = v.get_size() as i64;
    v.descend_iter().all(|op| {
        let Some(o) = fd.obank().get(op) else {
            return false;
        };
        match o.code() {
            OpCode::CPUI_STORE if o.get_in(2) == Some(vn) => {
                match o.get_in(1).and_then(|a| fr.values.get(&a)).and_then(|a| a.single()) {
                    Some(at) => {
                        out.push((at, at + size));
                        true
                    }
                    None => false,
                }
            }
            OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE | OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL => {
                depth > 0 && o.get_out().is_some_and(|next| copied_into(fd, fr, next, depth - 1, out))
            }
            _ => true,
        }
    })
}

/// Is every use of `vn`, through copies and pieces, the value a store writes, a
/// call input the callee provably does not read ([`leftover_proven`], recorded in
/// `leftovers`), or a return input? A loaded `va_list` field is a raw top, and a
/// call that takes it needs the same proof as one that takes a computed top,
/// whether or not the value is also stored (a `va_list` copy stores it, and the
/// register a call then lists as a trial input still holds it); a `va_arg` that
/// reloads `__gr_top` adds `__gr_offs` to it and loads through the sum. The
/// value is followed past a call's INDIRECT whatever the call's effect: heritage
/// gives a register the model says the call kills an INDIRECT creation, which
/// does not read it, so an INDIRECT that reads it is an effect nobody stated,
/// and the old value may reach a later reader.
fn only_stored(fd: &Funcdata, vn: VarnodeId, depth: usize, leftovers: &mut Vec<(OpId, VarnodeId)>) -> bool {
    let Some(v) = fd.vbank().get(vn) else {
        return false;
    };
    v.descend_iter().all(|op| {
        fd.obank().get(op).is_some_and(|o| match o.code() {
            OpCode::CPUI_STORE => o.get_in(2) == Some(vn) && o.get_in(1) != Some(vn),
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                let proven = o.get_in(0) != Some(vn) && leftover_proven(fd, op, vn);
                if proven {
                    leftovers.push((op, vn));
                }
                proven
            }
            OpCode::CPUI_RETURN => o.get_in(0) != Some(vn),
            OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE | OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL => {
                depth > 0 && o.get_out().is_some_and(|out| only_stored(fd, out, depth - 1, &mut *leftovers))
            }
            _ => false,
        })
    })
}

/// The entry block and the blocks that follow it in a straight line.
fn entry_line(fd: &Funcdata) -> Vec<BlockId> {
    let blocks = fd.bblocks_ref();
    if fd.bblocks_get_size() == 0 {
        return Vec::new();
    }
    let mut cur = fd.bblocks_get_block(0);
    let mut line = vec![cur];
    while blocks.block(cur).size_out() == 1 && line.len() < 8 {
        let next = blocks.block(cur).get_out(0);
        if blocks.block(next).size_in() != 1 || line.contains(&next) {
            break;
        }
        line.push(next);
        cur = next;
    }
    line
}

/// The tracking rule for an address `a` a call receives beside a `va_list`: the
/// call may write the `va_list` it copies at whatever offset it sits in an object
/// that starts at `a`, so the bytes from `a` up to the first save slot or field
/// above it, and in any case at least `VA_LIST_SIZE` of them, count as fields. The
/// span is a bound on what to track, not a claim about what the callee writes, and
/// it can end above the entry stack pointer when `a` lies within 32 bytes below it.
/// This is the one place the bound is stated.
fn object_from(a: i64, saved: &[(i64, i64)], fields: &[(i64, i64)]) -> (i64, i64) {
    let end = saved.iter().chain(fields).map(|&(lo, _)| lo).filter(|&lo| lo > a).min().unwrap_or(0);
    (a, end.max(a + VA_LIST_SIZE))
}

/// The values computed from a frame value by an operation [`frame`] does not
/// follow (an index added to the stack pointer, say), and from those onward: an
/// address among them may name any frame slot. `None` when there are too many.
fn untracked_values(fd: &Funcdata, fr: &Frame) -> Option<HashSet<VarnodeId>> {
    let mut seen: HashSet<VarnodeId> = HashSet::new();
    let mut work: Vec<VarnodeId> = Vec::new();
    for &(_, op, _) in &fr.uses {
        let Some(o) = fd.obank().get(op) else { continue };
        if matches!(
            o.code(),
            OpCode::CPUI_STORE
                | OpCode::CPUI_LOAD
                | OpCode::CPUI_CALL
                | OpCode::CPUI_CALLIND
                | OpCode::CPUI_CALLOTHER
                | OpCode::CPUI_RETURN
                | OpCode::CPUI_CBRANCH
                | OpCode::CPUI_BRANCHIND
        ) {
            continue;
        }
        if let Some(out) = o.get_out() {
            if seen.insert(out) {
                work.push(out);
            }
        }
    }
    while let Some(vn) = work.pop() {
        if seen.len() > VALUE_CAP {
            return None;
        }
        let readers: Vec<OpId> = fd.vbank().get(vn)?.descend_iter().collect();
        for op in readers {
            if let Some(out) = fd.obank().get(op).and_then(|o| o.get_out()) {
                if seen.insert(out) {
                    work.push(out);
                }
            }
        }
    }
    Some(seen)
}

/// The stores of exactly a top (`__gr_top` is 0, `__vr_top` the other one) into
/// a frame slot outside the save areas, the `va_list` field a `va_start` fills:
/// the value, the top, the field and the store.
fn top_stores(fd: &Funcdata, fr: &Frame, saved: &[(i64, i64)], tops: &[i64]) -> Vec<(VarnodeId, i64, i64, OpId)> {
    fr.uses
        .iter()
        .filter_map(|&(vn, op, slot)| {
            let o = fd.obank().get(op)?;
            let top = fr.values[&vn].single().filter(|t| tops.contains(t))?;
            let field = o.get_in(1).and_then(|a| fr.values.get(&a)).and_then(|a| a.single()).filter(|&f| !overlaps(f, 8, saved))?;
            (o.code() == OpCode::CPUI_STORE && slot == 2).then_some((vn, top, field, op))
        })
        .collect()
}

/// Is the register `top` a leftover of the call `op`, not an argument: the
/// callee is a direct one whose recovered prototype is an arity claim
/// ([`crate::kuna_protoorder::RecoveredTypes::arity_sound`]) with no parameter
/// at the register, whose body never reads it (its entry decode, or what it
/// hands on to the direct calls it makes), so the stored top it holds goes
/// nowhere? Anything else is refused, and the fold with it: an indirect call
/// (libtiff's error handler is a callback through a pointer), a prototype that
/// is recovered but not arity-sound, a variadic callee, a body the entry decode
/// cannot answer for.
fn leftover_proven(fd: &Funcdata, op: OpId, top: VarnodeId) -> bool {
    if !fd.obank().get(op).is_some_and(|o| o.code() == OpCode::CPUI_CALL) {
        return false;
    }
    if !AAPCS_GP.iter().any(|n| register(fd, n).is_some_and(|r| is_reg(fd, top, &r))) {
        return false;
    }
    let Some(v) = fd.vbank().get(top) else { return false };
    let addr = v.get_addr().clone();
    let size = v.get_size();
    let Some(fc) = fd.get_call_specs_index(op).map(|i| fd.get_call_specs(i)) else { return false };
    let entry = fc.get_entry_address();
    if entry.is_invalid() || fc.plt_stub().is_some() {
        return false;
    }
    let sound = |e: &Address| {
        fd.kuna_protoorder_types(e).is_some_and(|s| {
            s.arity_sound
                && !crate::kuna_entryreads::overlaps(&s.inputs.iter().map(|(a, n, _)| (a.clone(), *n)).collect::<Vec<_>>(), &addr, size)
                && !crate::kuna_entryreads::overlaps(&s.reads, &addr, size)
                && !crate::kuna_entryreads::overlaps(&s.passes, &addr, size)
        }) && !crate::kuna_entryreads::callee_takes(fd, e, &addr, size, false)
    };
    if !sound(entry) {
        return false;
    }
    let Some(dead) = fd.kuna_callee_entry_dead(entry).filter(|d| d.answers()) else { return false };
    !dead.proves_read(&addr, size)
        && dead.never_takes_but_handed(&addr, size).is_some_and(|handed| handed.iter().all(|t| sound(t)))
}

/// Does the body read the AAPCS64 save areas itself? A load overlapping a
/// saved slot does, and so does a pointer into a saved slot or at an area's
/// top (`tops`: `__gr_top`, the entry stack pointer, and `__vr_top`) put to
/// any use but one: storing exactly a top into a frame slot outside the areas,
/// the `va_list` field it fills (an inline `va_arg` adds `__gr_offs` to
/// `__gr_top`; an interior pointer stored anywhere is refused, as its reload
/// is not followed). A load from such a field is a raw top, which may be stored
/// again or returned; a `va_arg` that reloads `__gr_top` adds `__gr_offs` to
/// it. A call taking a `va_list` and another frame address may write the other
/// (an out-of-line `va_copy`), so the span [`object_from`] bounds becomes
/// fields. The body must store `__gr_top` into a field, as `va_start` does. A
/// call may take a top in a general argument register, whether the body stored
/// it into a field, computed it again or reloaded it from a field (the first
/// heritage pass lists every argument register as a trial input, and gcc leaves
/// such a register unset), but only where [`leftover_proven`] proves the register
/// no argument of that call; otherwise the callee may read below it as a real
/// argument, and the fold refuses. A return may take a top, which it does not
/// read through. A store outside `plan` (the matched register saves) that can
/// overlap a saved slot refuses, through a resolved offset or an unresolved
/// address alike. A realigned stack pointer refuses the fold, as for System V.
fn aapcs64_body_reads(
    fd: &Funcdata,
    fr: &Frame,
    sp: VarnodeId,
    saved: &[(i64, i64)],
    tops: &[i64],
    plan: &[OpId],
    leftovers: &mut Vec<(OpId, VarnodeId)>,
) -> bool {
    let sp_addr = fd.vbank().get(sp).map(|v| v.get_addr().clone());
    let stored: Vec<(VarnodeId, i64, i64)> =
        top_stores(fd, fr, saved, tops).into_iter().map(|(vn, top, field, _)| (vn, top, field)).collect();
    if !stored.iter().any(|&(_, top, _)| top == 0) {
        return true;
    }
    let mut fields: Vec<(i64, i64)> = stored.iter().map(|&(_, _, f)| (f, f + 8)).collect();
    let mut grew = true;
    while grew {
        grew = false;
        // A call that takes a `va_list` and another frame address may write the
        // other one (a `va_copy` done out of line): its bytes become fields.
        for &(_, op, slot) in &fr.uses {
            let Some(o) = fd
                .obank()
                .get(op)
                .filter(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) && slot >= 1)
            else {
                continue;
            };
            let operand = |i: int4| o.get_in(i).and_then(|x| fr.values.get(&x));
            let lists = |a: i64| fields.iter().any(|&(lo, hi)| a <= lo && hi <= a + VA_LIST_SIZE);
            if !operand(slot).is_some_and(|f| f.at.iter().any(|&a| lists(a))) {
                continue;
            }
            for i in (1..o.num_input()).filter(|&i| i != slot) {
                let Some(other) = operand(i) else { continue };
                if other.wide {
                    return true;
                }
                for &a in other.at.iter().filter(|&&a| !tops.contains(&a)) {
                    let object = object_from(a, saved, &fields);
                    if !fields.contains(&object) {
                        fields.push(object);
                        grew = true;
                    }
                }
            }
        }
        for &(vn, op, slot) in &fr.uses {
            let Some(o) = fd
                .obank()
                .get(op)
                .filter(|o| o.code() == OpCode::CPUI_LOAD && slot == 1)
            else {
                continue;
            };
            let Some(out) = o.get_out() else {
                continue;
            };
            let size = fd.vbank().get(out).map_or(1, |v| v.get_size()) as i64;
            if !fr.values[&vn].at.iter().any(|&a| overlaps(a, size, &fields)) {
                continue;
            }
            let mut to = Vec::new();
            if !copied_into(fd, fr, out, 16, &mut to) {
                return true;
            }
            for copy in to {
                if !fields.contains(&copy) {
                    fields.push(copy);
                    grew = true;
                }
            }
        }
    }
    let Some(untracked) = untracked_values(fd, fr) else { return true };
    if fd.obank().iter_alive().any(|op| {
        fd.obank()
            .get(op)
            .is_some_and(|o| matches!(o.code(), OpCode::CPUI_STORE | OpCode::CPUI_LOAD) && o.get_in(1).is_some_and(|a| untracked.contains(&a)))
    }) {
        return true;
    }
    for &(vn, op, slot) in &fr.uses {
        let Some(o) = fd.obank().get(op) else {
            continue;
        };
        let offsets = &fr.values[&vn];
        let pointed = offsets.at.iter().any(|&a| overlaps(a, 1, saved) || tops.contains(&a)) || offsets.wide;
        match (o.code(), slot) {
            (OpCode::CPUI_STORE, 1) => {
                let size = o.get_in(2).and_then(|v| fd.vbank().get(v)).map_or(1, |v| v.get_size()) as i64;
                if plan.contains(&op) || !(offsets.wide || offsets.at.iter().any(|&a| overlaps(a, size, saved))) {
                    continue;
                }
                return true;
            }
            (OpCode::CPUI_STORE, 2) => {
                let field = o.get_in(1).and_then(|a| fr.values.get(&a)).and_then(|a| a.single());
                let top = offsets.single().is_some_and(|t| tops.contains(&t));
                if !pointed || (top && field.is_some_and(|f| !overlaps(f, 8, saved))) {
                    continue;
                }
                return true;
            }
            (OpCode::CPUI_LOAD, 1) => {
                let size = o.get_out().and_then(|v| fd.vbank().get(v)).map_or(1, |v| v.get_size()) as i64;
                if offsets.wide || offsets.at.iter().any(|&a| overlaps(a, size, saved)) {
                    return true;
                }
                if offsets.at.iter().any(|&a| overlaps(a, size, &fields))
                    && !o.get_out().is_some_and(|out| only_stored(fd, out, 16, &mut *leftovers))
                {
                    return true;
                }
                continue;
            }
            (OpCode::CPUI_INT_AND, _)
                if o.get_out().and_then(|v| fd.vbank().get(v)).map(|v| v.get_addr().clone()) == sp_addr =>
            {
                return true;
            }
            (OpCode::CPUI_CALL | OpCode::CPUI_CALLIND, 1..)
                if offsets.single().is_some_and(|t| tops.contains(&t)) && leftover_proven(fd, op, vn) =>
            {
                leftovers.push((op, vn));
                continue;
            }
            (OpCode::CPUI_RETURN, 1..) if offsets.single().is_some_and(|t| tops.contains(&t)) => continue,
            _ => {}
        }
        if pointed && carries_pointer(fd, o) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
