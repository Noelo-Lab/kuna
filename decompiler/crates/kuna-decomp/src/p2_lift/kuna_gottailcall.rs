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
//!   the call that prototype where it is proven: a declared fixed prototype, or
//!   the one the export's own decompile stated, for a stub that hands every
//!   argument on unchanged. Any other stub keeps the arguments and the return
//!   recovery finds, and [`note_unproven`] says at the call why they are not
//!   proven. A callee-first run applies this to the bound stubs last, once
//!   each, after every round (`callee_first.rs (decompile_bound_stubs)`), when
//!   the export's statement is settled. In the rounds themselves
//!   ([`Ledger::rounds`]) a stub is decompiled as any other function is, and
//!   its jump is a tail call only where the image's read-only slot already
//!   names the export: what a round reads of a stub, its readers above all,
//!   decides which ordinary functions are decompiled again.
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
use crate::infra::architecture::{ArchWarning, Architecture};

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
    /// Whether the run is still in its rounds, where a bound PLT stub does not
    /// take its export's prototype yet ([`bound_export`]).
    pub rounds: bool,
    /// What was said of the bound PLT stubs before the rounds ([`end_rounds`]).
    pub told: Vec<ArchWarning>,
    /// `(stub, export)` tail calls of a PLT stub bound to its export in a
    /// round's decompile [`record`] has not yet checked. A loss is no refusal:
    /// the destination is certain, and refusing would copy the export's body.
    pub bound: RefCell<BTreeSet<(Key, Key)>>,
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
}

/// Start the ledger of a callee-first run that decompiles `planned`, in its
/// rounds.
pub fn start_rounds(arch: &mut Architecture, planned: BTreeSet<Key>) {
    let bound = |at: &Address| crate::p4_calls::kuna_pltlocal::target_of(&arch.plt_local, at.get_offset()).is_some();
    let told = arch.commentdb.comments().iter().filter(|c| bound(&c.func_addr)).cloned().collect();
    arch.kuna_gottailcall = Ledger { recording: true, rounds: true, planned, told, ..Default::default() };
}

/// End the rounds: the bound PLT stubs keyed `stubs` are decompiled next, with
/// their exports' prototypes. What the rounds said of a stub, that its jump
/// goes through the slot above all, and what they concluded about its return
/// (`kuna_voidret::forget_stubs`) describe a body the run does not print.
pub fn end_rounds(arch: &mut Architecture, stubs: &BTreeSet<Key>) {
    arch.kuna_gottailcall.rounds = false;
    let told = std::mem::take(&mut arch.kuna_gottailcall.told);
    arch.commentdb.retain_comments(|c| key(&c.func_addr).is_none_or(|k| !stubs.contains(&k)) || told.contains(c));
    crate::p4_calls::kuna_voidret::forget_stubs(arch, stubs);
}

