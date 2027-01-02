//! (kuna) Read an x86-32 callee's stack purge off its own returns.
//!
//! Under a model whose extrapop is `unknown` (`x86win.cspec`'s `__stdcall`,
//! `__thiscall`, `__fastcall`), `StackSolver` has only a guess for a call that
//! no later merge pins, and the guess for an internal callee is "pops nothing".
//! A `__stdcall` or `__thiscall` callee pops its arguments, so every stack
//! offset after such a call is displaced by their size: stack arguments of
//! later calls are dropped and the caller's locals alias outgoing-argument
//! slots. Ghidra's analysis records each function's purge from its `RET n`;
//! this does the same for a direct call's target, at flow time, but only where
//! the callee's own code proves it.
//!
//! The callee's p-code is walked from its entry along every path (fall-through
//! and direct branches, so an incremental-link `jmp` thunk reaches the body),
//! tracking the stack pointer and the general registers as entry-relative
//! stack addresses. A return states an extrapop only when the stack pointer is
//! exactly back at its entry value as the `RET` starts; the extrapop is then
//! the constant the `RET` adds (`RET 0x14` is `ESP += 4; ESP += 0x14`). A
//! direct call inside the callee moves the stack pointer by that callee's own
//! proven extrapop, read the same way a bounded number of levels down; a call
//! through an import's address-table slot moves it by what the import's
//! declaration pops ([`declared_import_pop`]); any other call leaves it
//! unknown, so the callee's returns must restore it from a frame pointer the
//! callee itself set. Every reachable return has to agree. A declaration is
//! not proof that the import returns, or that the spec places its parameters
//! as the compiler did: when a return reached past such a call finds the stack
//! pointer off its entry value, the walk is redone with every declared pop
//! left unknown.
//! When such a call leaves the stack pointer unplaced at a return, the
//! return's own constant still states the pop (`ret 4` after `call [p]; add
//! esp,4` pops 8), since a callee returns to its caller only from its return
//! address: every reached return must pop the same, the walk must have
//! followed every path, and no path may have run into a software interrupt or
//! fallen through into another known function, where a return read past a call
//! that does not return could be another function's. That pop is recorded only
//! under `option retpop on` (default off): the right offsets it gives drop
//! arguments that the solver's guessed ones keep, where a stored stack pointer
//! (GCC SjLj) or a double's 8-byte slot sits on the outgoing arguments.
//!
//! MSVC's `/GS` cookie check (`cmp ecx,[cookie]`, `jne` over a plain `ret`
//! to `jmp __report_gsfailure`) takes the cookie in ECX and nothing on the
//! stack. The report it jumps to captures the caller's context for a crash
//! dump and never returns, so the jump ends the path: walked, the report's
//! unread Win32 calls and its record of the caller's stack pointer would leave
//! the check's argument extent unstated ([`cookie_check_report`]). The check
//! is found through the incremental linker's `jmp` stubs, and its jump counts
//! only when it reaches a CRT's report ([`is_gs_report`]).
//!
//! The CRT helpers that move their caller's stack (`_chkstk`/`_alloca_probe`,
//! `__SEH_prolog4`/`__SEH_epilog4`, `__EH_prolog3`/`__EH_epilog3`) return with
//! the stack pointer somewhere else, by their own arithmetic or by loading it
//! from the caller's frame pointer, and are classified as such so their callers
//! do not trust the registers they rewrite. An indirect jump, an undecodable
//! instruction, a return reached with the stack pointer unknown, an import
//! whose declaration states no pop, or a budget overrun states nothing.
//!
//! A proven pop is applied only where it leaves the caller's stack model with
//! nothing to guess: every call in the function has a pop its prototype states
//! or its callee proves ([`every_pop_settled`]). The solver's guesses for the
//! calls it cannot read are coherent with each other, not with the truth (an
//! import's guess counts the pushes in front of it, which in
//! `f(GetModuleHandleA(0), ...)` include the outer call's), so one proven pop
//! among them moves the guessed calls' arguments instead of fixing them.

use crate::kuna_fasthash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::PcodeEmit;

use crate::architecture::Architecture;
use crate::dtype::type_metatype;
use crate::fspec::EXTRAPOP_UNKNOWN;

/// Distinct instructions decoded per callee before the walk gives up.
const BUDGET: usize = 2048;

/// Instruction visits per callee, re-visits after a widening included.
const STEPS: usize = 8192;

/// Levels of nested direct calls whose own returns are read.
pub(crate) const DEPTH: u8 = 3;

/// Instructions read after a call for the caller's cleanup of its arguments.
const CLEANUP_SCAN: usize = 32;

/// The largest extrapop accepted.
pub(crate) const MAX_EXTRAPOP: int4 = 0x404;

/// An unbounded side of a stack range.
const INF: i64 = 1 << 40;

/// The general registers, in register-space order.
const GPRS: [&str; 8] = ["EAX", "ECX", "EDX", "EBX", "ESP", "EBP", "ESI", "EDI"];
pub(crate) const SP: usize = 4;
pub(crate) const BP: usize = 5;
const CALLER_SAVED: [usize; 3] = [0, 1, 2];
const CALLEE_SAVED: [usize; 4] = [3, 5, 6, 7];

/// What a direct callee's extrapop rests on, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopEvidence {
    /// Every return the walk reaches finds the stack pointer exactly at its
    /// entry value ([`callee_extra_pop`]).
    Proven(int4),
    /// Every return the walk reaches takes the same immediate, the walk
    /// followed every path, and the stack pointer there is imprecise only
    /// through calls it could not read, never through the callee's own code
    /// ([`callee_return_pop`]).
    ReturnImmediate(int4),
    /// What a declared parameter list implies under a model that leaves the
    /// extrapop unknown (`FuncProto::resolve_extra_pop`).
    Declared(int4),
    Unknown,
}

impl PopEvidence {
    /// The extrapop the evidence states, if any.
    pub fn extra_pop(self) -> Option<int4> {
        match self {
            PopEvidence::Proven(ep) | PopEvidence::ReturnImmediate(ep) | PopEvidence::Declared(ep) => Some(ep),
            PopEvidence::Unknown => None,
        }
    }

    /// The evidence the callee's own code gives for call spec `fc`.
    pub fn of_call(fc: &crate::fspec::FuncCallSpecs) -> PopEvidence {
        match (fc.callee_purge(), fc.callee_return_immediate()) {
            (Some(ep), _) => PopEvidence::Proven(ep),
            (None, Some(ep)) => PopEvidence::ReturnImmediate(ep),
            (None, None) => PopEvidence::Unknown,
        }
    }

    /// The evidence the callee's own code gives for call spec `fc` whose
    /// callee is declared: [`Self::of_call`], with the pop every return takes
    /// read whether or not `option retpop` records it for the solver.
    pub fn of_declared(fc: &crate::fspec::FuncCallSpecs) -> PopEvidence {
        match (fc.callee_purge(), fc.declared_return_immediate()) {
            (Some(ep), _) => PopEvidence::Proven(ep),
            (None, Some(ep)) => PopEvidence::ReturnImmediate(ep),
            (None, None) => PopEvidence::Unknown,
        }
    }

    /// [`Self::of_declared`] for a declaration that can take it (`named` when
    /// it states its convention); [`Self::Unknown`], so the declared pop
    /// stays, for a callee that reads EAX, ECX or EDX before writing them
    /// under a declaration that names no convention. Such a declaration lays
    /// the register parameters (GCC's `regparm` for a local function, a MinGW
    /// `__thiscall` member) out on the stack, where no caller writes them, and
    /// with the callee's true pop those slots line up with another call's
    /// arguments.
    pub fn of_declared_call(fc: &crate::fspec::FuncCallSpecs, named: bool) -> PopEvidence {
        if !named && fc.callee_arg_registers() > 0 {
            return PopEvidence::Unknown;
        }
        PopEvidence::of_declared(fc)
    }
}

/// The extrapop (`4 + purge`) of the direct call target `entry`, when the
/// language is x86-32 under a default model that leaves extrapop unknown and
/// the callee's own returns prove it, or the callee is an import thunk
/// ([`thunk_extra_pop`]).
pub fn callee_extra_pop(arch: &Architecture, entry: &Address) -> Option<int4> {
    if !applies(arch) || entry.is_invalid() {
        return None;
    }
    match summary(arch, entry, DEPTH).effect {
        Effect::Balanced(ep) => Some(ep),
        _ => thunk_extra_pop(arch, entry),
    }
}

/// The extrapop of the import thunk at `entry`: its first instruction jumps
/// through an import's address-table slot (`jmp [slot]`, which MSVC emits for
/// an import called without `__declspec(dllimport)`), so the call returns
/// where the import returns, popping what the import's declaration pops
/// ([`declared_import_pop`]). Only the call's own pop: a walk through a caller
/// of the thunk still reads nothing past it.
fn thunk_extra_pop(arch: &Architecture, entry: &Address) -> Option<int4> {
    let space = entry.get_space()?;
    let insn = decode(arch, space, entry.get_offset())?;
    let slot = step(&insn.0, &registers(arch)?, State::at_entry()).tail?;
    match slot_effect(arch, &Address::new(Rc::clone(space), slot)).effect {
        Effect::Balanced(ep) => Some(ep),
        _ => None,
    }
}

/// Does every call in `data` have a pop its prototype states or its callee's
/// returns prove or state? One only the returns' constants state counts where
/// no call [`shares_cleanup`], and a host front-end's pop nothing confirmed
/// ([`crate::p4_calls::kuna_hostpop`]) does not count.
pub fn every_pop_settled(data: &crate::funcdata::Funcdata) -> bool {
    let mut stated = false;
    let all = (0..data.num_calls()).all(|i| {
        let fc = data.get_call_specs(i);
        if crate::p4_calls::kuna_hostpop::unconfirmed(fc) {
            return false;
        }
        if fc.get_extra_pop() != EXTRAPOP_UNKNOWN || fc.callee_purge().is_some() {
            return true;
        }
        stated = true;
        fc.callee_return_immediate().is_some()
    });
    all && !(stated && shares_cleanup(data))
}

