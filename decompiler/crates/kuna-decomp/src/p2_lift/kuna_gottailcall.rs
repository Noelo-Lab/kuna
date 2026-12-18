//! (kuna) `gottailcall` — a computed jump whose one destination is a function
//! is a tail call when the call loses nothing the followed table would show.
//!
//! A position-independent tail call loads its target from a GOT slot and jumps
//! through it: `lw $t9,%call16(f)($gp); jr $t9` on MIPS, `jmp *f@GOTPCREL(%rip)`
//! in an x86-64 `-fno-plt` build. Jump-table recovery reads the slot and yields
//! a table with one entry, `f`. `tailcalljump on` makes that a tail call only
//! where the callee's prototype is stated or the destination lies outside a
//! declared extent; otherwise the flow follows the table, and the function
//! prints `f`'s body in place of the call, or, when the slot names an extern
//! with no bytes, `halt_missing();` with the call's arguments gone.
//!
//! This module adds two cases where the tail call loses nothing, and a third
//! whose destination is certain but whose call is not:
//!
//! * the destination has no bytes: following the table can only reach
//!   `halt_missing()`, and the call keeps the arguments the caller set;
//! * the destination is a function a callee-first run decompiled earlier and
//!   [`callable`] filed: it takes and returns nothing, or it stated its
//!   recovered prototype for its callers (`protoorder`), from which
//!   `passthrough` gives the call the registers the caller forwards and the
//!   caller the callee's return value;
//! * a PLT stub the image binds to its own export (`kuna_pltlocal`): the slot's
//!   relocation names the export, which the dynamic linker fills in at load or
//!   on the first call, so the destination is known.
//!   That is evidence of the destination and nothing more. What the tail call
//!   passes and returns is the stub's own arguments and the export's result,
//!   which only the export's prototype states, so [`bound_tail_pieces`] gives
//!   the call that prototype or refuses the stub: a declared fixed prototype, or
//!   the one the export's own decompile stated, for a stub that hands every
//!   argument on unchanged. A refused stub gets no prototype, no statement and
//!   no document, never an argument list nobody recovered: `decompile-all` and
//!   a project carry no C for it, and `kuna decompile`'s text prints the
//!   failure shell it prints for every failed decompile, `void NAME_plt(void)`
//!   around the `decompilation failed` warning, and exits 1. A stub planned
//!   before its export (a `.plt.sec` ahead of `.text`) is refused for want of
//!   the statement, waits for the export to be decompiled, and is decompiled
//!   again ([`Ledger::take_due`]). The run decompiles the export again too, and
//!   each time it parks another statement, so a stub whose export was decompiled
//!   after the stub's first decompile is decompiled once more before the
//!   `structsynth` sweep, which may forget the export's statement and keep its
//!   body, and again after the last round if the export was decompiled since
//!   ([`take_stale_stubs`]): the stub then states what the export's last
//!   statement does.
//!
//! The reference walk behind decompile-all's callee-first plan does not see
//! these jumps (a MIPS `$gp` slot is not a constant it reads), so the callee is
//! often planned after its caller. [`record`] files such a caller beside the
//! callee it copied in, and [`due`] names it for a redo once that callee is
//! filed, so the redo takes the tail call with the callee's prototype in hand.
//!
//! Whether passthrough hands the call the callee's arguments and return also
//! depends on the caller (clang's `push %rax` alignment slot reads as a SysV
//! vector count, and passthrough then claims nothing in that function; a
//! second tail callee may state no return). So [`record`] checks each tail
//! call it took against the decompile it produced, and a call that lost the
//! callee's return value or a stated argument is refused for that caller,
//! which is decompiled again with the copied-in body.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::{int4, uint4, uintb};
use kuna_num::opcodes::OpCode;

use crate::dtype::type_metatype;
use crate::fspec::PrototypePieces;
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;

type Key = (int4, uintb);

fn key(entry: &Address) -> Option<Key> {
    Some((entry.get_space()?.get_index(), entry.get_offset()))
}

/// What a call to a filed function rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Callee {
    /// Its protoorder statement supplies what it takes and returns.
    pub stated: bool,
    /// It returns a value.
    pub returns: bool,
}

/// What a callee-first run knows about the functions it decompiled.
#[derive(Debug, Default, Clone)]
pub struct Ledger {
    /// Set by the callee-first driver for the length of its run.
    pub recording: bool,
    /// Functions a tail call to loses nothing.
    pub callable: BTreeMap<Key, Callee>,
    /// Per callee, the callers that followed a one-destination table into it
    /// before it was filed.
    pub waiting: BTreeMap<Key, BTreeSet<Key>>,
    /// `(caller, callee)` tail calls [`callable`] allowed in a decompile
    /// [`record`] has not yet checked.
    pub taken: RefCell<BTreeSet<(Key, Key)>>,
    /// `(stub, export)` tail calls of a PLT stub bound to its export in a
    /// decompile [`record`] has not yet checked. A loss is no refusal: the
    /// destination is certain, and refusing would copy the export's body. A
    /// pair still here when [`Ledger::take_due`] runs belongs to a decompile
    /// that never reached [`record`]: [`bound_tail_pieces`] refused the stub.
    pub bound: RefCell<BTreeSet<(Key, Key)>>,
    /// Stubs [`bound_tail_pieces`] refused while their export was planned but
    /// not yet decompiled, each with that export: due once it is.
    pub stubs: BTreeMap<Key, Key>,
    /// `(caller, destination)` one-destination tables a flow followed in a
    /// decompile [`record`] has not yet filed. `RuleSwitchSingle` drops such a
    /// table, so the finished function no longer shows it.
    pub followed: RefCell<BTreeSet<(Key, Key)>>,
    /// `(caller, callee)` tail calls that lost what the copied-in body shows.
    pub refused: BTreeSet<(Key, Key)>,
    /// The functions the run's plan decompiles.
    pub planned: BTreeSet<Key>,
    /// The planned functions it has decompiled so far.
    pub seen: BTreeSet<Key>,
    /// Per function, how many of its decompiles reached [`record`], each
    /// after `protoorder` parked (or declined) its statement.
    pub parked: BTreeMap<Key, u64>,
    /// Per bound PLT stub, the export its first decompile in the run (or since
    /// [`take_stale_stubs`] last named it) read the statement of
    /// ([`callable`]), and how many of the export's decompiles had reached
    /// [`record`] by then.
    pub first_read: RefCell<BTreeMap<Key, (Key, u64)>>,
}