/// Is a tail call from `data` to `dest` taken? It is where `data` is a PLT stub
/// the image's relocations bind to `dest` (`kuna_pltlocal`): the dynamic linker
/// fills the stub's slot with `dest`, at load or on the first call, and
/// following that table would print `dest`'s body at the stub's address. An ARM
/// stub's Thumb entry is bound as its stub is, and reaches the definition
/// through that stub. That match is evidence of the destination only; the
/// export's prototype says what a stub's call passes and returns
/// ([`bound_tail_pieces`]), and a Thumb entry's is checked by
/// [`note_unproven`]. Elsewhere the tail call loses nothing, which depends
/// on what this run recorded. A callee that returns a value hands it back only
/// where every return of the caller is a tail call: passthrough takes no tail
/// call's result beside a return of the caller's own.
pub fn callable(arch: &Architecture, data: &Funcdata, dest: &Address) -> bool {
    let bound = bound_target(arch, data);
    let through = |stub| crate::p4_calls::kuna_pltlocal::target_of(&arch.plt_local, stub);
    if bound.is_some_and(|b| b == dest.get_offset() || Some(b) == through(dest.get_offset())) {
        let ledger = &arch.kuna_gottailcall;
        if let (true, Some((space, _)), Some(own)) = (ledger.rounds, key(dest), key(data.get_address())) {
            ledger.bound.borrow_mut().insert((own, (space, bound.unwrap_or_default())));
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

/// The export the image binds the function `data` to, when it is a PLT stub.
fn bound_target(arch: &Architecture, data: &Funcdata) -> Option<uintb> {
    crate::p4_calls::kuna_pltlocal::target_of(&arch.plt_local, data.get_address().get_offset())
}

/// The export the image binds the PLT stub `data` to ([`bound_target`]), in the
/// stub's own space; `None` for every other function, an ARM stub's Thumb entry
/// among them, whose jump goes to the stub, and for every function while a
/// callee-first run is in its rounds ([`Ledger::rounds`]). A drive with no
/// callee-first run behind it decompiles that export as the export's own
/// decompile is before the stub's pipeline runs
/// (`decompile_drive.rs (recover_own_export)`).
pub(crate) fn bound_export(arch: &Architecture, data: &Funcdata) -> Option<Address> {
    let entry = data.get_address();
    let dest = bound_target(arch, data).filter(|_| !arch.kuna_gottailcall.rounds)?;
    if crate::p4_calls::kuna_pltlocal::is_thumb_entry(&arch.plt_local, entry.get_offset()) {
        return None;
    }
    let space = entry.get_space()?;
    Some(Address::new(Rc::clone(space), dest))
}

/// How [`note_unproven`]'s warning begins, before why the call is unproven.
const UNPROVEN: &str = "gottailcall: unproven tail call: ";

/// Why a call to the export that recovery found only by reading the slot, after
/// `ActionDefaultParams` ran, is unproven (`option tailcalljump off`).
const LATE: &str = "its export was found only after the stub's arguments were settled";

/// Why a call that takes the list the export's body proves is unproven after
/// all: a caller that passes fewer arguments says the list holds a register the
/// body only hands on.
const COUNT: &str = "a caller of its export passes fewer arguments than its recovered list names";

/// Warn at each tail call of a PLT stub to its bound export that
/// [`bound_tail_pieces`] could not give the export's whole prototype, and say
/// why. The destination is certain, so the C names the export; the arguments
/// and the return are what recovery found, and may lack one. A redo of the stub
/// drops the warning an earlier decompile of it published and raises it again
/// only where it holds.
///
/// An ARM stub's Thumb entry is no pure stub of its own: its jump goes to the
/// stub behind it, and it keeps the rule of its own ([`note_short_entry`]).
pub(crate) fn note_unproven(arch: &mut Architecture, data: &mut Funcdata) {
    let Some(export) = bound_export(arch, data) else { return note_short_entry(arch, data) };
    let entry = data.get_address().clone();
    arch.commentdb.retain_comments(|c| c.func_addr != entry || !c.text.contains(UNPROVEN));
    let declared = arch.symboltab.function_proto_pieces_across_scopes(&export).is_some();
    let sites: Vec<(Address, String)> = (0..data.num_calls())
        .filter_map(|i| {
            let fc = data.get_call_specs(i);
            let op = data.obank().get(fc.get_op()).filter(|o| !o.is_dead())?;
            let late = !fc.is_bound_tail() && *fc.get_entry_address() == export;
            let disputed = || {
                let fewest = arch.kuna_voidret.fewest_passed.get(&key(&export)?)?;
                (!declared && *fewest < op.num_input() - 1).then_some(COUNT)
            };
            let why = fc.bound_tail_doubt().or(late.then_some(LATE)).or_else(disputed)?;
            Some((op.get_addr().clone(), format!("{UNPROVEN}{why}")))
        })
        .collect();
    for (site, why) in sites {
        data.warning(&why, &site);
    }
}

/// The warning of an ARM stub's Thumb entry whose call lacks an argument or a
/// return.
const SHORT: &str = "gottailcall: arguments of this tail call are unknown";

/// [`note_unproven`] for the Thumb entry in front of an ARM stub: warn where
/// its call passes less than the declared prototype or the statement of what
/// the stub is bound to names, or loses its return, and repeat the stub's own
/// warning ([`note_unproven`]), whose prototype the entry takes.
fn note_short_entry(arch: &mut Architecture, data: &mut Funcdata) {
    let Some(dest) = bound_target(arch, data) else { return };
    let entry = data.get_address().clone();
    // The Thumb entry of an import's stub is bound to the stub. An import
    // that declares nothing has no statement to wait for: its call is proven
    // where it forwards every input the entry itself takes.
    let import = entry.get_space().is_some_and(|s| arch.loader_call_imports.contains(&Address::new(Rc::clone(s), dest)));
    let own_inputs = data.get_func_proto().num_params();
    arch.commentdb.retain_comments(|c| c.func_addr != entry || !(c.text.ends_with(SHORT) || c.text.contains(UNPROVEN)));
    let stub = entry.get_space().map(|s| Address::new(Rc::clone(s), entry.get_offset().wrapping_add(4)));
    let doubt = arch
        .commentdb
        .comments()
        .iter()
        .find(|c| Some(&c.func_addr) == stub.as_ref() && c.text.contains(UNPROVEN))
        .and_then(|c| c.text.find(UNPROVEN).map(|at| c.text[at..].to_string()));
    let own_returns =
        data.get_func_proto().get_output_type().is_some_and(|t| t.get_metatype() != type_metatype::TYPE_VOID);
    let sites: Vec<(Address, String)> = (0..data.num_calls())
        .filter_map(|i| {
            let fc = data.get_call_specs(i);
            let op = data.obank().get(fc.get_op()).filter(|o| !o.is_dead())?;
            let callee = fc.get_entry_address();
            if key(callee) != key(data.get_address()).map(|(space, _)| (space, dest)) {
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
                    (import && op.num_input() - 1 >= own_inputs)
                        || arch.pass_through
                        && data.kuna_protoorder_types(callee).is_some_and(|s| {
                            op.num_input() - 1 >= s.inputs.len() as int4
                                && ((s.output.is_none() && !returns) || own_returns)
                        })
                }
            };
            let why = if proven { doubt.clone()? } else { SHORT.to_string() };
            Some((op.get_addr().clone(), why))
        })
        .collect();
    for (site, why) in sites {
        data.warning(&why, &site);
    }
}

/// Is there a warning, in either wording, at a tail call of the function `data`, so
/// that what the stub hands its export is unknown?
pub fn left_unproven(arch: &Architecture, data: &Funcdata) -> bool {
    arch.commentdb.comments().iter().any(|c| &c.func_addr == data.get_address() && (c.text.contains(UNPROVEN) || c.text.ends_with(SHORT)))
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
/// * The walk does not end a path at a call that returns ([`carried_walk`]): GCC
///   keeps a value in a call-clobbered register across a call to a local
///   function whose clobbers it knows (`-fipa-ra`), so past every such call the
///   register is still the caller's unless the callee writes it on every path,
///   and every later read, call, tail jump or system call meets it under the
///   rules above. Only a call to a thunk the dynamic linker resolves ends it.
///
/// The caller has asked the stack's half already ([`reads_no_stack_argument`]):
/// `data` has no incoming Varnode from the first stack argument up (a list
/// `arity_sound` accepts is all registers), and each tail call, which hands the
/// stack on as it came in, leaves for a callee proven to read none.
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
    let Some((registers, _)) = convention_inputs(proto) else { return false };
    let Some(walk) = carried_walk(arch, entry).filter(|w| w.answers()) else { return false };
    let stubs = Rc::clone(&arch.plt_local);
    registers
        .iter()
        .filter(|(a, s)| !crate::kuna_entryreads::overlaps(inputs, a, *s))
        .all(|(a, s)| never_taken(arch, &stubs, Some(data), &walk, a, *s, 0, &mut vec![entry.clone()]))
}

/// Does the image bind a PLT stub to the function at `entry`?
pub(crate) fn has_stub(arch: &Architecture, entry: &Address) -> bool {
    arch.plt_local.iter().any(|&(_, definition)| definition == entry.get_offset())
}

/// Does the function whose own decompile `data` recovered `proto` read no stack
/// argument, and leave by no tail call that may read one of its caller's
/// ([`tail_calls_read_no_stack_argument`])? `false` where the convention is not
/// modeled.
pub(crate) fn reads_no_stack_argument(arch: &Architecture, data: &Funcdata, proto: &crate::fspec::FuncProto) -> bool {
    convention_inputs(proto).is_some_and(|(_, stack)| !reads_stack_arguments(data, stack.as_ref()))
        && tail_calls_read_no_stack_argument(arch, data)
}

/// Does every tail call of `data` (a call at the address of a return) leave
/// for a callee proven to read no stack argument? A tail call hands on the
/// stack as it came in, so the callee's stack arguments are the function's
/// own: `fs(long a, struct big s) { sink = a; return g(s); }` jumps to `g`,
/// which reads `s` from `[RSP+8]` up, and `fs`'s own body reads no stack slot.
/// A callee proves it by a locked fixed prototype at the call with no stack
/// parameter, or by its own statement ([`reads_no_stack_argument`]).
fn tail_calls_read_no_stack_argument(arch: &Architecture, data: &Funcdata) -> bool {
    use kuna_base::space::spacetype;
    if data.num_calls() == 0 {
        return true;
    }
    let returns: Vec<Address> = data
        .obank()
        .iter_code(OpCode::CPUI_RETURN)
        .filter_map(|op| data.obank().get(op).map(|o| o.get_addr().clone()))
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
                .is_some_and(|s| s.no_stack_argument)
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
    handed.iter().all(|(handed, _)| {
        // A call to a stub the image binds is a call to its definition, as
        // `kuna_pltlocal` builds it.
        let target = &bound_or_self(stubs, handed);
        if data.is_some_and(|d| declared_without(d, target, reg, size)) || declared_fixed_without(arch, target, reg, size) {
            return true;
        }
        if seen.contains(target) || seen.len() >= MAX_TREE_BODIES {
            return false;
        }
        seen.push(target.clone());
        carried_walk(arch, target)
            .filter(|w| w.answers())
            .is_some_and(|w| never_taken(arch, stubs, None, &w, reg, size, depth + 1, seen))
    })
}

/// The entry walk of the function at `entry` carried past every call that
/// returns ([`crate::kuna_calleedeadarg::probe_through_calls`]), so a register
/// still holding the caller's value after one is followed to a later read, call,
/// tail jump or system call. Cached: the proof asks for a body once per register
/// and per export that reaches it.
fn carried_walk(arch: &mut Architecture, entry: &Address) -> Option<Rc<crate::kuna_calleedeadarg::CalleeEntryDead>> {
    let k = key(entry)?;
    if let Some(walk) = arch.kuna_carried_walks.get(&k) {
        return walk.clone();
    }
    let reg_idx = arch.manage().get_space_by_name("register").map(|s| s.get_index()).filter(|&i| i >= 0)?;
    let walk = crate::kuna_calleedeadarg::probe_through_calls(arch, entry, reg_idx).map(Rc::new);
    arch.kuna_carried_walks.insert(k, walk.clone());
    walk
}

/// `off` in `space` as a signed offset from its base: a stack slot below the
/// entry's stack pointer is negative.
fn signed(space: &kuna_base::space::AddrSpace, off: uintb) -> i64 {
    kuna_base::address::sign_extend(off as i64, space.get_addr_size() as i32 * 8 - 1)
}

/// The prototype a bound stub's tail call takes ([`bound_tail_pieces`]).
pub(crate) struct BoundTail {
    pub pieces: PrototypePieces,
    /// Why it is not proven to be the export's whole prototype, to warn with.
    pub doubt: Option<String>,
}

/// The prototype `ActionDefaultParams` locks call spec `i` to when it is a PLT
/// stub's own tail call to the export the image binds the stub to
/// ([`mark_bound_tail`]), or why none is proven; `None` for every
/// other call. A call flow already seeded from the export's symbol (an
/// `--assert prototype` at the export locks it there) keeps that prototype,
/// the same declaration, and is held to the same proof.
///
/// The destination is certain, but the jump passes the stub's own arguments and
/// hands back the export's result, which only the export's prototype states,
/// so the call takes the whole of it or none. The stub must be a pure thunk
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
/// Anything else is unproven (`Err`, the reason): an open list
/// (a variadic declaration, or a recovery parked with room for more inputs),
/// whose arguments past the listed ones are the stub's caller's and no C call
/// forwards; an export this decompile states no prototype for; a statement
/// whose arity or return is not proven; a stub that is no pure thunk; or a list
/// the calling convention would not put where the statement found it. Such a
/// call is left to recovery, which is right more often than not (libraries
/// linked `-z now` on 22 targets: twenty stubs right for each one wrong), and
/// [`note_unproven`] warns at it with the reason.
///
/// One unproven list is given all the same, beside the reason to warn: one that
/// reaches the stack. Recovery forwards no stack argument, so it leaves an
/// i386 stub none at all, while the export's body reads each one it lists; and
/// a list past the last register names every register before it.
pub(crate) fn bound_tail_pieces(data: &Funcdata, i: int4) -> Result<Option<BoundTail>, String> {
    let fc = data.get_call_specs(i);
    if !fc.is_bound_tail() {
        return Ok(None);
    }
    let entry = fc.get_entry_address().clone();
    let arch = data.get_arch();
    let model = arch.callee_proto_model(&entry);
    let seed = |pieces: &PrototypePieces| crate::p4_calls::kuna_slotdeindirect::seed(data, i, pieces, model.clone());
    if let Some(declared) = arch.callee_proto_pieces(&entry) {
        if declared.has_open_input_tail() {
            return Err("its export's prototype is variadic or open-ended, so the arguments the stub forwards past the listed ones are unknown".to_string());
        }
        if declared.outtype.is_none() {
            return Err("its export's declared prototype states no return".to_string());
        }
        let fp = seed(&declared)
            .ok_or_else(|| "its export's declared prototype does not fit the calling convention".to_string())?;
        let storage: Vec<(Address, int4)> =
            (0..fp.num_params()).filter_map(|j| fp.get_param(j)).map(|p| (p.get_address(), p.get_size())).collect();
        if let Some(what) = hands_on_unchanged(data, fc.get_op(), &storage) {
            return Err(format!("the stub writes {what} before its jump, so it does not hand its arguments on unchanged"));
        }
        return Ok(Some(BoundTail { pieces: declared, doubt: None }));
    }
    let Some(stated) = data.kuna_protoorder_types(&entry) else {
        return Err("this decompile states no prototype for its export".to_string());
    };
    // An empty list proves nothing unless the export's body does ([`takes_nothing`]),
    // and a list only where the body takes nothing past it ([`takes_nothing_else`]).
    let mut doubt = None;
    let on_stack = stated.inputs.iter().any(|(a, _, _)| !crate::p4_calls::kuna_calleearitybody::is_register(a));
    if !((stated.arity_sound && stated.takes_nothing_else) || stated.takes_nothing) || !stated.vararg_tail.is_empty() {
        let why = "its export's recovered parameter list is not proven complete".to_string();
        if !on_stack || !stated.vararg_tail.is_empty() {
            return Err(why);
        }
        doubt = Some(why);
    }
    // Only a stated value says what the export returns. A recovered `void` is
    // no proof of one: a function that ends `call g; ret` is recovered `void`
    // whether or not it hands `g`'s result back, and only its callers settle
    // that (`kuna_voidret`). `return_hint_caller.c`'s `alloc_node` is stated
    // `void` and decompiled again returning the pointer `get_mem` gave it.
    // Only a declaration (above) gives a stub a `void` return.
    let outtype = match &stated.output {
        Some((_, _, outtype)) => Rc::clone(outtype),
        None if stated.result.is_some() => {
            return Err("its export's statement does not state the value it returns".to_string());
        }
        None => {
            let why = "its export's recovered `void` return is not proven".to_string();
            let void = arch.types().and_then(|t| t.get_type_void().ok()).filter(|_| on_stack);
            let Some(void) = void else { return Err(why) };
            doubt.get_or_insert(why);
            void
        }
    };
    let storage: Vec<(Address, int4)> = stated.inputs.iter().map(|(a, s, _)| (a.clone(), *s)).collect();
    if let Some(what) = hands_on_unchanged(data, fc.get_op(), &storage) {
        return Err(format!("the stub writes {what} before its jump, so it does not hand its arguments on unchanged"));
    }
    let pieces = PrototypePieces {
        name: fc.get_name().to_string(),
        outtype: Some(outtype),
        intypes: stated.inputs.iter().map(|(_, _, ct)| Rc::clone(ct)).collect(),
        innames: vec![String::new(); stated.inputs.len()],
        first_var_arg_slot: -1,
        output_storage: None,
        input_storage: Vec::new(),
        kuna_library_names: None,
        kuna_library_table: false,
        void_prototype_source: None,
    };
    let fp = seed(&pieces).ok_or_else(|| "its export's recovered prototype does not fit the calling convention".to_string())?;
    let placed = fp.num_params() as usize == storage.len()
        && storage.iter().enumerate().all(|(j, (a, s))| {
            fp.get_param(j as int4).is_some_and(|p| p.get_address() == *a && p.get_size() == *s)
        })
        && stated.output.as_ref().is_none_or(|(addr, size, _)| {
            (is_temporary(addr) || fp.get_output().get_address() == *addr) && fp.get_output().get_size() == *size
        });
    if !placed {
        return Err("its export's parameters are not where the calling convention puts their types".to_string());
    }
    Ok(Some(BoundTail { pieces, doubt }))
}

/// Is `addr` a temporary of the decompile that stated it? A value converted as
/// it is returned is stated there, and not in the register the calling
/// convention returns it in.
pub(crate) fn is_temporary(addr: &Address) -> bool {
    addr.get_space().is_some_and(|s| s.get_type() == kuna_base::space::spacetype::IPTR_INTERNAL)
}

/// Lock the bound stub `data`'s own prototype to `pieces`, the export's
/// prototype its tail call `i` takes ([`bound_tail_pieces`], which proved the
/// stub a pure thunk), with the stub's own parameter names; `Err` when the
/// lock does not take.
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
        return Err("its export's prototype does not fit the stub".to_string());
    }
    Ok(())
}