/// Does every call in `data` have a pop its prototype states or its callee's
/// returns prove, not only state by their constants? A host front-end's pop
/// nothing confirmed does not count.
pub fn every_pop_proven(data: &crate::funcdata::Funcdata) -> bool {
    (0..data.num_calls()).all(|i| {
        let fc = data.get_call_specs(i);
        !crate::p4_calls::kuna_hostpop::unconfirmed(fc)
            && (fc.get_extra_pop() != EXTRAPOP_UNKNOWN || fc.callee_purge().is_some())
    })
}

/// Does a direct call in `data` pop arguments above its return address and
/// leave its caller more to remove right after it? Delphi passes a nested
/// routine its parent's frame (`push ebp; push x; call f; pop ecx` to a `ret
/// 4`), GCC before 4.7 a hidden return pointer the callee pops (`ret 4`,
/// `add esp,4`). With every pop exact the solve gives such a call only the
/// slots its callee pops, so a pop the returns' constants state does not
/// settle the function.
pub fn shares_cleanup(data: &crate::funcdata::Funcdata) -> bool {
    data.call_specs().iter().any(|fc| fc.caller_cleanup() > 0)
}

/// The stack bytes the caller removes right after the direct call at
/// `call_at`, on x86-32 under a default model that leaves extrapop unknown.
pub fn call_cleanup(arch: &Architecture, call_at: &Address) -> u32 {
    if !applies(arch) || call_at.is_invalid() {
        return 0;
    }
    caller_cleanup(arch, call_at)
}

/// (`calleeargs`) The stack bytes the callee of the direct call at `call_at`
/// touches and can take as arguments, when the walk places every access it
/// makes. A parameter the callee never reads is still pushed and removed for
/// it, so what its returns pop and what the caller removes right after the call
/// widen the bound.
pub fn callee_arg_bytes(arch: &Architecture, entry: &Address, call_at: &Address) -> Option<StackArgs> {
    if !applies(arch) || entry.is_invalid() {
        return None;
    }
    let s = summary(arch, entry, DEPTH);
    let read = s.arg_bytes?;
    let popped = s.ret_pops.map_or(0, |ep| (ep - 4).max(0) as u32);
    Some(StackArgs { read, bound: read.max(popped).max(caller_cleanup(arch, call_at)) })
}

/// (`calleeargs`) For a direct callee whose extent is not stated, the stack
/// bytes its reached returns pop or the caller removes right after the call at
/// `call_at`, when either is seen. A return reached by decoding past a call not
/// known to end the path can make it wrong, so it only ever keeps a trial.
pub fn callee_window(arch: &Architecture, entry: &Address, call_at: &Address) -> Option<u32> {
    if !applies(arch) || entry.is_invalid() {
        return None;
    }
    let s = summary(arch, entry, DEPTH);
    if s.effect == Effect::Unbalanced {
        return None;
    }
    let cleanup = caller_cleanup(arch, call_at);
    match s.ret_pops {
        Some(ep) => Some(((ep - 4).max(0) as u32).max(cleanup)),
        None => (cleanup > 0).then_some(cleanup),
    }
}

/// (`calleeargs`) What the reached returns of the direct callee `entry` pop
/// above the return address (`ret 0x20`), when every one the walk reaches pops
/// the same, the walk followed every path, no path ran into a software
/// interrupt (`int3` padding) or fell through into another known function, and
/// the callee does not move its caller's stack.
pub fn callee_return_pop(arch: &Architecture, entry: &Address) -> Option<u32> {
    if !applies(arch) || entry.is_invalid() {
        return None;
    }
    let s = summary(arch, entry, DEPTH);
    if s.effect == Effect::Unbalanced {
        return None;
    }
    s.own_pop.map(|ep| (ep - 4) as u32)
}

/// The stack words the direct call target `entry` touches as arguments and its
/// returns leave to the caller.
pub(crate) fn words_left(arch: &Architecture, entry: &Address) -> u32 {
    if !applies(arch) || entry.is_invalid() {
        return 0;
    }
    let s = summary(arch, entry, DEPTH);
    s.ret_pops.map_or(0, |pop| (s.touched + 4).saturating_sub(pop as u32) / 4)
}

/// Do the returns of the direct call target `entry` release every stack word it touches as
/// an argument? False where it touches none that the walk knows.
pub(crate) fn releases_all_it_touches(arch: &Architecture, entry: &Address) -> bool {
    if !applies(arch) || entry.is_invalid() {
        return false;
    }
    let s = summary(arch, entry, DEPTH);
    s.touched > 0 && s.ret_pops.is_some_and(|pop| s.touched + 4 <= pop as u32)
}

/// What an instruction inside a block does to the stack pointer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StackUse {
    Keeps,
    /// `pop` of a general register other than the stack pointer.
    PopsRegister,
    Other,
}

pub(crate) fn stack_use(arch: &Architecture, instruction: &Decoded) -> StackUse {
    let Some(regs) = registers(arch) else { return StackUse::Other };
    let s = step(&instruction.0, &regs, State::at_entry());
    if !s.falls_through || !s.targets.is_empty() || s.call.is_some() || s.ret.is_some() {
        return StackUse::Other;
    }
    let loads = instruction.0.iter().any(|(code, out, _)| *code == OpCode::CPUI_LOAD && out.is_some());
    match s.state.0[SP].and_then(Val::as_exact) {
        Some(0) => StackUse::Keeps,
        Some(4) if instruction.1 == 1 && loads => StackUse::PopsRegister,
        _ => StackUse::Other,
    }
}

/// Does the direct call target `entry` reach a return after pushing an address
/// in its own code ([`Summary::continues`])?
pub fn pushes_continuation(arch: &Architecture, entry: &Address) -> bool {
    applies(arch) && !entry.is_invalid() && summary(arch, entry, DEPTH).continues
}

/// Does the direct call target `entry` return with its caller's stack pointer
/// moved by its own code (a stack-moving helper)?
pub fn moves_stack(arch: &Architecture, entry: &Address) -> bool {
    applies(arch) && !entry.is_invalid() && summary(arch, entry, DEPTH).effect == Effect::Unbalanced
}

/// (`calleeargs`) What a direct call's callee does with the stack above its
/// return address, in bytes from the first argument slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackArgs {
    /// The bytes its code touches.
    pub read: u32,
    /// The bytes that can be its arguments at this call: `read`, widened to
    /// what its returns pop and what the caller removes right after the call.
    pub bound: u32,
}

/// The bytes the caller takes off the stack after the call at `call_at`, read
/// along the straight-line code that follows it: how far above where the call
/// returns (taking only its return address) a cleanup lifts the stack pointer
/// (`pop ecx`, `add esp,8`, or one MSVC defers past later calls) before a
/// branch or a return. A later call is taken to pop what its callee's returns
/// prove, or else only its return address, so a cleanup is never credited
/// with more than the caller pushed. A pop into a callee-saved register is the
/// epilogue restoring it and ends the scan: the frame teardown after it is not
/// a cleanup, however far a later call's unproven pop has left the scan's
/// stack pointer from the real one. One right after a push is a move
/// (`push 3; pop ebx`), which the scan passes over. A move into FS memory ends
/// the scan too: it unlinks the SEH frame (`mov fs:[0],ecx`), and the `pop ecx`
/// after it frees the frame's own slot. A pop into FS memory (Delphi's
/// `pop dword ptr fs:[0]`) is read as before, a pop.
pub(crate) fn caller_cleanup(arch: &Architecture, call_at: &Address) -> u32 {
    cleanup_scan(arch, call_at, false)
}

/// [`caller_cleanup`], counting past a later call only a run of pops that
/// starts below where this call returns: one that removes the later call's
/// pushes and this call's together (`push 6; call f; add esp,8`). A run that
/// starts at or above it is frame teardown (`pop ecx` freeing a slot) or
/// follows a later callee that popped pushes made before this call.
pub(crate) fn own_cleanup(arch: &Architecture, call_at: &Address) -> u32 {
    cleanup_scan(arch, call_at, true)
}

fn cleanup_scan(arch: &Architecture, call_at: &Address, own: bool) -> u32 {
    let (Some(space), Some(regs)) = (call_at.get_space().cloned(), registers(arch)) else { return 0 };
    let Some(call) = decode(arch, &space, call_at.get_offset()) else { return 0 };
    let fs = arch.translate().get_register_data("FS_OFFSET").ok();
    let mut at = call_at.get_offset().wrapping_add(call.1);
    let (mut sp, mut high, mut pushed) = (0i64, 0i64, false);
    let (mut later, mut run_from) = (false, None);
    for _ in 0..CLEANUP_SCAN {
        let Some(insn) = decode(arch, &space, at) else { break };
        let (ops, len) = (&insn.0, insn.1);
        let mut state = State::at_entry();
        state.0[SP] = Some(Val::exact(sp));
        let s = step(ops, &regs, state);
        if s.ret.is_some() || !s.targets.is_empty() || !s.falls_through {
            break;
        }
        let Some(after) = s.state.0[SP].and_then(Val::as_exact) else { break };
        if after == sp && fs.as_ref().is_some_and(|fs| stores_through(ops, fs)) {
            break;
        }
        let pops = match s.call {
            None => 0,
            Some(Call::Direct(t)) => match summary(arch, &Address::new(space.clone(), t), DEPTH).effect {
                Effect::Balanced(ep) => ep as i64,
                Effect::Unknown => 4,
                _ => break,
            },
            Some(Call::Indirect(_)) => 4,
        };
        if s.call.is_none() && after > sp && s.writes == 0 {
            let from = *run_from.get_or_insert(sp);
            if !(own && later) || from < 0 {
                high = high.max(after);
            }
        } else {
            if s.call.is_none() && after > sp && !pushed {
                break;
            }
            run_from = None;
        }
        later |= s.call.is_some();
        pushed = s.call.is_none() && after == sp - 4;
        sp = after + pops;
        at = at.wrapping_add(len);
    }
    high.min(MAX_EXTRAPOP as i64) as u32
}

/// Does an instruction store through an address formed from `base`?
fn stores_through(ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)], base: &VarnodeData) -> bool {
    let mut derived: Vec<&VarnodeData> = vec![base];
    for (code, out, ins) in ops {
        if *code == OpCode::CPUI_STORE {
            if ins.get(1).is_some_and(|p| derived.contains(&p)) {
                return true;
            }
        } else if let Some(out) = out.as_ref().filter(|_| ins.iter().any(|i| derived.contains(&i))) {
            derived.push(out);
        }
    }
    false
}