/// Is a tail call from `data` to `dest` taken? It is where `data` is a PLT stub
/// the image's relocations bind to `dest` (`kuna_pltlocal`): the dynamic linker
/// fills the stub's slot with `dest`, at load or on the first call, and
/// following that table would print `dest`'s body at the stub's address. That
/// match is evidence of the
/// destination only; what the call passes and returns is the export's whole
/// prototype or nothing ([`bound_tail_pieces`]). Elsewhere the tail call loses nothing, which depends
/// on what this run recorded. A callee that returns a value hands it back only
/// where every return of the caller is a tail call: passthrough takes no tail
/// call's result beside a return of the caller's own.
pub fn callable(arch: &Architecture, data: &Funcdata, dest: &Address) -> bool {
    if bound_target(arch, data) == Some(dest.get_offset()) {
        let ledger = &arch.kuna_gottailcall;
        if let (true, Some(k), Some(own)) = (ledger.recording, key(dest), key(data.get_address())) {
            ledger.bound.borrow_mut().insert((own, k));
            ledger.note_read(own, k);
        }
        return true;
    }
    let ledger = &arch.kuna_gottailcall;
    if !ledger.recording {
        return false;
    }
    let (Some(k), Some(own)) = (key(dest), key(data.get_address())) else { return false };
    let ok = match ledger.callable.get(&k) {
        Some(c) => {
            !ledger.refused.contains(&(own, k))
                && (!c.stated || arch.kuna_protoorder_types.contains_key(&k))
                && !(c.returns && returns_on_its_own(data))
        }
        None => false,
    };
    if ok {
        ledger.taken.borrow_mut().insert((own, k));
    }
    ok
}

/// Note that the flow of `data` follows a one-destination table to `dest`
/// instead of taking a tail call.
pub fn followed(arch: &Architecture, data: &Funcdata, dest: &Address) {
    let ledger = &arch.kuna_gottailcall;
    if !ledger.recording {
        return;
    }
    if let (Some(k), Some(own)) = (key(dest), key(data.get_address())) {
        ledger.followed.borrow_mut().insert((own, k));
    }
}

/// What [`note_unproven`] says at a bound stub's tail call nothing accounts for.
const UNPROVEN: &str = "gottailcall: arguments of this tail call are unknown";

/// The export the image binds the function `data` to, when it is a PLT stub.
fn bound_target(arch: &Architecture, data: &Funcdata) -> Option<uintb> {
    crate::p4_calls::kuna_pltlocal::target_of(&arch.plt_local, data.get_address().get_offset())
}

/// The export the image binds the PLT stub `data` to ([`bound_target`]), in the
/// stub's own space; `None` for every other function. A drive with no
/// callee-first run behind it decompiles that export as the export's own
/// decompile is before the stub's pipeline runs
/// (`decompile_drive.rs (recover_own_export)`).
pub(crate) fn bound_export(arch: &Architecture, data: &Funcdata) -> Option<Address> {
    let dest = bound_target(arch, data)?;
    let space = data.get_address().get_space()?;
    Some(Address::new(Rc::clone(space), dest))
}

/// Warn at each tail call of a PLT stub to its bound export whose arguments and
/// return nothing accounts for. The destination is certain; the signature is
/// proven by the export's declared prototype when it has one (a fixed list,
/// never a variadic one), and otherwise only when `passthrough` is on and the
/// export's statement (`protoorder`) does. Either names no input the call lacks
/// (a stack argument is never forwarded) and no return the stub does not hand
/// back. Otherwise the C keeps
/// the call to the export, says its arguments are unknown, and shows no
/// argument list it did not recover. A redo of the stub drops the warning an
/// earlier decompile of it published and raises it again only where it holds.
pub(crate) fn note_unproven(arch: &mut Architecture, data: &mut Funcdata) {
    let Some(dest) = bound_target(arch, data) else { return };
    let entry = data.get_address().clone();
    arch.commentdb.retain_comments(|c| c.func_addr != entry || !c.text.ends_with(UNPROVEN));
    let own_returns =
        data.get_func_proto().get_output_type().is_some_and(|t| t.get_metatype() != type_metatype::TYPE_VOID);
    let sites: Vec<Address> = (0..data.num_calls())
        .filter_map(|i| {
            let fc = data.get_call_specs(i);
            let op = data.obank().get(fc.get_op()).filter(|o| !o.is_dead())?;
            let callee = fc.get_entry_address();
            if key(callee) != key(data.get_address()).map(|(space, _)| (space, dest)) {
                return None;
            }
            // `bound_tail_pieces` locked it to the export's prototype.
            if fc.is_bound_tail() && fc.proto().is_input_locked() && fc.proto().is_output_locked() {
                return None;
            }
            let declared = arch.symboltab.function_proto_pieces_across_scopes(callee).map(|p| {
                let returns = p.outtype.as_ref().is_some_and(|t| t.get_metatype() != type_metatype::TYPE_VOID);
                (p.first_var_arg_slot == -1, p.intypes.len(), returns)
            });
            let proven = match declared {
                Some((fixed, inputs, returns)) => {
                    fixed && op.num_input() - 1 >= inputs as int4 && (!returns || own_returns)
                }
                None => {
                    // A statement with no output is no proof of `void`: a return
                    // passthrough does not state (an x0:x1 pair) is still handed back.
                    let returns = key(callee)
                        .and_then(|k| crate::kuna_voidret::returns(arch, k))
                        .is_some_and(|r| r != crate::kuna_voidret::Returns::Void);
                    arch.pass_through
                        && data.kuna_protoorder_types(callee).is_some_and(|s| {
                            op.num_input() - 1 >= s.inputs.len() as int4
                                && ((s.output.is_none() && !returns) || own_returns)
                        })
                }
            };
            (!proven).then(|| op.get_addr().clone())
        })
        .collect();
    for site in sites {
        data.warning(UNPROVEN, &site);
    }
}