/// Mark each call of the PLT stub `data` to the export the image binds it to:
/// its own jump, taken as a tail call. The binding is the one [`callable`]
/// takes the jump by and [`note_unproven`] checks, so every such call reaches
/// [`bound_tail_pieces`]. Runs after flow, before the pipeline, on every
/// decompile and redo (`seed_protoorder_types`).
pub(crate) fn mark_bound_tail(arch: &Architecture, data: &mut Funcdata) {
    let bound = bound_export(arch, data).and_then(|export| key(&export));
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

/// Is the trace of the redos a round drops, whose statements it puts back, on
/// (`KUNA_GOTTAILCALL_TRACE=1`)?
pub fn trace() -> bool {
    std::env::var("KUNA_GOTTAILCALL_TRACE").is_ok_and(|v| v != "0" && !v.is_empty())
}

impl Ledger {
    /// [`due`] over the ledger, taking each caller it names off every waiting
    /// list. Waiting for the last planned callee redoes a caller that copied
    /// in many callees (a `switch` of PIC tail calls) once, not once per
    /// callee.
    pub fn take_due(&mut self) -> BTreeSet<Key> {
        if !self.recording || self.waiting.is_empty() {
            return BTreeSet::new();
        }
        let mut awaits: BTreeMap<Key, Vec<Key>> = BTreeMap::new();
        for (k, callers) in &self.waiting {
            for c in callers {
                awaits.entry(*c).or_default().push(*k);
            }
        }
        let filed = |k: &Key| self.callable.contains_key(k);
        let settled = |k: &Key| self.seen.contains(k) || !self.planned.contains(k);
        let out: BTreeSet<Key> = awaits
            .into_iter()
            .filter(|(c, ks)| {
                ks.iter().any(|k| filed(k) && self.refused.contains(&(*c, *k)))
                    || (ks.iter().any(filed) && ks.iter().all(settled))
            })
            .map(|(c, _)| c)
            .collect();
        for callers in self.waiting.values_mut() {
            callers.retain(|c| !out.contains(c));
        }
        self.waiting.retain(|_, callers| !callers.is_empty());
        out
    }
}

#[cfg(test)]
#[path = "kuna_gottailcall/tests.rs"]
mod tests;