/// x86-32 under a default model whose extrapop is unknown.
pub(crate) fn applies(arch: &Architecture) -> bool {
    arch.archid.starts_with("x86:LE:32:")
        && arch.default_fp().map(|m| m.get_extra_pop()) == Some(EXTRAPOP_UNKNOWN)
}

/// What a callee does to its caller's stack pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Every reachable return leaves the stack pointer this far above where
    /// the call left it.
    Balanced(int4),
    /// No path returns.
    NoReturn,
    /// A return is reached with the stack pointer moved by the callee's own
    /// code: a stack-moving helper.
    Unbalanced,
    /// The walk cannot tell.
    Unknown,
}

/// The cached result of walking one callee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub effect: Effect,
    /// The callee-saved registers ([`CALLEE_SAVED`] bits) the callee's own
    /// code, or a helper it calls, writes.
    pub writes: u8,
    /// (`calleeargs`) The stack-argument bytes the callee touches, rounded up
    /// to whole slots, when every access on every path is placed.
    pub arg_bytes: Option<u32>,
    /// The stack-argument bytes the callee touches at places the walk knows,
    /// rounded up to whole slots, whatever it does elsewhere; 0 when a path may
    /// have left the callee's own code.
    pub touched: u32,
    /// The most any reached return adds to the stack pointer, whether or not
    /// the stack pointer was back at its entry value there.
    pub ret_pops: Option<int4>,
    /// What every reached return adds to the stack pointer, when
    /// they agree and no path may have left the callee's own code: the walk
    /// followed every path, reached no software interrupt (`int3` padding
    /// after a call that does not return) and fell through into no other known
    /// function.
    pub own_pop: Option<int4>,
    /// (`calleeargs`) A return leaves a stack address in a caller-saved
    /// register.
    pub returns_stack: bool,
    /// A return is reached after the callee pushed an address in its own code
    /// the walk never reached (Delphi's `push <continuation>; ...; ret` in a
    /// try/finally), so that return may jump on instead of returning.
    pub continues: bool,
}

pub(crate) const UNKNOWN: Summary = Summary {
    effect: Effect::Unknown,
    writes: 0,
    arg_bytes: None,
    touched: 0,
    ret_pops: None,
    own_pop: None,
    returns_stack: false,
    continues: false,
};

/// How far past the last instruction a walk reached a pushed continuation may
/// lie (Delphi puts it right after the `ret` and two `jmp`s).
const CONTINUATION_SLACK: uintb = 0x40;

/// The bytes of a finally block's exception handler, two jumps, at most.
const BLOCK_HANDLER: uintb = 10;

/// One instruction's p-code and length.
pub(crate) type Decoded = Rc<(Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>, uintb)>;

/// Decoded instructions kept for the walks, at most.
const DECODED: usize = 1 << 12;

/// Decoded instructions kept for the walks on a host front-end, which keeps
/// them across its flushes, at most.
const HOST_DECODED: usize = 1 << 15;

/// The bytes read from a host front-end at once.
const PAGE: uintb = 1 << 12;

/// Walks kept across a host front-end's flushes, at most.
const TRACES: usize = 1 << 14;

/// Bytes between two runs of code a walk decoded that are read as one span.
const SPAN_GAP: uintb = 16;

/// One read a walk made of what it does not decode itself, with its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// [`crate::p4_calls::kuna_calleenoreturn::is_no_return`] of a direct
    /// call's target at the depth limit.
    NoReturn(uintb, bool),
    /// The nested walk of a direct call's target, at a depth.
    Nested(uintb, u8, (Summary, u8)),
    /// What a call through an import slot does ([`slot_effect`]).
    Slot(uintb, Summary),
    /// Whether a known function starts where a path falls through
    /// ([`is_entry`]).
    Entry(uintb, bool),
}

/// A walk taken before a host front-end's flush: the reads it made in order,
/// the bytes of the code it decoded, and what it found.
struct Trace {
    reads: Vec<Read>,
    /// Spans of code, from their start, with their bytes (`None` when the
    /// host had none).
    code: Vec<(uintb, usize, Option<Vec<u8>>)>,
    found: Option<(Summary, u8)>,
}

/// The reads and the decoded instructions (address, length) of a walk under
/// way.
type Recording = (Vec<Read>, Vec<(uintb, uintb)>);

/// The walks already taken, on the architecture.
#[derive(Default)]
pub struct Cache {
    /// The options the walks kept were taken under ([`walk_options`]).
    tracked: Option<u8>,
    /// Instructions the walks decoded, emptied when full.
    decoded: HashMap<uintb, Decoded>,
    /// (Ghidra mode) The flushes so far.
    epoch: u32,
    /// (Ghidra mode) The bytes each decoded instruction was decoded from, and
    /// the flush epoch they were last found unchanged in.
    decoded_from: HashMap<uintb, (Box<[u8]>, u32)>,
    /// (Ghidra mode) The host's bytes read this flush epoch, by page (`None`
    /// where it had none).
    pages: HashMap<uintb, Option<Rc<[u8]>>>,
    /// Walks whose nested calls all fit within the depth asked, with the
    /// depth they needed: the answer for that depth and every deeper one.
    whole: HashMap<uintb, (Summary, u8)>,
    /// Walks the depth limit cut short, by the depth asked; at depth [`CUT`],
    /// what a call through a pointer slot does.
    cut: HashMap<(uintb, u8), Summary>,
    /// The stack words each callee reads as arguments
    /// ([`crate::p4_calls::kuna_pushedentry::words_read`]).
    pub(crate) words_read: HashMap<uintb, u32>,
    /// The registers each callee may read on entry
    /// ([`crate::p4_calls::kuna_mayread::may_read`]).
    pub(crate) may_read: HashMap<(uintb, u8), u8>,
    /// ([`crate::p4_calls::kuna_mayread::reads_on_entry`]).
    pub(crate) reads_on_entry: HashMap<(uintb, u8, u8), u8>,
    /// (Ghidra mode) Walks taken before the last flush, by entry and depth.
    traces: HashMap<(uintb, u8), Rc<Trace>>,
    /// (Ghidra mode) The walks under way, innermost last.
    recording: Vec<Recording>,
}