/// Does the function at `entry`, whose own decompile `data` with prototype
/// `proto` recovered no parameter, prove that it takes no argument at all?
///
/// An empty recovered list is no arity claim
/// ([`crate::p4_calls::kuna_protoorder::RecoveredTypes::arity_sound`]): a body
/// that hands its registers on to a call or a jump reads none of them itself,
/// whatever its callee takes. So the proof is over every place the function's
/// convention passes an argument in, and anything it cannot model refuses:
///
/// * The convention is modeled: every entry of its input list, the compiler
///   spec's `<input>`, is a register or the stack. x86-64 System V checks `RDI`,
///   `RSI`, `RDX`, `RCX`, `R8`, `R9`, the low 8 bytes of `XMM0`-`XMM7` and the
///   stack from `[RSP+8]`, above the return address. AArch64 (AAPCS64) checks
///   `x0`-`x7`, `q0`-`q7`, the hidden-return register `x8` and the stack from
///   `[SP]`. Every other convention checks its own list the same way. A list
///   with joined or any other storage is not modeled, nor is one with no
///   register at all (x86-32's cdecl passes every argument on the stack), nor
///   a prototype with no model.
/// * The body calls nothing and leaves for no code it does not read: `data` has
///   no call spec (no call, tail call or indirect call), and its entry walk
///   ([`crate::kuna_calleedeadarg::CalleeEntryDead`]) completed and decoded
///   every instruction, and found every path ending at a return, with no call,
///   indirect jump or user op on the way.
/// * No register of the list is read before it is written on any of those
///   paths ([`CalleeEntryDead::returns_untouched`]), a register-save prologue's
///   store included, and no path reaches a system call with one still holding
///   the caller's value ([`CalleeEntryDead::traps_unwritten`]).
/// * No stack slot from the first stack argument up is read: `data` has no
///   incoming Varnode there.
///
/// [`CalleeEntryDead::returns_untouched`]: crate::kuna_calleedeadarg::CalleeEntryDead::returns_untouched
/// [`CalleeEntryDead::traps_unwritten`]: crate::kuna_calleedeadarg::CalleeEntryDead::traps_unwritten
pub(crate) fn takes_nothing(
    arch: &mut Architecture,
    entry: &Address,
    data: &Funcdata,
    proto: &crate::fspec::FuncProto,
) -> bool {
    if data.num_calls() != 0 {
        return false;
    }
    let Some((registers, stack)) = convention_inputs(proto) else { return false };
    let Some(walk) = entry_walk(arch, entry) else { return false };
    if !walk.answers() || !registers.iter().all(|(a, s)| walk.returns_untouched(a, *s) && !walk.traps_unwritten(a, *s)) {
        return false;
    }
    !reads_stack_arguments(data, stack.as_ref())
}

/// The lowest stack offset of a convention's input list, in its stack space.
type StackArguments = (Rc<kuna_base::space::AddrSpace>, i64);

/// The registers of `proto`'s convention input list (the compiler spec's
/// `<input>`) and where its stack arguments start, or `None` where the list is
/// not modeled: no model, an entry that is neither a register nor the stack, or
/// no register at all.
fn convention_inputs(proto: &crate::fspec::FuncProto) -> Option<(Vec<(Address, int4)>, Option<StackArguments>)> {
    use kuna_base::space::spacetype;
    if !proto.has_model() {
        return None;
    }
    let mut registers = Vec::new();
    let mut stack: Option<StackArguments> = None;
    for e in proto.model().input().get_entry() {
        let space = e.get_space();
        match space.get_type() {
            spacetype::IPTR_PROCESSOR => registers.push((Address::new(Rc::clone(space), e.get_base()), e.get_size())),
            spacetype::IPTR_SPACEBASE => {
                let first = signed(space, e.get_base());
                let lowest = stack.as_ref().map_or(first, |(_, f)| first.min(*f));
                stack = Some((Rc::clone(space), lowest));
            }
            _ => return None,
        }
    }
    (!registers.is_empty()).then_some((registers, stack))
}

/// The entry walk of the function at `entry` over the `register` space.
fn entry_walk(arch: &mut Architecture, entry: &Address) -> Option<Rc<crate::kuna_calleedeadarg::CalleeEntryDead>> {
    let reg_idx = arch.manage().get_space_by_name("register").map(|s| s.get_index()).filter(|&i| i >= 0)?;
    crate::kuna_calleedeadarg::probe_cached(arch, entry, reg_idx)
}

/// Does `data` read a stack slot from the first stack argument up: an incoming
/// Varnode there?
fn reads_stack_arguments(data: &Funcdata, stack: Option<&StackArguments>) -> bool {
    let Some((space, first)) = stack else { return false };
    data.vbank().iter_def_flag(crate::varnode::varnode_flags::input).any(|v| {
        data.vbank().get(v).is_some_and(|vn| {
            let at = vn.get_addr();
            at.get_space().is_some_and(|s| s.get_index() == space.get_index())
                && signed(space, at.get_offset()) + i64::from(vn.get_size()) > *first
        })
    })
}

/// Does the function at `entry`, whose own decompile `data` with prototype
/// `proto` recovered parameters in `inputs`, prove that it takes no argument
/// past them?
///
/// `arity_sound` asks only of the next slot of the integer file
/// ([`crate::p4_calls::kuna_protoorder`]'s `arity_claim_sound`): a body that
/// uses its `int` and hands its `double` on in `XMM0`, unread, to a callee is
/// recovered taking the `int` alone, and a stub that took that list as its
/// export's whole one dropped the `double`. So, as [`takes_nothing`] does for an
/// empty list, the proof is over every place the convention passes an argument
/// in, both register files and the stack, and anything it cannot model
/// refuses:
///
/// * The convention is modeled ([`takes_nothing`]'s list), and the export's
///   entry walk ([`crate::kuna_calleedeadarg::CalleeEntryDead`]) completed and
///   decoded every instruction.
/// * Every register of the list outside `inputs` is never taken: no path reads
///   it before writing it, conditionally writes it, leaves for code the walk did
///   not read (an indirect call or jump) or reaches a system call with it
///   unwritten, and a path that ends at a direct call with it unwritten hands
///   it to a callee that does not take it either
///   ([`CalleeEntryDead::never_takes_but_handed`]): one the export's own
///   decompile calls only with a locked fixed prototype that passes nothing
///   there (a declaration, a library table's or the format string's closed
///   prototype: `printf("%d\n", x)` takes `RDI` and `RSI`), one declared with
///   such a prototype, or one whose own walk proves the same, at most
///   [`crate::p4_calls::kuna_callkeep::MAX_TREE_DEPTH`] calls deep and
///   [`crate::p4_calls::kuna_callkeep::MAX_TREE_BODIES`] bodies wide. A tail
///   jump to a PLT stub reaches the stub as a call does: the walk follows it
///   into the stub, whose `jmp *GOT` names it
///   ([`CalleeEntryDead::never_takes_but_handed_bound`]). A call or a tail jump
///   to a stub the image binds to its own definition reaches that definition.
///   Any other callee refuses: an import with no such prototype (an open
///   `printf` the load-time resolver did not close, as on AArch64 by
///   default), a body the walk cannot read.
/// * After a call that returns, the register comes back holding something else
///   or is not read as handed ([`back_from_the_call`]): the walk ends each path
///   at a call, and GCC keeps a value in a call-clobbered register across a
///   call to a local function whose clobbers it knows (`-fipa-ra`).
/// * No stack slot from the first stack argument up is read: `data` has no
///   incoming Varnode there (a list `arity_sound` accepts is all registers),
///   and each tail call leaves for a callee proven to read none
///   ([`tail_calls_read_no_stack_argument`]), since a tail call hands the
///   stack on as it came in.
///
/// [`CalleeEntryDead::never_takes_but_handed`]: crate::kuna_calleedeadarg::CalleeEntryDead::never_takes_but_handed
/// [`CalleeEntryDead::never_takes_but_handed_bound`]: crate::kuna_calleedeadarg::CalleeEntryDead::never_takes_but_handed_bound
pub(crate) fn takes_nothing_else(
    arch: &mut Architecture,
    entry: &Address,
    data: &Funcdata,
    proto: &crate::fspec::FuncProto,
    inputs: &[(Address, int4)],
) -> bool {
    let Some((registers, stack)) = convention_inputs(proto) else { return false };
    let Some(walk) = entry_walk(arch, entry).filter(|w| w.answers()) else { return false };
    let stubs = Rc::clone(&arch.plt_local);
    registers
        .iter()
        .filter(|(a, s)| !crate::kuna_entryreads::overlaps(inputs, a, *s))
        .all(|(a, s)| never_taken(arch, &stubs, Some(data), &walk, a, *s, 0, &mut vec![entry.clone()]))
        && !reads_stack_arguments(data, stack.as_ref())
        && tail_calls_read_no_stack_argument(arch, data)
}