impl Cache {
    /// Drop the walks, which read the no-return facts and names a host
    /// front-end supplies, when it flushes them, and the bytes read from it. A
    /// walk's trace stays, taken again only if the code it decoded and every
    /// read it made answer the same now ([`traced_walk`]); so does a decoded
    /// instruction, taken again only if its bytes are unchanged ([`decode`]).
    pub fn forget_walks(&mut self) {
        self.whole.clear();
        self.cut.clear();
        self.words_read.clear();
        self.may_read.clear();
        self.reads_on_entry.clear();
        self.pages.clear();
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Note a read for the walk under way.
    fn note(&mut self, read: Read) {
        if let Some((reads, _)) = self.recording.last_mut() {
            reads.push(read);
        }
    }
}

/// A depth no walk reaches: the walk was cut short.
const CUT: u8 = u8::MAX;

/// The summary of the function at `entry`, reading nested direct calls
/// `depth` levels down.
pub(crate) fn summary(arch: &Architecture, entry: &Address, depth: u8) -> Summary {
    summary_at(arch, entry, depth).0
}

/// The options a walk reads: `calleeargs`, which follows the stack addresses a
/// walk loses, and the gates of the no-return names that end its paths.
fn walk_options(arch: &Architecture) -> u8 {
    u8::from(arch.kuna_calleeargs)
        | u8::from(arch.analysis_noreturn_known) << 1
        | u8::from(arch.go_bounds && arch.source_lang().is_go()) << 2
        | u8::from(arch.strip_security_check) << 3
}

/// [`summary`] and the depth it needed. A walk is reused at any depth it fits
/// within and otherwise cached per depth, so the answer never depends on which
/// function asked first; the walks are dropped when an option they read
/// changes.
fn summary_at(arch: &Architecture, entry: &Address, depth: u8) -> (Summary, u8) {
    let off = entry.get_offset();
    let options = walk_options(arch);
    if arch.kuna_callee_purge.borrow().tracked != Some(options) {
        let mut cache = arch.kuna_callee_purge.borrow_mut();
        cache.tracked = Some(options);
        cache.whole.clear();
        cache.cut.clear();
        cache.traces.clear();
    }
    {
        let cache = arch.kuna_callee_purge.borrow();
        if let Some(&(hit, need)) = cache.whole.get(&off).filter(|(_, need)| *need <= depth) {
            return (hit, need);
        }
        if let Some(&hit) = cache.cut.get(&(off, depth)) {
            return (hit, CUT);
        }
    }
    let found = if crate::p4_calls::kuna_calleenoreturn::is_no_return(arch, entry) {
        (Summary { effect: Effect::NoReturn, ..UNKNOWN }, 0)
    } else if is_import(arch, entry) {
        (UNKNOWN, 0)
    } else {
        traced_walk(arch, entry, depth).unwrap_or((UNKNOWN, 0))
    };
    let mut cache = arch.kuna_callee_purge.borrow_mut();
    if found.1 <= depth {
        cache.whole.insert(off, found);
    } else {
        cache.cut.insert((off, depth), found.0);
    }
    found
}

/// What a call through the pointer at `slot` (an import's address-table entry)
/// does: it does not return when the slot names a function that does not, pops
/// what the import's declaration states ([`declared_import_pop`]), and is
/// otherwise unknown. Cached with the walks.
pub(crate) fn slot_effect(arch: &Architecture, slot: &Address) -> Summary {
    let key = (slot.get_offset(), CUT);
    if let Some(&hit) = arch.kuna_callee_purge.borrow().cut.get(&key) {
        return hit;
    }
    let found = if crate::p4_calls::kuna_calleenoreturn::is_no_return(arch, slot) {
        Summary { effect: Effect::NoReturn, ..UNKNOWN }
    } else if let Some(ep) = declared_import_pop(arch, slot) {
        Summary { effect: Effect::Balanced(ep), ..UNKNOWN }
    } else {
        UNKNOWN
    };
    arch.kuna_callee_purge.borrow_mut().cut.insert(key, found);
    found
}

/// The declared pieces of the import whose address-table slot is `slot`, and
/// the convention the declaration names, if any.
fn import_pieces(
    arch: &Architecture,
    slot: &Address,
) -> Option<(crate::fspec::PrototypePieces, Option<Rc<crate::fspec::ProtoModel>>)> {
    if !is_import(arch, slot) {
        return None;
    }
    // In Ghidra mode the host resolves the import's function at its slot.
    match &arch.remote_scope {
        Some(remote) => Some((remote.callee_pieces_at(slot)?, remote.callee_model_at(slot))),
        None => {
            let (sid, _) = arch.symboltab.find_function_across_scopes(slot)?;
            let pieces = arch.symboltab.function_proto_pieces_of(sid)?;
            Some((pieces.clone(), arch.declared_model_at(slot, &pieces.name).map(Rc::clone)))
        }
    }
}

/// Does the declaration of the import at `slot` pass a parameter in a register
/// (`__thiscall`, `__fastcall`), or is there none to say? One that names no
/// convention is a C or Win32 function's.
pub(crate) fn import_takes_registers(arch: &Architecture, slot: &Address) -> bool {
    import_pieces(arch, slot)
        .is_none_or(|(_, model)| model.is_some_and(|m| !matches!(m.get_name(), "__stdcall" | "__cdecl")))
}

/// The stack words above the return address (bit `i`, word `i`, of the first
/// 32) the declared parameters of the import at `slot` take.
pub(crate) fn declared_import_words(arch: &Architecture, slot: &Address) -> u32 {
    let words = || {
        let (pieces, model) = import_pieces(arch, slot)?;
        // `__cdecl` and `__stdcall` place their parameters alike.
        let model = model.or_else(|| arch.default_fp().cloned())?;
        let types = arch.types();
        let mut fp = crate::fspec::FuncProto::new();
        fp.seed_locked_from_pieces(&pieces, model, types.get_type_void().ok()?, types, arch.manage()).ok()?;
        Some((0..fp.num_params()).filter_map(|i| fp.get_param(i)).fold(0u32, |words, p| {
            let at = p.get_address();
            if at.get_space().is_none_or(|s| s.get_type() != spacetype::IPTR_SPACEBASE) {
                return words;
            }
            let end = at.get_offset().wrapping_add(p.get_size().max(1) as u64);
            (at.get_offset() / 4..end.div_ceil(4)).filter(|w| (1..=32).contains(w)).fold(words, |m, w| m | 1 << (w - 1))
        }))
    };
    words().unwrap_or(0)
}

/// The extrapop the declaration of the import whose address-table slot is
/// `slot` states: what the convention it names pops (`__cdecl`, a C runtime
/// import or an MSVC-mangled name's), or for one that leaves it to the callee
/// (`__stdcall`, `__thiscall`), what its parameter list takes. A declaration
/// that names no convention states nothing, nor does a callee-pops one with an
/// open tail or with a floating-point parameter the spec puts in a register
/// (MSVC's `__fastcall` passes floats on the stack, `x86win.cspec` in ECX).
fn declared_import_pop(arch: &Architecture, slot: &Address) -> Option<int4> {
    let (pieces, model) = import_pieces(arch, slot)?;
    let model = model?;
    let pieces = &pieces;
    let model = &model;
    if model.get_extra_pop() != EXTRAPOP_UNKNOWN {
        return Some(model.get_extra_pop());
    }
    if pieces.has_open_input_tail() {
        return None;
    }
    let types = arch.types();
    let mut fp = crate::fspec::FuncProto::new();
    fp.seed_locked_from_pieces(pieces, Rc::clone(model), types.get_type_void().ok()?, types, arch.manage()).ok()?;
    let float_in_register = (0..fp.num_params()).filter_map(|i| fp.get_param(i)).any(|p| {
        p.get_type().is_some_and(|t| t.get_metatype() == type_metatype::TYPE_FLOAT)
            && p.get_address().get_space().is_some_and(|s| s.get_type() != spacetype::IPTR_SPACEBASE)
    });
    if float_in_register {
        return None;
    }
    fp.resolve_extra_pop();
    Some(fp.get_extra_pop()).filter(|&ep| ep != EXTRAPOP_UNKNOWN)
}

/// The `N` image bytes at `at`, the read window left as it was. On a host
/// front-end they are the host's bytes this flush, and the walk under way
/// keeps them with the code it decoded, so its trace is taken again only while
/// they stand ([`traced_walk`]).
fn image_bytes<const N: usize>(arch: &Architecture, at: &Address) -> Option<[u8; N]> {
    if arch.remote_scope.is_some() {
        if let Some((_, code)) = arch.kuna_callee_purge.borrow_mut().recording.last_mut() {
            code.push((at.get_offset(), N as uintb));
        }
        return host_bytes(arch, at.get_space()?, at.get_offset(), N)?.try_into().ok();
    }
    let mut b = [0u8; N];
    let loader = arch.translate().loader_rc();
    let mut image = loader.try_borrow_mut().ok()?;
    let saved = image.read_window();
    let read = image.load_fill(&mut b, at);
    if let Some(window) = saved {
        image.restore_read_window(window);
    }
    read.ok()?;
    Some(b)
}

/// The first `N` bytes at `at`, or where up to two `jmp rel32` (`E9`) from
/// it lead: the stubs an incremental (`/INCREMENTAL`) link puts in front of
/// every function. One read when `at` is no stub.
fn past_link_stubs<const N: usize>(arch: &Architecture, at: &Address) -> Option<(Address, [u8; N])> {
    let mut at = at.clone();
    let mut b: [u8; N] = image_bytes(arch, &at)?;
    for _ in 0..2 {
        if b[0] != 0xe9 {
            break;
        }
        let rel = i32::from_le_bytes([b[1], b[2], b[3], b[4]]);
        at = Address::new(at.get_space()?.clone(), at.get_offset().wrapping_add(5).wrapping_add(rel as i64 as uintb) & 0xffff_ffff);
        b = image_bytes(arch, &at)?;
    }
    Some((at, b))
}

/// Where the x86 `/GS` cookie check at `entry` goes when the cookie does not
/// match: `cmp ecx,[cookie]`, a `jne` over a plain `ret` and a `jmp` to
/// `__report_gsfailure`, each with the `bnd` (`F2`) or `rep` (`F3`) prefix
/// MSVC's CRTs may emit, reached directly or through incremental-link stubs.
/// MSVC declares that report `__declspec(noreturn)` with no stack parameter
/// on x86, and the jump counts only when its target is one ([`is_gs_report`]).
pub fn cookie_check_report(arch: &Architecture, entry: &Address) -> Option<uintb> {
    let (check, b) = past_link_stubs::<17>(arch, entry)?;
    if b[..2] != [0x3b, 0x0d] {
        return None;
    }
    let mut i = 6 + usize::from(b[6] == 0xf2);
    if b[i] != 0x75 {
        return None;
    }
    let skip = usize::from(b[i + 1]);
    i += 2;
    let ret = i;
    i += usize::from(matches!(b[i], 0xf2 | 0xf3));
    if b[i] != 0xc3 || i + 1 - ret != skip {
        return None;
    }
    i += 1;
    i += usize::from(b[i] == 0xf2);
    if b[i] != 0xe9 {
        return None;
    }
    let rel = i32::from_le_bytes([b[i + 1], b[i + 2], b[i + 3], b[i + 4]]);
    let report = check.get_offset().wrapping_add((i + 5) as uintb).wrapping_add(rel as i64 as uintb) & 0xffff_ffff;
    is_gs_report(arch, &Address::new(check.get_space()?.clone(), report)).then_some(report)
}

/// Is `at`, past its incremental-link stubs, MSVC's `__report_gsfailure`: by
/// name, or by the opening of a CRT's? VS2005 and later reserve an exception
/// record and a CONTEXT (`sub esp,0x324` or `0x328`, after either encoding of
/// `mov ebp,esp`), VS2002 and VS2003 call `__security_error_handler(1, 0)`
/// under an SEH frame, and a fast-fail CRT opens with `__fastfail(2)` (`int
/// 0x29`).
fn is_gs_report(arch: &Architecture, at: &Address) -> bool {
    const OPENINGS: [&str; 10] = [
        "55 8b ec 81 ec 24 03 00 00",
        "55 8b ec 81 ec 28 03 00 00",
        "55 89 e5 81 ec 24 03 00 00",
        "55 89 e5 81 ec 28 03 00 00",
        "8b ff 55 8b ec 81 ec 24 03 00 00",
        "8b ff 55 8b ec 81 ec 28 03 00 00",
        "6a 08 68 ?? ?? ?? ?? e8 ?? ?? ?? ?? 83 65 fc 00 6a 00 6a 01 e8",
        "55 8b ec 6a ff 68 ?? ?? ?? ?? 68 ?? ?? ?? ?? 64 a1 00 00 00 00 50 64 89 25 00 00 00 00 \
         83 ec 08 53 56 57 89 65 e8 c7 45 fc 00 00 00 00 6a 00 6a 01 e8",
        "6a 02 59 cd 29",
        "b9 02 00 00 00 cd 29",
    ];
    let Some((at, b)) = past_link_stubs::<52>(arch, at) else { return false };
    if arch.symboltab.function_display_name_across_scopes(&at).is_some_and(|n| n.trim_start_matches('_') == "report_gsfailure") {
        return true;
    }
    OPENINGS.iter().any(|shape| {
        let mut bytes = b.iter();
        shape.split_whitespace().all(|t| bytes.next().is_some_and(|&x| t == "??" || u8::from_str_radix(t, 16) == Ok(x)))
    })
}

/// The instruction at `at`, decoded once for every walk that reaches it. On a
/// host front-end it is decoded again after a flush only if its bytes changed.
pub(crate) fn decode(arch: &Architecture, space: &Rc<AddrSpace>, at: uintb) -> Option<Decoded> {
    let host = arch.remote_scope.is_some();
    let hit = arch.kuna_callee_purge.borrow().decoded.get(&at).cloned();
    if let Some(hit) = hit {
        if !host || unchanged(arch, space, at) {
            return Some(hit);
        }
    }
    let mut collect = Collect::default();
    let len = arch.translate().one_instruction(&mut collect, &Address::new(space.clone(), at)).ok()?;
    let found: Decoded = Rc::new((collect.0, len.max(1) as uintb));
    let from = if host { host_bytes(arch, space, at, found.1 as usize) } else { None };
    let mut cache = arch.kuna_callee_purge.borrow_mut();
    if cache.decoded.len() >= if host { HOST_DECODED } else { DECODED } {
        cache.decoded.clear();
        cache.decoded_from.clear();
    }
    cache.decoded.insert(at, found.clone());
    if let Some(from) = from {
        let epoch = cache.epoch;
        cache.decoded_from.insert(at, (from.into_boxed_slice(), epoch));
    }
    Some(found)
}

/// Are the bytes the instruction at `at` was decoded from the host's now?
fn unchanged(arch: &Architecture, space: &Rc<AddrSpace>, at: uintb) -> bool {
    let (epoch, from) = {
        let cache = arch.kuna_callee_purge.borrow();
        match cache.decoded_from.get(&at) {
            Some((_, seen)) if *seen == cache.epoch => return true,
            Some((from, _)) => (cache.epoch, from.clone()),
            None => return false,
        }
    };
    if host_bytes(arch, space, at, from.len()).as_deref() != Some(&*from) {
        return false;
    }
    arch.kuna_callee_purge.borrow_mut().decoded_from.insert(at, (from, epoch));
    true
}

/// `size` bytes of the host's at `at`, read a page at a time and kept until
/// its next flush; `None` where it has none.
fn host_bytes(arch: &Architecture, space: &Rc<AddrSpace>, at: uintb, size: usize) -> Option<Vec<u8>> {
    let end = at.checked_add(size as uintb)?;
    let mut out = Vec::with_capacity(size);
    let mut page = at & !(PAGE - 1);
    while page < end {
        let kept = arch.kuna_callee_purge.borrow().pages.get(&page).cloned();
        let bytes = match kept {
            Some(bytes) => bytes,
            None => {
                let read = bytes_at(arch, space, page, PAGE as usize).map(Rc::from);
                arch.kuna_callee_purge.borrow_mut().pages.insert(page, read.clone());
                read
            }
        };
        // A page the host cannot fill whole: read just these bytes.
        let Some(bytes) = bytes else { return bytes_at(arch, space, at, size) };
        let lo = (at.max(page) - page) as usize;
        let hi = (end.min(page + PAGE) - page) as usize;
        out.extend_from_slice(&bytes[lo..hi]);
        page += PAGE;
    }
    Some(out)
}

/// Does a function the symbol table or the lazy entry set knows start at `at`?
pub(crate) fn is_entry(arch: &Architecture, space: &Rc<AddrSpace>, at: uintb) -> bool {
    arch.is_lazy_entry(at) || arch.symboltab.find_function_across_scopes(&Address::new(space.clone(), at)).is_some()
}

/// An import's address-table slot, which a resolved `call [slot]` targets:
/// data, not code to walk.
fn is_import(arch: &Architecture, entry: &Address) -> bool {
    let externref = crate::varnode::varnode_flags::externref;
    // In Ghidra mode the host's symbols mark the import slots; the local
    // database holds none of them.
    if let Some(remote) = &arch.remote_scope {
        let usepoint = Address::new_invalid();
        if remote.query_snapshot(entry).query_properties(entry, 4, &usepoint) & externref != 0 {
            return true;
        }
    }
    if arch.symboltab.get_property(entry) & externref != 0 {
        return true;
    }
    let Some(global) = arch.symboltab.get_global_scope() else { return false };
    arch.symboltab.query_properties(global, entry, 4, entry).1 & externref != 0
}

#[derive(Default)]
struct Collect(Vec<(OpCode, Option<VarnodeData>, Vec<VarnodeData>)>);

impl PcodeEmit for Collect {
    fn dump(&mut self, _at: &Address, opcode: OpCode, out: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        self.0.push((opcode, out.cloned(), inputs.to_vec()));
    }
}

/// An entry-relative stack address, as far as the walk can place it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Val {
    /// A stack address between `lo` and `hi` bytes above the entry stack
    /// pointer; `own` when the imprecision comes from the callee's own code
    /// rather than from a call it makes.
    Stack { lo: i64, hi: i64, own: bool },
    /// The frame pointer the caller left in `EBP`.
    CallerFrame,
    /// Possibly a stack address the walk cannot place.
    Opaque { own: bool },
}

fn bound(b: i64, k: i64) -> i64 {
    if b <= -INF {
        -INF
    } else if b >= INF {
        INF
    } else {
        (b + k).clamp(-INF, INF)
    }
}

impl Val {
    pub(crate) fn exact(o: i64) -> Val {
        Val::Stack { lo: o, hi: o, own: false }
    }

    pub(crate) fn as_exact(self) -> Option<i64> {
        match self {
            Val::Stack { lo, hi, .. } if lo == hi => Some(lo),
            _ => None,
        }
    }

    fn own(self) -> bool {
        match self {
            Val::Stack { own, .. } | Val::Opaque { own } => own,
            Val::CallerFrame => true,
        }
    }

    fn shift(self, k: i64) -> Val {
        match self {
            Val::Stack { lo, hi, own } => Val::Stack { lo: bound(lo, k), hi: bound(hi, k), own },
            Val::CallerFrame => Val::Opaque { own: true },
            v => v,
        }
    }

    /// The value plus or minus a register: a pointer into a caller's local
    /// object stays among the locals; anything else is unplaced.
    fn index(self, plus: bool, is_sp: bool) -> Val {
        match self {
            Val::Stack { lo, hi, .. } if is_sp => {
                if plus {
                    Val::Stack { lo, hi: INF, own: true }
                } else {
                    Val::Stack { lo: -INF, hi, own: true }
                }
            }
            Val::Stack { hi, .. } if hi < 0 => Val::Stack { lo: -INF, hi: -1, own: true },
            Val::Stack { .. } => Val::Stack { lo: -INF, hi: INF, own: true },
            _ => Val::Opaque { own: true },
        }
    }
}

/// The least value both paths agree on; two different exact stack addresses
/// meeting is the callee's own doing, and an imprecision a call left stays the
/// call's.
fn join(a: Option<Val>, b: Option<Val>) -> Option<Val> {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(x), Some(y)) if x == y => Some(x),
        (Some(Val::Stack { lo: l1, hi: h1, own: o1 }), Some(Val::Stack { lo: l2, hi: h2, own: o2 })) => {
            let differ = l1 == h1 && l2 == h2;
            Some(Val::Stack { lo: l1.min(l2), hi: h1.max(h2), own: o1 || o2 || differ })
        }
        (Some(x), Some(y)) => Some(Val::Opaque { own: x.own() || y.own() }),
    }
}

/// `joined` pushed to a fixed point against `old`: a bound that moved goes
/// unbounded, except that a pointer walking a local object stays below the
/// return address.
fn widen(old: Option<Val>, joined: Option<Val>, is_sp: bool) -> Option<Val> {
    match (old, joined) {
        (Some(Val::Stack { lo: l0, hi: h0, .. }), Some(Val::Stack { lo, hi, own })) if (lo, hi) != (l0, h0) => {
            let lo = if lo < l0 { -INF } else { lo };
            let hi = if hi > h0 {
                if !is_sp && h0 < 0 {
                    -1
                } else {
                    INF
                }
            } else {
                hi
            };
            Some(Val::Stack { lo, hi, own })
        }
        (_, j) => j,
    }
}

/// The walk's state at an instruction boundary: each general register's value
/// (`None`, not a stack address), and (`calleeargs`) the general registers
/// ([`State::lost`]) and the stack slots below the return address
/// ([`slot_bit`]) that may hold a stack address the walk no longer places;
/// and whether the path passed a call whose pop only an import's declaration
/// states ([`slot_effect`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct State(pub [Option<Val>; 8], pub u8, pub u64, pub bool);

impl State {
    pub(crate) fn at_entry() -> State {
        let mut r = [None; 8];
        r[SP] = Some(Val::exact(0));
        r[BP] = Some(Val::CallerFrame);
        State(r, 0, 0, false)
    }

    fn join(&self, other: &State) -> State {
        let mut r = self.0;
        for (i, v) in r.iter_mut().enumerate() {
            *v = widen(self.0[i], join(self.0[i], other.0[i]), i == SP);
        }
        State(r, self.1 | other.1, self.2 | other.2, self.3 | other.3)
    }

    /// Does general register `r` hold a stack address the walk lost?
    pub(crate) fn lost(&self, r: usize) -> bool {
        self.1 & (1 << r) != 0
    }
}

/// The bit of the 4-byte stack slot at entry-relative `o`, for the 64 slots
/// below the return address.
pub(crate) fn slot_bit(o: i64) -> Option<u64> {
    ((-256..0).contains(&o) && o % 4 == 0).then(|| 1u64 << (-o / 4 - 1))
}

/// The bits of the slots an access of `size` bytes at `at` may overlap.
fn slots_in(at: Option<Val>, size: u32) -> u64 {
    let Some(Val::Stack { lo, hi, .. }) = at else { return 0 };
    let end = bound(hi, size as i64).min(0);
    let mut o = lo.max(-256).div_euclid(4) * 4;
    let mut bits = 0;
    while o < end {
        bits |= slot_bit(o).unwrap_or(0);
        o += 4;
    }
    bits
}

/// The general registers as the walk recognizes them.
pub(crate) struct Regs {
    pub space: i32,
    pub offs: [u64; 8],
    /// `CS`, which only a far return (`retf`) writes.
    pub cs: Option<u64>,
}

impl Regs {
    fn space_of(v: &VarnodeData) -> Option<i32> {
        v.space.as_ref().map(|s| s.get_index())
    }

    /// The general register `v` is exactly.
    pub(crate) fn exact(&self, v: &VarnodeData) -> Option<usize> {
        if v.size != 4 || Self::space_of(v) != Some(self.space) {
            return None;
        }
        self.offs.iter().position(|&o| o == v.offset)
    }