/// Does every tail call of `data` (a call at the address of a return) leave
/// for a callee proven to read no stack argument? A tail call hands on the
/// stack as it came in, so the callee's stack arguments are the function's
/// own: `fs(long a, struct big s) { sink = a; return g(s); }` jumps to `g`,
/// which reads `s` from `[RSP+8]` up, and `fs`'s own body reads no stack slot.
/// A callee proves it by a locked fixed prototype at the call with no stack
/// parameter, or by its own statement (`takes_nothing_else`, `takes_nothing`).
fn tail_calls_read_no_stack_argument(arch: &Architecture, data: &Funcdata) -> bool {
    use kuna_base::space::spacetype;
    let returns: Vec<Address> = data
        .obank()
        .iter_all()
        .filter_map(|(_, op)| data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_RETURN).map(|o| o.get_addr().clone()))
        .collect();
    (0..data.num_calls()).map(|i| data.get_call_specs(i)).all(|fc| {
        let tail = data.obank().get(fc.get_op()).is_some_and(|o| returns.contains(o.get_addr()));
        if !tail {
            return true;
        }
        let proto = fc.proto();
        let declared = proto.is_input_locked()
            && !proto.is_dotdotdot()
            && (0..proto.num_params()).filter_map(|j| proto.get_param(j)).all(|p| {
                p.get_address().get_space().is_some_and(|sp| sp.get_type() != spacetype::IPTR_SPACEBASE)
            });
        declared
            || crate::p4_calls::kuna_protoorder::stated_key(fc.get_entry_address())
                .and_then(|k| arch.kuna_protoorder_types.get(&k))
                .is_some_and(|s| s.takes_nothing_else || s.takes_nothing)
    })
}

/// Where the indirect jump at `at` leaves for, when it is the jump of a thunk
/// the walk followed a call or a tail jump into: a function that starts at
/// most 12 bytes before it (a PLT stub's `jmp *GOT` at its entry or after
/// `endbr64`, AArch64's `br x17` after `adrp`, `ldr` and `add`). That is the
/// definition the image binds the stub to, or else the function itself, an
/// import's stub, whose callers' prototype for it then speaks for it. `stubs`
/// is `Architecture::plt_local`.
fn jump_destination(arch: &Architecture, stubs: &[(u64, u64)], at: &Address) -> Option<Address> {
    let space = at.get_space()?;
    let entry = [0u64, 4, 8, 12]
        .iter()
        .filter_map(|back| at.get_offset().checked_sub(*back))
        .map(|off| Address::new(Rc::clone(space), off))
        .find(|entry| arch.symboltab.function_display_name_across_scopes(entry).is_some())?;
    Some(bound_or_self(stubs, &entry))
}

/// The definition the image binds the PLT stub at `entry` to, or `entry`.
fn bound_or_self(stubs: &[(u64, u64)], entry: &Address) -> Address {
    crate::p4_calls::kuna_pltlocal::target_of(stubs, entry.get_offset())
        .and_then(|def| entry.get_space().map(|space| Address::new(Rc::clone(space), def)))
        .unwrap_or_else(|| entry.clone())
}

/// Does the prototype declared for `target` (a declaration, a library table's)
/// have a fixed list that passes nothing in `[reg, reg+size)`?
fn declared_fixed_without(arch: &Architecture, target: &Address, reg: &Address, size: int4) -> bool {
    arch.symboltab.function_proto_pieces_across_scopes(target).is_some_and(|pieces| {
        !pieces.has_open_input_tail()
            && crate::p4_calls::kuna_protoorder::model_storage(pieces, arch)
                .is_some_and(|storage| !crate::kuna_entryreads::overlaps(&storage, reg, size))
    })
}

/// Does the decompile `data` call `target` only with a locked, fixed prototype
/// that passes nothing in `[reg, reg+size)`, at least once?
fn declared_without(data: &Funcdata, target: &Address, reg: &Address, size: int4) -> bool {
    let mut calls = (0..data.num_calls()).map(|i| data.get_call_specs(i)).filter(|fc| fc.get_entry_address() == target).peekable();
    calls.peek().is_some()
        && calls.all(|fc| {
            let proto = fc.proto();
            proto.is_input_locked()
                && !proto.is_dotdotdot()
                && !(0..proto.num_params())
                    .filter_map(|j| proto.get_param(j))
                    .any(|p| crate::kuna_entryreads::overlaps(&[(p.get_address(), p.get_size())], reg, size))
        })
}

/// Does the body `walk` summarizes never take `[reg, reg+size)`, through the
/// direct callees it hands it to unwritten ([`takes_nothing_else`])? `data` is
/// the body's own decompile, for the export alone. `seen` holds the bodies
/// already asked, the first among them; a call back into one refuses.
fn never_taken(
    arch: &mut Architecture,
    stubs: &[(u64, u64)],
    data: Option<&Funcdata>,
    walk: &crate::kuna_calleedeadarg::CalleeEntryDead,
    reg: &Address,
    size: int4,
    depth: u32,
    seen: &mut Vec<Address>,
) -> bool {
    use crate::p4_calls::kuna_callkeep::{MAX_TREE_BODIES, MAX_TREE_DEPTH};
    if walk.traps_unwritten(reg, size) {
        return false;
    }
    let view: &Architecture = arch;
    let bound = |at: &Address| jump_destination(view, stubs, at);
    let Some(handed) = walk.never_takes_but_handed_bound(reg, size, &bound) else { return false };
    if !handed.is_empty() && depth >= MAX_TREE_DEPTH {
        return false;
    }
    handed.iter().all(|(handed, returns)| {
        // A call to a stub the image binds is a call to its definition, as
        // `kuna_pltlocal` builds it.
        let target = &bound_or_self(stubs, handed);
        // The walk ends a path at a call, so after one that returns the body
        // may read the register again ([`back_from_the_call`]).
        if *returns && !back_from_the_call(arch, data, handed, target, reg, size) {
            return false;
        }
        if data.is_some_and(|d| declared_without(d, target, reg, size)) || declared_fixed_without(arch, target, reg, size) {
            return true;
        }
        if seen.contains(target) || seen.len() >= MAX_TREE_BODIES {
            return false;
        }
        seen.push(target.clone());
        entry_walk(arch, target)
            .filter(|w| w.answers())
            .is_some_and(|w| never_taken(arch, stubs, None, &w, reg, size, depth + 1, seen))
    })
}