    /// The general registers `v` overlaps without being one of them. Only a
    /// varnode of the registers' space can overlap one: any other's offset
    /// places it elsewhere, or, in the constant space, is its value, so an
    /// 8-byte constant of -1 overlaps nothing though its offset plus its size
    /// passes `u64::MAX`. There the ranges are taken in the space's own
    /// arithmetic (`AddrSpace::ranges_overlap`), each register's 4 bytes from
    /// its own offset.
    pub(crate) fn partial(&self, v: &VarnodeData) -> impl Iterator<Item = usize> + '_ {
        let space = v.space.clone().filter(|_| Self::space_of(v) == Some(self.space) && self.exact(v).is_none());
        let (lo, size) = (v.offset, u64::from(v.size));
        self.offs
            .iter()
            .enumerate()
            .filter_map(move |(i, &o)| space.as_ref()?.ranges_overlap(lo, size, o, 4).then_some(i))
    }
}

fn kind(v: &VarnodeData) -> Option<spacetype> {
    v.space.as_ref().map(|s| s.get_type())
}

/// A fixed memory location (`call [slot]` reads its target from one), not a
/// register.
fn memory(v: &VarnodeData, regs: &Regs) -> bool {
    kind(v) == Some(spacetype::IPTR_PROCESSOR) && Regs::space_of(v) != Some(regs.space)
}

fn konst(v: &VarnodeData) -> Option<i64> {
    (kind(v) == Some(spacetype::IPTR_CONSTANT)).then(|| v.offset as u32 as i32 as i64)
}

/// The call an instruction ends in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Call {
    Direct(uintb),
    /// Through a register or memory; the slot when the target was loaded from
    /// a constant address (an import's IAT entry).
    Indirect(Option<uintb>),
}

/// What one instruction does to the walk.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub state: State,
    pub targets: Vec<uintb>,
    pub falls_through: bool,
    /// A return: the stack pointer as the instruction starts and at its
    /// `RETURN`.
    pub ret: Option<(Val, Val)>,
    /// What the instruction's own constant adjustments add to the stack pointer
    /// before its `RETURN` (`RET 0x14`: 0x18).
    pub ret_pop: Option<i64>,
    pub call: Option<Call>,
    /// The address-table slot an indirect jump reads its target from (an
    /// import thunk's `jmp [slot]`).
    pub tail: Option<uintb>,
    /// An indirect jump: the walk cannot follow it.
    pub unknown: bool,
    /// A software interrupt (`int3`, `int 0x29`).
    pub interrupt: bool,
    /// The callee-saved registers ([`CALLEE_SAVED`] bits) the instruction writes.
    pub writes: u8,
    /// The end (entry-relative) of the highest argument byte touched, 4 if none.
    pub arg_end: i64,
    /// An access the walk cannot place, or an argument's address handed on.
    pub unplaced: bool,
    /// A constant stored to the stack (`push imm32`).
    pub pushed: Option<uintb>,
}

/// Note an access of `size` bytes at `at`: a stack address wholly below the
/// first argument is a local; an exact one above it is an argument byte.
pub(crate) fn touch(at: Option<Val>, size: u32, arg_end: &mut i64, unplaced: &mut bool) {
    match at {
        None => {}
        Some(Val::Stack { lo, hi, .. }) => {
            if bound(hi, size as i64) <= 4 {
            } else if lo == hi {
                *arg_end = (*arg_end).max(lo + size as i64);
            } else {
                *unplaced = true;
            }
        }
        Some(_) => *unplaced = true,
    }
}

/// Note `v` leaving the walk's sight (stored, or live in a register at a call
/// or return): an address at or above the return address hands the arguments
/// on; the caller's frame pointer and a local's address do not.
pub(crate) fn escape(v: Option<Val>, unplaced: &mut bool) {
    match v {
        Some(Val::Stack { hi, .. }) if hi >= 0 => *unplaced = true,
        Some(Val::Opaque { .. }) => *unplaced = true,
        _ => {}
    }
}

fn saved_bit(r: usize) -> u8 {
    CALLEE_SAVED.iter().position(|&s| s == r).map_or(0, |i| 1 << i)
}

/// Summarize one instruction's p-code from `state`.
pub(crate) fn step(ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)], regs: &Regs, state: State) -> Step {
    step_with(ops, regs, state, false)
}

/// [`step`], also following (`track`, for `calleeargs`) the stack addresses
/// the walk loses: one parked in a stack slot and loaded back, or returned by a
/// call. A load or store through one leaves the extent unstated, and so does a
/// stack address written outside the general registers or into part of one,
/// including one stored through a pointer the walk cannot place (the caller's
/// frame pointer excepted, which the CRT's `_NLG_Notify` records).
pub(crate) fn step_with(
    ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
    regs: &Regs,
    state: State,
    track: bool,
) -> Step {
    let mut s = Step {
        state,
        targets: Vec::new(),
        falls_through: true,
        ret: None,
        ret_pop: None,
        call: None,
        tail: None,
        unknown: false,
        interrupt: false,
        writes: 0,
        arg_end: 4,
        unplaced: false,
        pushed: None,
    };
    let start_sp = state.0[SP].unwrap_or(Val::Opaque { own: true });
    let mut temps: Vec<(u64, Option<Val>)> = Vec::new();
    let mut loaded_from: Vec<(u64, uintb)> = Vec::new();
    let mut copied: Vec<(u64, uintb)> = Vec::new();
    let mut trapped: Vec<u64> = Vec::new();
    let mut lost_temps: Vec<u64> = Vec::new();
    let mut sp_adds: i64 = 0;
    let mut far = false;
    let unique = |v: &VarnodeData| kind(v) == Some(spacetype::IPTR_INTERNAL);
    // The slot a call or jump target is read from: a memory operand, or a
    // temporary loaded from a constant address.
    let slot_of = |d: &VarnodeData, loaded_from: &[(u64, uintb)]| {
        if memory(d, regs) {
            return Some(d.offset);
        }
        unique(d).then(|| loaded_from.iter().find(|(o, _)| *o == d.offset).map(|(_, a)| *a)).flatten()
    };
    for (opc, out, ins) in ops {
        let lost_of = |v: &VarnodeData, s: &Step| -> bool {
            if let Some(r) = regs.exact(v) {
                return s.state.lost(r);
            }
            if unique(v) {
                return lost_temps.contains(&v.offset);
            }
            regs.partial(v).any(|r| s.state.lost(r))
        };
        let lost: Vec<bool> = if track { ins.iter().map(|v| lost_of(v, &s)).collect() } else { Vec::new() };
        let lost_at = |i: usize| lost.get(i).copied().unwrap_or(false);
        let mut out_lost = lost.iter().any(|&b| b);
        let eval = |v: &VarnodeData, s: &Step| -> Option<Val> {
            if let Some(r) = regs.exact(v) {
                return s.state.0[r];
            }
            if unique(v) {
                return temps.iter().rev().find(|(o, _)| *o == v.offset).and_then(|(_, x)| *x);
            }
            None
        };
        let vals: Vec<Option<Val>> = ins.iter().map(|v| eval(v, &s)).collect();
        let any_stack = vals.iter().any(|v| v.is_some());
        let mut read_from: Option<uintb> = None;
        let result: Option<Val> = match opc {
            OpCode::CPUI_COPY => {
                if let (Some(o), Some(c)) = (out.as_ref().filter(|o| unique(o)), ins.first().and_then(konst)) {
                    copied.push((o.offset, c as u32 as uintb));
                }
                read_from = ins.first().filter(|a| memory(a, regs)).map(|a| a.offset);
                vals.first().copied().flatten()
            }
            OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB if ins.len() == 2 => {
                let plus = *opc == OpCode::CPUI_INT_ADD;
                let to_sp = out.as_ref().and_then(|o| regs.exact(o)) == Some(SP);
                if let (true, Some(SP), Some(k)) = (to_sp, regs.exact(&ins[0]), konst(&ins[1])) {
                    sp_adds += if plus { k } else { -k };
                }
                match (vals[0], vals[1], konst(&ins[0]), konst(&ins[1])) {
                    (Some(v), _, _, Some(k)) => Some(v.shift(if plus { k } else { -k })),
                    (_, Some(v), Some(k), _) if plus => Some(v.shift(k)),
                    (Some(_), Some(_), _, _) if !plus => None,
                    (Some(_), Some(_), _, _) => Some(Val::Opaque { own: true }),
                    (Some(v), None, _, None) => Some(v.index(plus, to_sp)),
                    (None, Some(v), None, _) if plus => Some(v.index(true, to_sp)),
                    (None, Some(_), _, _) => Some(Val::Opaque { own: true }),
                    _ => None,
                }
            }
            OpCode::CPUI_INT_AND if ins.len() == 2 => {
                let aligned = |v: Val, m: i64| match v {
                    Val::Stack { lo, hi, .. } if (-4096..0).contains(&m) && (-m).count_ones() == 1 => {
                        Val::Stack { lo: bound(lo, m + 1), hi, own: true }
                    }
                    _ => Val::Opaque { own: true },
                };
                match (vals[0], vals[1], konst(&ins[0]), konst(&ins[1])) {
                    (Some(v), _, _, Some(m)) | (_, Some(v), Some(m), _) => Some(aligned(v, m)),
                    _ if any_stack => Some(Val::Opaque { own: true }),
                    _ => None,
                }
            }
            OpCode::CPUI_LOAD => {
                read_from = ins.get(1).filter(|a| kind(a) == Some(spacetype::IPTR_CONSTANT)).map(|a| a.offset);
                let size = out.as_ref().map_or(4, |o| o.size);
                let at = vals.get(1).copied().flatten();
                touch(at, size, &mut s.arg_end, &mut s.unplaced);
                s.unplaced |= lost_at(1);
                out_lost = track && s.state.2 & slots_in(at, size) != 0;
                None
            }
            OpCode::CPUI_STORE => {
                let size = ins.get(2).map_or(4, |v| v.size);
                let at = vals.get(1).copied().flatten();
                let value = vals.get(2).copied().flatten();
                if let (Some(Val::Stack { .. }), 4, Some(v)) = (at, size, ins.get(2)) {
                    let c = konst(v).map(|c| c as u32 as uintb);
                    let temp = || copied.iter().rev().find(|(t, _)| unique(v) && *t == v.offset).map(|&(_, c)| c);
                    s.pushed = s.pushed.or(c).or_else(temp);
                }
                touch(at, size, &mut s.arg_end, &mut s.unplaced);
                escape(value, &mut s.unplaced);
                if track {
                    s.unplaced |= lost_at(1);
                    let carries = value.is_some() || lost_at(2);
                    match (at, at.and_then(Val::as_exact).and_then(slot_bit).filter(|_| size == 4)) {
                        (_, Some(b)) if carries => s.state.2 |= b,
                        (_, Some(b)) => s.state.2 &= !b,
                        (Some(Val::Stack { .. }), None) => s.unplaced |= carries,
                        _ => s.unplaced |= matches!(value, Some(Val::Stack { .. })) || lost_at(2),
                    }
                }
                None
            }
            OpCode::CPUI_CALLOTHER => {
                if let Some(o) = out.as_ref().filter(|o| unique(o)) {
                    trapped.push(o.offset);
                }
                None
            }
            OpCode::CPUI_RETURN => {
                if far {
                    // A far return (`retf`) pops a segment too, and in flat
                    // code is a jump the walk cannot follow, not a return.
                    s.unknown = true;
                    s.falls_through = false;
                } else if ins.first().is_some_and(|d| kind(d) != Some(spacetype::IPTR_CONSTANT)) {
                    let at = s.state.0[SP].unwrap_or(Val::Opaque { own: true });
                    s.ret = Some((start_sp, at));
                    s.ret_pop = Some(sp_adds);
                    s.falls_through = false;
                } else if let Some(Call::Direct(t)) = s.call {
                    // Ghidra's CALL_RETURN flow override of a tail jump
                    // (`CALL t; RETURN 0`): walk on into `t`, as the jump does.
                    s.call = None;
                    s.targets.push(t);
                    s.falls_through = false;
                }
                None
            }
            OpCode::CPUI_BRANCH if ins.first().is_some_and(|d| kind(d) != Some(spacetype::IPTR_CONSTANT)) => {
                s.targets.push(ins[0].offset);
                s.falls_through = false;
                None
            }
            OpCode::CPUI_CBRANCH if ins.first().is_some_and(|d| kind(d) != Some(spacetype::IPTR_CONSTANT)) => {
                s.targets.push(ins[0].offset);
                None
            }
            OpCode::CPUI_BRANCHIND => {
                let target = ins.first();
                let trap = target.is_some_and(|d| unique(d) && trapped.contains(&d.offset));
                s.tail = target.filter(|_| !trap).and_then(|d| slot_of(d, &loaded_from));
                s.unknown |= !trap;
                s.interrupt |= trap;
                s.falls_through = false;
                None
            }
            OpCode::CPUI_CALL => {
                if let Some(d) = ins.first().filter(|d| kind(d) != Some(spacetype::IPTR_CONSTANT)) {
                    s.call = Some(Call::Direct(d.offset));
                }
                None
            }
            OpCode::CPUI_CALLIND => {
                let target = ins.first();
                let interrupt = target.is_some_and(|d| unique(d) && trapped.contains(&d.offset));
                s.interrupt |= interrupt;
                if !interrupt {
                    s.call = Some(Call::Indirect(target.and_then(|d| slot_of(d, &loaded_from))));
                }
                None
            }
            _ if any_stack => Some(Val::Opaque { own: true }),
            _ => None,
        };
        far |= out.as_ref().is_some_and(|o| Regs::space_of(o) == Some(regs.space) && regs.cs == Some(o.offset));
        let Some(o) = out else { continue };
        if let Some(r) = regs.exact(o) {
            s.writes |= saved_bit(r);
            s.state.0[r] = if r == SP { Some(result.unwrap_or(Val::Opaque { own: true })) } else { result };
            if out_lost && r != SP {
                s.state.1 |= 1 << r;
            } else {
                s.state.1 &= !(1 << r);
            }
        } else if unique(o) {
            lost_temps.retain(|&t| t != o.offset);
            if out_lost {
                lost_temps.push(o.offset);
            }
            temps.push((o.offset, result));
            loaded_from.retain(|&(t, _)| t != o.offset);
            if let Some(a) = read_from {
                loaded_from.push((o.offset, a));
            }
        } else {
            let partial: Vec<usize> = regs.partial(o).collect();
            if track && (result.is_some() || out_lost) && (o.size >= 4 || !partial.is_empty()) {
                s.unplaced = true;
            }
            for r in partial {
                s.writes |= saved_bit(r);
                s.state.0[r] = if s.state.0[r].is_some() || r == SP { Some(Val::Opaque { own: true }) } else { None };
                if out_lost && r != SP {
                    s.state.1 |= 1 << r;
                }
            }
        }
    }
    s
}