/// After a call to `called` (resolved to `target`) that returns, can the body
/// whose decompile is `data` not read `[reg, reg+size)` as the value it was
/// handed? The walk ends each path at a call, so it does not see a read after
/// one. GCC keeps a value in a call-clobbered register across a call whose
/// clobbers it knows (`-fipa-ra`): `fb(long a, double x) { sink = a;
/// barrier(); return x * 2.0; }` reads `x` in XMM0 after `barrier` returns.
/// The register comes back holding something else, or is never read again:
/// * the call goes through a thunk the dynamic linker resolves (a PLT stub,
///   bound or an import's), so no compiler could keep a value across it;
/// * or the callee writes the register on every path before it returns;
/// * or the body's decompile reads no value of the register it did not write
///   itself: no incoming Varnode there, no value a call leaves in it (a call's
///   output or the value a call kills it with) that anything reads. A body
///   with no decompile here (a callee's callee) proves nothing.
fn back_from_the_call(
    arch: &mut Architecture,
    data: Option<&Funcdata>,
    called: &Address,
    target: &Address,
    reg: &Address,
    size: int4,
) -> bool {
    let thunk = arch.kuna_is_import_slot(called) || entry_walk(arch, called).is_some_and(|w| w.only_jumps());
    if thunk {
        return true;
    }
    let writes =
        entry_walk(arch, target).is_some_and(|w| w.answers() && w.walked_every_path() && w.proves_dead_firmly(reg, size));
    writes || data.is_some_and(|d| !reads_register_from_outside(d, reg, size))
}

/// Does the decompile `data` read a value of `[reg, reg+size)` it did not write
/// itself: an incoming Varnode there, or a value there that a call left (its
/// result, as such or copied, cast or extended out of the call's own output,
/// or the value a call kills the register with) that something reads? A body
/// that reads `x` in XMM0 after a call to a function that leaves XMM0 alone
/// prints it as that call's result: `v1 = (double)barrier();`.
fn reads_register_from_outside(data: &Funcdata, reg: &Address, size: int4) -> bool {
    let overlaps = |at: &Address, n: int4| crate::kuna_entryreads::overlaps(&[(at.clone(), n)], reg, size);
    let incoming = data
        .vbank()
        .iter_def_flag(crate::varnode::varnode_flags::input)
        .any(|v| data.vbank().get(v).is_some_and(|vn| overlaps(vn.get_addr(), vn.get_size())));
    incoming
        || data.obank().iter_all().any(|(_, op)| {
            let Some(out) = data.obank().get(op).filter(|o| !o.is_dead()).and_then(|o| o.get_out()) else { return false };
            data.vbank()
                .get(out)
                .is_some_and(|vn| overlaps(vn.get_addr(), vn.get_size()) && !vn.has_no_descend())
                && left_by_a_call(data, out, 4)
        })
}

/// Is the value of `vn` one a call left: the output of a call, an indirect
/// creation, or one of those carried by a copy, a cast, an extension or a
/// truncation, at most `depth` steps back? A conversion is the body's own
/// value.
fn left_by_a_call(data: &Funcdata, vn: crate::context::VarnodeId, depth: u32) -> bool {
    let Some(op) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else { return false };
    match op.code() {
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => true,
        OpCode::CPUI_INDIRECT => op.is_indirect_creation(),
        OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT | OpCode::CPUI_SUBPIECE => {
            depth > 0 && op.get_in(0).is_some_and(|input| left_by_a_call(data, input, depth - 1))
        }
        _ => false,
    }
}

/// `off` in `space` as a signed offset from its base: a stack slot below the
/// entry's stack pointer is negative.
fn signed(space: &kuna_base::space::AddrSpace, off: uintb) -> i64 {
    kuna_base::address::sign_extend(off as i64, space.get_addr_size() as i32 * 8 - 1)
}

/// The prototype `ActionDefaultParams` locks call spec `i` to when it is a PLT
/// stub's own tail call to the export the image binds the stub to
/// ([`mark_bound_tail`]), or why the function is refused; `None` for every
/// other call. A call flow already seeded from the export's symbol (an
/// `--assert prototype` at the export locks it there) keeps that prototype,
/// the same declaration, and is held to the same proof.
///
/// The destination is certain, but the jump passes the stub's own arguments and
/// hands back the export's result, which only the export's prototype states,
/// so the call takes the whole of it or nothing. The stub must be a pure thunk
/// ([`hands_on_unchanged`]): then every parameter of the export's list reaches
/// the export as the stub received it, and the export's result reaches the
/// stub's caller, so the stub's prototype is the export's
/// ([`take_export_prototype`]) and the call passes all of it. The export's
/// prototype is
///
/// * a declared fixed list with its return (debug info, a library table, an
///   assertion), as at every other call to the export;
/// * otherwise the list the export's own decompile stated (`protoorder`), where
///   that statement proves its arity (`arity_sound`, no parameter fed only to a
///   variadic tail, and no argument past the list taken, [`takes_nothing_else`];
///   an empty list only where the export's body proves it takes nothing,
///   [`takes_nothing`]) and states the value the export returns.
///
/// Anything else refuses the stub (`Err`, the function's error): an open list
/// (a variadic declaration, or a recovery parked with room for more inputs),
/// whose arguments past the listed ones are the stub's caller's and no C call
/// forwards; an export this decompile states no prototype for; a statement
/// whose arity or return is not proven; a stub that is no pure thunk; or a list
/// the calling convention would not put where the statement found it. A
/// refused stub publishes no prototype, no document and no statement of its
/// own, and no C but the failure shell `kuna decompile`'s text prints for every
/// function whose decompile failed.
pub(crate) fn bound_tail_pieces(data: &Funcdata, i: int4) -> Result<Option<PrototypePieces>, String> {
    let fc = data.get_call_specs(i);
    if !fc.is_bound_tail() {
        return Ok(None);
    }
    let name = fc.get_name().to_string();
    let refuse = |why: &str| format!("gottailcall: the PLT stub of {name} is not decompiled: {why}");
    let entry = fc.get_entry_address().clone();
    let arch = data.get_arch();
    let model = arch.callee_proto_model(&entry);
    let seed = |pieces: &PrototypePieces| crate::p4_calls::kuna_slotdeindirect::seed(data, i, pieces, model.clone());
    if let Some(declared) = arch.callee_proto_pieces(&entry) {
        if declared.has_open_input_tail() {
            return Err(refuse(
                "its export's prototype is variadic or open-ended, so the arguments the stub forwards past the listed ones are unknown",
            ));
        }
        if declared.outtype.is_none() {
            return Err(refuse("its export's declared prototype states no return"));
        }
        let fp = seed(&declared)
            .ok_or_else(|| refuse("its export's declared prototype does not fit the calling convention"))?;
        let storage: Vec<(Address, int4)> =
            (0..fp.num_params()).filter_map(|j| fp.get_param(j)).map(|p| (p.get_address(), p.get_size())).collect();
        if let Some(what) = hands_on_unchanged(data, fc.get_op(), &storage) {
            return Err(refuse(&format!("it writes {what} before its jump, so it does not hand its arguments on unchanged")));
        }
        return Ok(Some(declared));
    }
    let Some(stated) = data.kuna_protoorder_types(&entry) else {
        return Err(refuse("this decompile states no prototype for its export"));
    };
    // An empty list proves nothing unless the export's body does ([`takes_nothing`]),
    // and a list only where the body takes nothing past it ([`takes_nothing_else`]).
    if !((stated.arity_sound && stated.takes_nothing_else) || stated.takes_nothing) || !stated.vararg_tail.is_empty() {
        return Err(refuse("its export's recovered parameter list is not proven complete"));
    }
    // Only a stated value says what the export returns. A recovered `void` is
    // no proof of one: a function that ends `call g; ret` is recovered `void`
    // whether or not it hands `g`'s result back, and only its callers settle
    // that (`kuna_voidret`). `return_hint_caller.c`'s `alloc_node` is stated
    // `void` and decompiled again returning the pointer `get_mem` gave it.
    // Only a declaration (above) gives a stub a `void` return.
    let Some((out_addr, out_size, outtype)) = &stated.output else {
        return Err(refuse(if stated.result.is_some() {
            "its export's statement does not state the value it returns"
        } else {
            "its export's recovered `void` return is not proven"
        }));
    };
    let storage: Vec<(Address, int4)> = stated.inputs.iter().map(|(a, s, _)| (a.clone(), *s)).collect();
    if let Some(what) = hands_on_unchanged(data, fc.get_op(), &storage) {
        return Err(refuse(&format!("it writes {what} before its jump, so it does not hand its arguments on unchanged")));
    }
    let pieces = PrototypePieces {
        name: name.clone(),
        outtype: Some(Rc::clone(outtype)),
        intypes: stated.inputs.iter().map(|(_, _, ct)| Rc::clone(ct)).collect(),
        innames: vec![String::new(); stated.inputs.len()],
        first_var_arg_slot: -1,
        output_storage: None,
        input_storage: Vec::new(),
        kuna_library_names: None,
        kuna_library_table: false,
        void_prototype_source: None,
    };
    let fp = seed(&pieces).ok_or_else(|| refuse("its export's recovered prototype does not fit the calling convention"))?;
    let placed = fp.num_params() as usize == storage.len()
        && storage.iter().enumerate().all(|(j, (a, s))| {
            fp.get_param(j as int4).is_some_and(|p| p.get_address() == *a && p.get_size() == *s)
        })
        && fp.get_output().get_address() == *out_addr
        && fp.get_output().get_size() == *out_size;
    if !placed {
        return Err(refuse("its export's parameters are not where the calling convention puts their types"));
    }
    Ok(Some(pieces))
}

/// Lock the bound stub `data`'s own prototype to `pieces`, the export's
/// prototype its tail call `i` takes ([`bound_tail_pieces`], which proved the
/// stub a pure thunk), with the stub's own parameter names; `Err` refuses the
/// stub when the lock does not take.
///
/// Recovery would not find this prototype. The stub's return value comes
/// straight from the call, and upstream's `ancestorOpUse` refuses a call's
/// result as evidence of a return ("a call is never a good indication of a
/// single parameter"), so a stub that no caller in the run reads came out
/// `void` while its tail call returned the export's `int`. A prototype the stub
/// already has (a declaration of its own, or the one `thunknames` copies from
/// a declared export) is kept. Run from `ActionDefaultParams`, before
/// `ActionPrototypeTypes` reads the stub's prototype; a pass restarted after
/// the store was dropped locks it again.
pub(crate) fn take_export_prototype(data: &mut Funcdata, i: int4, pieces: &PrototypePieces) -> Result<(), String> {
    let own = data.get_func_proto();
    if own.has_store() && (own.is_input_locked() || own.is_output_locked()) {
        return Ok(());
    }
    let model = data.get_arch().callee_proto_model(data.get_call_specs(i).get_entry_address());
    let mut stub = pieces.clone();
    stub.name = data.get_name().to_string();
    stub.innames = vec![String::new(); stub.intypes.len()];
    let applied = data.apply_locked_prototype_with_model(&stub, model);
    let own = data.get_func_proto();
    if applied.is_err() || !own.has_store() || !own.is_input_locked() || !own.is_output_locked() {
        return Err(format!(
            "gottailcall: the PLT stub of {} is not decompiled: its export's prototype does not fit the stub",
            data.get_call_specs(i).get_name()
        ));
    }
    Ok(())
}

/// Mark each call of the PLT stub `data` to the export the image binds it to:
/// its own jump, taken as a tail call. The binding is the one [`callable`]
/// takes the jump by and [`note_unproven`] checks, so every such call reaches
/// [`bound_tail_pieces`]. Runs after flow, before the pipeline, on every
/// decompile and redo (`seed_protoorder_types`).
pub(crate) fn mark_bound_tail(arch: &Architecture, data: &mut Funcdata) {
    let Some(dest) = bound_target(arch, data) else { return };
    let bound = key(data.get_address()).map(|(space, _)| (space, dest));
    for i in 0..data.num_calls() {
        if bound.is_some() && key(data.get_call_specs(i).get_entry_address()) == bound {
            data.get_call_specs_mut(i).set_bound_tail();
        }
    }
}