pub(crate) fn registers(arch: &Architecture) -> Option<Regs> {
    let t = arch.translate();
    let mut offs = [0u64; 8];
    let mut space = None;
    for (i, name) in GPRS.iter().enumerate() {
        let v = t.get_register_data(name).ok()?;
        let idx = v.space.as_ref()?.get_index();
        if v.size != 4 || space.is_some_and(|s| s != idx) {
            return None;
        }
        space = Some(idx);
        offs[i] = v.offset;
    }
    let cs = t.get_register_data("CS").ok().filter(|v| v.space.as_ref().map(|s| s.get_index()) == space).map(|v| v.offset);
    Some(Regs { space: space?, offs, cs })
}

/// The stack pointer after a call the walk cannot read: above it by at least
/// nothing (a stack-moving helper may have lowered it) and at most back at the
/// return address, unless the caller had already climbed past it.
fn after_unread_call(sp: Val) -> Val {
    match sp {
        Val::Stack { hi, own, .. } => Val::Stack { lo: -INF, hi: bound(hi, 4).max(0), own },
        Val::CallerFrame => Val::Opaque { own: true },
        v => v,
    }
}

fn clobber(state: &mut State) {
    for r in CALLER_SAVED {
        state.0[r] = None;
        state.1 &= !(1 << r);
    }
}

/// Walk the function at `entry`, with the depth its nested calls needed;
/// `None` when it cannot be decoded at all. A walk that a declared import pop
/// leaves off at a return is redone without declared pops.
fn walk(arch: &Architecture, entry: &Address, depth: u8) -> Option<(Summary, u8)> {
    match walk_with(arch, entry, depth, true)? {
        (_, _, true) => walk_with(arch, entry, depth, false).map(|(s, need, _)| (s, need)),
        (s, need, false) => Some((s, need)),
    }
}

/// [`walk`], on a host front-end that flushes what it supplied after each
/// function (Ghidra mode) kept across the flushes as a [`Trace`]. A trace is
/// taken again only when the code the walk decoded has the same bytes and
/// every read it made answers the same, in the same order: the reads a fresh
/// walk would make, so the answer and what the reads leave in the symbol
/// table are the fresh walk's. The p-code of unchanged bytes is taken to be
/// the same.
fn traced_walk(arch: &Architecture, entry: &Address, depth: u8) -> Option<(Summary, u8)> {
    if arch.remote_scope.is_none() {
        return walk(arch, entry, depth);
    }
    let key = (entry.get_offset(), depth);
    let kept = arch.kuna_callee_purge.borrow().traces.get(&key).cloned();
    if let Some(trace) = kept {
        if replays(arch, entry, &trace) {
            return trace.found;
        }
    }
    arch.kuna_callee_purge.borrow_mut().recording.push(Recording::default());
    let found = walk(arch, entry, depth);
    let (reads, decoded) = arch.kuna_callee_purge.borrow_mut().recording.pop().unwrap_or_default();
    let code = entry.get_space().map(|space| code_of(arch, space, decoded)).unwrap_or_default();
    let mut cache = arch.kuna_callee_purge.borrow_mut();
    if cache.traces.len() >= TRACES {
        cache.traces.clear();
    }
    cache.traces.insert(key, Rc::new(Trace { reads, code, found }));
    found
}

/// The spans of the instructions a walk decoded, each with its bytes now.
fn code_of(arch: &Architecture, space: &Rc<AddrSpace>, mut decoded: Vec<(uintb, uintb)>) -> Vec<(uintb, usize, Option<Vec<u8>>)> {
    decoded.sort_unstable();
    let mut spans: Vec<(uintb, uintb)> = Vec::new();
    for (at, len) in decoded {
        let end = at.saturating_add(len);
        match spans.last_mut() {
            Some((_, last)) if at <= last.saturating_add(SPAN_GAP) => *last = (*last).max(end),
            _ => spans.push((at, end)),
        }
    }
    spans.into_iter().map(|(at, end)| {
        let size = (end - at) as usize;
        (at, size, host_bytes(arch, space, at, size))
    }).collect()
}

fn bytes_at(arch: &Architecture, space: &Rc<AddrSpace>, at: uintb, size: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; size];
    let loader = arch.translate().loader_rc();
    let mut image = loader.try_borrow_mut().ok()?;
    image.load_fill(&mut buf, &Address::new(space.clone(), at)).ok()?;
    Some(buf)
}

/// Does `trace`'s walk of `entry` stand now: the same bytes, then the same
/// answer to each of its reads, made in its order?
fn replays(arch: &Architecture, entry: &Address, trace: &Trace) -> bool {
    let Some(space) = entry.get_space() else { return false };
    let addr = |at: uintb| Address::new(space.clone(), at);
    trace.code.iter().all(|(at, size, bytes)| host_bytes(arch, space, *at, *size) == *bytes)
        && trace.reads.iter().all(|read| match *read {
            Read::NoReturn(t, v) => crate::p4_calls::kuna_calleenoreturn::is_no_return(arch, &addr(t)) == v,
            Read::Nested(t, depth, found) => summary_at(arch, &addr(t), depth) == found,
            Read::Slot(slot, found) => slot_effect(arch, &addr(slot)) == found,
            Read::Entry(at, v) => is_entry(arch, space, at) == v,
        })
}