/// What a PLT stub writes, before the jump `call`, that its export could
/// read as an argument: the storage of a parameter in `inputs`, the stack
/// pointer, or memory. `None` for a pure thunk, whose only operations besides
/// the jump read memory or write registers outside `inputs`: the slot load,
/// `adrp x16` / `add x16`, `ldr x17`, `endbr64`, and a compiler spec's
/// injected no-op (the `r0 = r0` ARM's compiler spec injects for
/// `setISAMode`). A call, a branch or a store before the jump is no thunk.
fn hands_on_unchanged(data: &Funcdata, call: crate::context::OpId, inputs: &[(Address, int4)]) -> Option<&'static str> {
    use crate::p4_calls::kuna_entryreads::overlaps;
    let arch = data.get_arch();
    let unique = arch.manage().get_unique_space().map(|s| s.get_index());
    let register = arch.manage().get_space_by_name("register").map(|s| s.get_index());
    let sp: Vec<(Address, int4)> = arch
        .manage()
        .get_stack_space()
        .and_then(|stack| stack.get_spacebase(0).ok())
        .and_then(|v| v.space.map(|space| (Address::new(space, v.offset), v.size as int4)))
        .into_iter()
        .collect();
    for id in data.obank().iter_alive() {
        let Some(op) = data.obank().get(id) else { continue };
        if id == call || crate::p4_calls::kuna_passthrough::is_injected_noop(data, id) {
            continue;
        }
        match op.code() {
            OpCode::CPUI_RETURN => continue,
            OpCode::CPUI_STORE => return Some("memory"),
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => return Some("through another call"),
            OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND => return Some("past a branch"),
            _ => {}
        }
        let Some(out) = op.get_out().and_then(|v| data.vbank().get(v)) else { continue };
        let space = Some(out.get_space().get_index());
        if space == unique {
            continue;
        }
        if space != register {
            return Some("memory");
        }
        if overlaps(&sp, out.get_addr(), out.get_size()) {
            return Some("the stack pointer");
        }
        if overlaps(inputs, out.get_addr(), out.get_size()) {
            return Some("an argument register");
        }
    }
    None
}