/// [`walk`], taking import pops from declarations when `declared`; also
/// whether one was refuted: a path through such a call reached a return with
/// the stack pointer off its entry value, or climbed above it.
fn walk_with(arch: &Architecture, entry: &Address, depth: u8, declared: bool) -> Option<(Summary, u8, bool)> {
    let space: Rc<AddrSpace> = entry.get_space()?.clone();
    let regs = registers(arch)?;
    let report = cookie_check_report(arch, entry);
    let mut seen: HashMap<uintb, State> = HashMap::default();
    let mut work: Vec<(uintb, State)> = vec![(entry.get_offset(), State::at_entry())];
    let (mut unknown, mut unbalanced, mut incomplete, mut unplaced) = (false, false, false, false);
    let mut refuted = false;
    let mut arg_end: i64 = 4;
    let mut touched_end: i64 = 4;
    let delphi = crate::p4_calls::kuna_delphiregister::applies(arch);
    let mut left: HashSet<uintb> = HashSet::default();
    let mut moved: HashSet<uintb> = HashSet::default();
    let stack_pointer = arch.translate().get_register_data("ESP").ok().filter(|_| delphi);
    let mut ret_pops: Option<int4> = None;
    let (mut mixed, mut strayed) = (false, false);
    let mut need = 0u8;
    let mut writes = 0u8;
    let mut extrapop: Option<int4> = None;
    let mut returns = false;
    let mut returns_stack = false;
    let mut pushed: Vec<(uintb, uintb)> = Vec::new();
    let mut handlers: Vec<uintb> = Vec::new();
    let track = arch.kuna_calleeargs;
    let mut steps = 0usize;
    while let Some((at, incoming)) = work.pop() {
        let state = match seen.get(&at) {
            Some(old) => {
                let joined = old.join(&incoming);
                if joined == *old {
                    continue;
                }
                joined
            }
            None => incoming,
        };
        seen.insert(at, state);
        steps += 1;
        if seen.len() > BUDGET || steps > STEPS {
            incomplete = true;
            break;
        }
        let insn = decode(arch, &space, at);
        if let Some((_, code)) = arch.kuna_callee_purge.borrow_mut().recording.last_mut() {
            code.push((at, insn.as_ref().map_or(1, |insn| insn.1)));
        }
        let Some(insn) = insn else {
            incomplete = true;
            continue;
        };
        let (ops, len) = (&insn.0, &insn.1);
        let mut s = step_with(ops, &regs, state, track);
        // A constructor's stack pointer is unknown after the call that allocates the object.
        let push = s.pushed.or_else(|| delphi.then(|| step(ops, &regs, State::at_entry()).pushed)?);
        pushed.extend(push.map(|to| (at, to)));
        if s.ret.is_some() && delphi {
            if let Some(next) = crate::p4_calls::kuna_delphiregister::after_finally(&pushed, at) {
                work.push((next, s.state));
                continue;
            }
        }
        // A `ret` or jump out of a finally block goes on at the address pushed for it.
        let exits = s.ret_pop == Some(4) || s.unknown && s.ret.is_none() && s.call.is_none();
        if exits && !pushed.is_empty() {
            let here = Address::new(Rc::clone(&space), at);
            if let Some((_, code)) = arch.kuna_callee_purge.borrow_mut().recording.last_mut() {
                code.push((at, len + BLOCK_HANDLER));
            }
            if let Some(after) = crate::kuna_pushedjump::leaves_block(arch, entry, &here) {
                if let Some((_, post)) = s.ret.take() {
                    s.state.0[SP] = Some(post);
                }
                s.ret_pop = None;
                s.unknown = false;
                s.falls_through = false;
                s.targets.push(after);
                handlers.push(at.wrapping_add(*len));
            }
        }
        writes |= s.writes;
        incomplete |= s.unknown;
        unplaced |= s.unplaced;
        arg_end = arg_end.max(s.arg_end);
        // Delphi's error exits pop the return address, and leave with a jump.
        let queued = work.len();
        let leaves = left.contains(&at) || state.0[SP].and_then(Val::as_exact).is_some_and(|sp| sp > 0);
        if !leaves {
            touched_end = touched_end.max(s.arg_end);
        }
        // Delphi's string helpers move the return address one word down, to put an argument
        // there for the routine they jump to: `xchg [esp],ecx; push ecx`.
        let at_return = |state: &State| state.0[SP].and_then(Val::as_exact) == Some(0);
        let moves = stack_pointer.as_ref().is_some_and(|sp| at_return(&state) && at_return(&s.state) && stores_through(ops, sp));
        let moved_here = moves || moved.contains(&at);
        if s.ret.is_some() || s.call.is_some() {
            for (r, v) in s.state.0.iter().enumerate() {
                if r != SP {
                    escape(*v, &mut unplaced);
                }
            }
        }
        if let Some(p) = s.ret_pop.map(|p| if moved_here { p - 4 } else { p }) {
            if (4..=MAX_EXTRAPOP as i64).contains(&p) {
                mixed |= ret_pops.is_some_and(|q| q != p as int4);
                ret_pops = Some(ret_pops.map_or(p as int4, |q| q.max(p as int4)));
            } else {
                mixed = true;
            }
        }
        strayed |= s.interrupt;
        if s.ret.is_none() && s.state.0[SP].and_then(Val::as_exact).is_some_and(|sp| sp > 0) {
            if s.state.3 {
                refuted = true;
                break;
            }
            unbalanced = true;
        }
        if let Some((pre, post)) = s.ret {
            returns = true;
            returns_stack |= CALLER_SAVED.iter().any(|&r| s.state.0[r].is_some() || s.state.lost(r));
            match (pre.as_exact(), post.as_exact()) {
                (Some(pre), Some(ep)) if pre == if moved_here { -4 } else { 0 } => {
                    let ep = ep as int4;
                    if !(4..=MAX_EXTRAPOP).contains(&ep) || ep % 4 != 0 {
                        unbalanced = true;
                    } else if extrapop.is_some_and(|q| q != ep) {
                        unknown = true;
                    } else {
                        extrapop = Some(ep);
                    }
                }
                _ if s.state.3 => {
                    refuted = true;
                    break;
                }
                (Some(_), _) => unbalanced = true,
                _ if pre.own() => unbalanced = true,
                _ => unknown = true,
            }
        }
        if let Some(call) = s.call {
            let through_slot = matches!(call, Call::Indirect(Some(_)));
            let effect = match call {
                Call::Direct(t) if depth == 0 => {
                    let target = Address::new(space.clone(), t);
                    let no_return = crate::p4_calls::kuna_calleenoreturn::is_no_return(arch, &target);
                    arch.kuna_callee_purge.borrow_mut().note(Read::NoReturn(t, no_return));
                    if no_return {
                        Summary { effect: Effect::NoReturn, ..UNKNOWN }
                    } else {
                        need = CUT;
                        UNKNOWN
                    }
                }
                Call::Direct(t) => {
                    let (nested, nested_need) = summary_at(arch, &Address::new(space.clone(), t), depth - 1);
                    arch.kuna_callee_purge.borrow_mut().note(Read::Nested(t, depth - 1, (nested, nested_need)));
                    need = need.max(nested_need.saturating_add(1));
                    nested
                }
                Call::Indirect(Some(slot)) => {
                    let found = slot_effect(arch, &Address::new(space.clone(), slot));
                    arch.kuna_callee_purge.borrow_mut().note(Read::Slot(slot, found));
                    match found {
                        Summary { effect: Effect::Balanced(_), .. } if !declared => UNKNOWN,
                        found => found,
                    }
                }
                Call::Indirect(None) => UNKNOWN,
            };
            let sp = s.state.0[SP].unwrap_or(Val::Opaque { own: true });
            match effect.arg_bytes {
                Some(0) => {}
                Some(n) => touch(Some(sp.shift(4)), n, &mut arg_end, &mut unplaced),
                None => unplaced |= effect.effect == Effect::Unbalanced,
            }
            clobber(&mut s.state);
            if track && effect.returns_stack {
                s.state.1 |= CALLER_SAVED.iter().fold(0, |m, &r| m | 1 << r);
            }
            match effect.effect {
                Effect::Balanced(ep) => {
                    s.state.0[SP] = Some(sp.shift(ep as i64));
                    s.state.3 |= through_slot;
                }
                Effect::NoReturn => s.falls_through = false,
                Effect::Unknown => s.state.0[SP] = Some(after_unread_call(sp)),
                Effect::Unbalanced => {
                    s.state.0[SP] = Some(Val::Opaque { own: false });
                    writes |= effect.writes;
                    for (i, &r) in CALLEE_SAVED.iter().enumerate() {
                        // Every Delphi callee gives the frame pointer back.
                        if effect.writes & (1 << i) != 0 && !(delphi && r == BP) {
                            s.state.0[r] = Some(Val::Opaque { own: false });
                        }
                    }
                }
            }
        }
        if s.falls_through {
            let next = at.wrapping_add(*len);
            // Only a call that does not return lets Delphi's code run into another function. An
            // entry found in the middle of the callee is no end of it.
            let runs_on = delphi && s.call.is_none();
            if !strayed && !runs_on && !seen.contains_key(&next) && next != entry.get_offset() {
                strayed = is_entry(arch, &space, next);
                arch.kuna_callee_purge.borrow_mut().note(Read::Entry(next, strayed));
            }
            work.push((next, s.state));
        }
        work.extend(s.targets.iter().filter(|&&t| Some(t) != report).map(|&t| (t, s.state)));
        if leaves {
            left.extend(work[queued..].iter().map(|next| next.0));
        }
        if moved_here {
            moved.extend(work[queued..].iter().map(|next| next.0));
        }
    }
    let whole_words = |end: i64| (((end + 3) & !3) - 4) as u32;
    let arg_bytes = (!incomplete && !unplaced).then_some(whole_words(arg_end));
    let last = seen.keys().copied().max().unwrap_or(0);
    let continues = returns
        && pushed.iter().any(|&(_, c)| {
            c > entry.get_offset() && c <= last.saturating_add(CONTINUATION_SLACK) && !seen.contains_key(&c)
                && !handlers.contains(&c)
        });
    let own_pop = ret_pops.filter(|_| !incomplete && !mixed && !strayed);
    unknown |= incomplete;
    let effect = if unbalanced {
        Effect::Unbalanced
    } else if unknown {
        Effect::Unknown
    } else if let Some(ep) = extrapop {
        Effect::Balanced(ep)
    } else if returns {
        Effect::Unknown
    } else {
        Effect::NoReturn
    };
    let touched = if strayed { 0 } else { whole_words(touched_end) };
    Some((Summary { effect, writes, arg_bytes, touched, ret_pops, own_pop, returns_stack, continues }, need, refuted))
}

#[cfg(test)]
mod tests;