/// Has the flow so far reached a return that is no tail call: a RETURN with
/// no call at its instruction?
fn returns_on_its_own(data: &Funcdata) -> bool {
    let obank = data.obank();
    obank.iter_code(OpCode::CPUI_RETURN).any(|r| {
        let Some(o) = obank.get(r) else { return false };
        o.get_halt_type() == 0
            && !obank.iter_at(o.get_addr()).any(|(_, id)| {
                obank.get(id).is_some_and(|c| matches!(c.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
            })
    })
}

/// File what the function entered at `entry` lets a tail call to it say, and
/// each callee it followed a one-destination table into while that callee was
/// not yet filed.
///
/// Run after `protoorder` parked the function's statement. A declared
/// prototype is `tailcalljump`'s to read, and a variadic or model-less
/// recovery states nothing a call could carry.
pub fn record(arch: &mut Architecture, entry: &Address, data: &Funcdata) {
    if !arch.kuna_gottailcall.recording {
        return;
    }
    let Some(own) = key(entry) else { return };
    arch.kuna_gottailcall.note_parked(own);
    let taken: Vec<Key> = {
        let mut t = arch.kuna_gottailcall.taken.borrow_mut();
        let mine: Vec<Key> = t.iter().filter(|(c, _)| *c == own).map(|(_, k)| *k).collect();
        t.retain(|(c, _)| *c != own);
        mine
    };
    let bound: Vec<Key> = {
        let mut b = arch.kuna_gottailcall.bound.borrow_mut();
        let mine: Vec<Key> = b.iter().filter(|(c, _)| *c == own).map(|(_, k)| *k).collect();
        b.retain(|(c, _)| *c != own);
        mine
    };
    let bound_lost = bound.iter().any(|k| loses(arch, data, *k));
    let lost: Vec<Key> = taken.into_iter().filter(|k| loses(arch, data, *k)).collect();
    for k in &lost {
        arch.kuna_gottailcall.refused.insert((own, *k));
        arch.kuna_gottailcall.waiting.entry(*k).or_default().insert(own);
    }
    match callable_by_recovery(arch, entry, data).filter(|_| lost.is_empty() && !bound_lost) {
        Some(stated) => arch.kuna_gottailcall.callable.insert(own, stated),
        None => arch.kuna_gottailcall.callable.remove(&own),
    };
    let followed: Vec<Key> = {
        let mut f = arch.kuna_gottailcall.followed.borrow_mut();
        let mine: Vec<Key> = f.iter().filter(|(c, k)| *c == own && *k != own).map(|(_, k)| *k).collect();
        f.retain(|(c, _)| *c != own);
        mine
    };
    // A bound stub decompiled before its export is filed took the tail call
    // with nothing stated; it waits like a caller that copied a callee in.
    for k in followed.into_iter().chain(bound) {
        if k != own && !arch.kuna_gottailcall.callable.contains_key(&k) {
            arch.kuna_gottailcall.waiting.entry(k).or_default().insert(own);
        }
    }
}

/// Did the tail call to `callee` lose what the copied-in body would show: the
/// callee returns a value and the caller came out returning nothing, or a call
/// to it passes fewer arguments than its statement names?
fn loses(arch: &Architecture, data: &Funcdata, callee: Key) -> bool {
    let Some(c) = arch.kuna_gottailcall.callable.get(&callee) else { return false };
    let own_void = data.get_func_proto().get_output_type().is_none_or(|t| t.get_metatype() == type_metatype::TYPE_VOID);
    if c.returns && own_void {
        return true;
    }
    let wanted = arch.kuna_protoorder_types.get(&callee).map_or(0, |s| s.inputs.len() as int4);
    (0..data.num_calls()).any(|i| {
        let fc = data.get_call_specs(i);
        key(fc.get_entry_address()) == Some(callee)
            && data.obank().get(fc.get_op()).is_some_and(|o| o.num_input() - 1 < wanted)
    })
}

/// `Some(stated)` when a tail call to this function loses nothing: it takes
/// and returns nothing (`false`), or its statement fixes what it takes and
/// what it returns (`true`).
fn callable_by_recovery(arch: &mut Architecture, entry: &Address, data: &Funcdata) -> Option<Callee> {
    if arch.symboltab.function_proto_pieces_across_scopes(entry).is_some() {
        return None;
    }
    let proto = data.get_func_proto();
    if !proto.has_store() || !proto.has_model() || proto.is_model_unknown() || proto.is_dotdotdot() {
        return None;
    }
    let returns = proto.get_output_type().is_some_and(|t| t.get_metatype() != type_metatype::TYPE_VOID);
    if proto.num_params() == 0 && !returns {
        return Some(Callee { stated: false, returns });
    }
    let stated = Rc::clone(arch.kuna_protoorder_types.get(&key(entry)?)?);
    if (returns && stated.output.is_none()) || !takes_every_input(arch, entry, &stated) {
        return None;
    }
    Some(Callee { stated: true, returns })
}

/// Does the callee's body take every parameter its statement names, as
/// passthrough asks before it forwards one: each is a register its entry
/// probe reads (any read for a list that is an arity claim, the low byte
/// otherwise) or hands on to a callee that takes it. A parameter passthrough
/// would not forward is one the copied-in body still shows.
fn takes_every_input(
    arch: &mut Architecture,
    entry: &Address,
    stated: &crate::p4_calls::kuna_protoorder::RecoveredTypes,
) -> bool {
    use crate::p4_calls::kuna_entryreads::overlaps;
    if stated.inputs.iter().any(|(a, _, _)| !crate::p4_calls::kuna_calleearitybody::is_register(a)) {
        return false;
    }
    if stated.inputs.is_empty() {
        return true;
    }
    let Some(reg_idx) = arch.manage().get_space_by_name("register").map(|s| s.get_index()) else { return false };
    let facts = crate::p4_calls::kuna_calleedeadarg::probe_cached(arch, entry, reg_idx).filter(|f| f.is_complete());
    stated.inputs.iter().all(|(a, s, _)| {
        overlaps(&stated.passes, a, *s)
            || match &facts {
                Some(f) if stated.arity_sound => f.proves_input(a, *s),
                Some(f) => f.reads_low_byte(a, *s, false, true),
                None => overlaps(&stated.reads, a, *s),
            }
    })
}

/// Drop the function's recovered-tail-call warnings that a new flow of it in
/// a callee-first run does not raise again (`pending`). A redo can refuse a
/// tail call the first decompile took, and the stale `// tail-call` would
/// print on the body the redo copies in.
pub(crate) fn clear_stale_warnings(arch: &mut Architecture, entry: &Address, pending: &[(uint4, Address, String)]) {
    if !arch.kuna_gottailcall.recording {
        return;
    }
    arch.commentdb.retain_comments(|c| {
        &c.func_addr != entry
            || c.tp != crate::architecture::comment_type::warning
            || !c.text.contains(": recovered tail call -> introduced call to ")
            || pending.iter().any(|(tp, ad, txt)| *tp == c.tp && *ad == c.addr && *txt == c.text)
    });
}

/// The callers to decompile again: each one that followed a table into a
/// callee that is now filed, once every callee it copied in has been
/// decompiled, and each one refused a tail call at once.
pub fn due(arch: &mut Architecture) -> BTreeSet<Key> {
    arch.kuna_gottailcall.take_due()
}

/// The bound PLT stubs to decompile once more: each one whose export was
/// decompiled again after the stub's first decompile in the run, or since the
/// last time this named it. Each is taken off the ledger's first reads, so the
/// redo the caller makes of it, whose result the caller keeps, is its first
/// read from then on.
///
/// A stub takes its export's prototype, or is refused, on the statement the
/// export's decompiles have parked so far ([`bound_tail_pieces`]). The run
/// decompiles the export again (its callers settle its return, `voidret`; its
/// narrow return's signedness, `narrowret`; votes; sweeps), and each such
/// decompile parks another statement. `return_hint_caller.c`'s `alloc_node` is
/// first stated `void`, which refuses its stub, and is then decompiled again
/// returning `get_mem`'s pointer; libpng's `png_handle_as_unknown` is first
/// stated `char` and in the end `unsigned char`. Each round keeps or drops a
/// redo by its own rules (a refusal never replaces a body), so the stub's
/// result may rest on any statement the export parked after the stub's first
/// decompile. Nothing reads a stub's statement back (a call through a stub is
/// built at the export, `kuna_pltlocal`), so the redo changes the stub alone.
pub fn take_stale_stubs(arch: &mut Architecture) -> BTreeSet<Key> {
    arch.kuna_gottailcall.take_stale_stubs()
}

/// Is the trace of the run's stub redos, and of the redos a round drops and
/// whose statements it puts back, on (`KUNA_GOTTAILCALL_TRACE=1`)?
pub fn trace() -> bool {
    std::env::var("KUNA_GOTTAILCALL_TRACE").is_ok_and(|v| v != "0" && !v.is_empty())
}

impl Ledger {
    /// Note that a decompile of `k` reached [`record`].
    fn note_parked(&mut self, k: Key) {
        *self.parked.entry(k).or_default() += 1;
    }

    /// Note that a decompile of the bound stub `stub` reads `export`'s
    /// statement as it stands: the first such read is kept until
    /// [`Ledger::take_stale_stubs`] takes it.
    fn note_read(&self, stub: Key, export: Key) {
        let at = self.parked.get(&export).copied().unwrap_or(0);
        self.first_read.borrow_mut().entry(stub).or_insert((export, at));
    }

    /// [`take_stale_stubs`] over the ledger.
    pub fn take_stale_stubs(&mut self) -> BTreeSet<Key> {
        if !self.recording {
            return BTreeSet::new();
        }
        let parked = &self.parked;
        let mut stale = BTreeSet::new();
        self.first_read.get_mut().retain(|stub, (export, at)| {
            let again = parked.get(export).copied().unwrap_or(0) != *at;
            if again {
                stale.insert(*stub);
            }
            !again
        });
        stale
    }

    /// [`due`] over the ledger, taking each caller it names off every waiting
    /// list. Waiting for the last planned callee redoes a caller that copied
    /// in many callees (a `switch` of PIC tail calls) once, not once per
    /// callee.
    pub fn take_due(&mut self) -> BTreeSet<Key> {
        if !self.recording {
            return BTreeSet::new();
        }
        // A stub `bound_tail_pieces` refused never reached `record`, so its pair
        // is still in `bound`. It waits for its export to be decompiled, which
        // may state the prototype it lacked; once the export is decompiled a
        // refusal stands, so a stub is redone for it at most once.
        for (stub, export) in std::mem::take(self.bound.get_mut()) {
            if stub != export && !self.settled(&export) {
                self.stubs.insert(stub, export);
            }
        }
        let mut out: BTreeSet<Key> =
            self.stubs.iter().filter(|(_, export)| self.settled(export)).map(|(stub, _)| *stub).collect();
        self.stubs.retain(|stub, _| !out.contains(stub));
        if self.waiting.is_empty() {
            return out;
        }
        let mut awaits: BTreeMap<Key, Vec<Key>> = BTreeMap::new();
        for (k, callers) in &self.waiting {
            for c in callers {
                awaits.entry(*c).or_default().push(*k);
            }
        }
        let filed = |k: &Key| self.callable.contains_key(k);
        let due: BTreeSet<Key> = awaits
            .into_iter()
            .filter(|(c, ks)| {
                ks.iter().any(|k| filed(k) && self.refused.contains(&(*c, *k)))
                    || (ks.iter().any(filed) && ks.iter().all(|k| self.settled(k)))
            })
            .map(|(c, _)| c)
            .collect();
        for callers in self.waiting.values_mut() {
            callers.retain(|c| !due.contains(c));
        }
        self.waiting.retain(|_, callers| !callers.is_empty());
        out.extend(due);
        out
    }

    /// Has the run decompiled `k`, or will it never: `k` is not in its plan?
    fn settled(&self, k: &Key) -> bool {
        self.seen.contains(k) || !self.planned.contains(k)
    }
}

#[cfg(test)]
#[path = "kuna_gottailcall/tests.rs"]
mod tests;
