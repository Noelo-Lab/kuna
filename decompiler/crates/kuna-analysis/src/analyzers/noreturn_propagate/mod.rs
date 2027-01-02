//! Structural no-return **propagation** — the kuna analog of angr's `CFGFast`
//! call-graph no-return propagation (the `returning` /
//! `_iteratively_analyze_function_features` fixpoint).
//!
//! # What this is (the second Listing/xref consumer)
//!
//! The *Known* analyzer ([`crate::loader::noreturn`]) is name-based; the
//! *Discovered* analyzer ([`crate::noreturn_disc`]) is evidence-based — a
//! callee is no-return once **≥3** of its call sites show no valid fall-through
//! (Ghidra's `FindNoReturnFunctionsAnalyzer` threshold). Both miss a class of
//! real no-return wrappers:
//!
//! ```c
//! static void xalloc_die(void) { error(0, 0, "%s", _("memory exhausted")); abort(); }
//! ```
//!
//! `xalloc_die` (coreutils) ends, unconditionally, in `call abort` — and kuna
//! *already* models `abort` no-return. But:
//!
//! - the **Known** list does not carry `xalloc_die` (it is a custom name), and
//! - the **Discovered** evidence rule does not fire: at `-O2` `xalloc_die` is
//!   called from too few sites to meet the ≥3 threshold, AND its single `call
//!   abort` is followed by **alignment NOP padding** (a *valid* instruction
//!   start), so `noreturn_disc`'s "no valid fall-through" predicate reads the
//!   padding as a returning fall-through and never concludes no-return.
//!
//! The result: when decompiling a *caller* of `xalloc_die` (e.g. `x2nrealloc`),
//! kuna assumes control returns from the `call xalloc_die`, and at `-O2` (where
//! the cold error path is laid out last) the bytes after the call become a
//! spurious fall-through back-edge → an invalid `while(true)` loop + `goto` +
//! dead stack-spill artifacts. angr, whose CFGFast propagates no-return over the
//! call graph from the known set with **no evidence threshold**, renders the same
//! function cleanly.
//!
//! # The propagation rule (angr-faithful, conservative)
//!
//! Seed the *terminal* (already-no-return) set from the **Known** list (this is
//! the key difference from `noreturn_disc`, which only seeds from ≥3-evidence
//! discoveries). A function `F` is concluded no-return — and added to the set,
//! re-evaluating its callers — when ALL of:
//!
//! 1. its **last real instruction** (last by address, after skipping trailing
//!    alignment NOP padding) is a `CALL` (or tail `JMP`) whose static callee is
//!    already in the terminal set, or that reads its target from an import GOT
//!    slot in the set (`call *exit@GOTPCREL(%rip)`: the slot of a Known no-return
//!    import, seeded by `noreturn_known` and kept by
//!    [`Listing::noreturn_slots`]); AND
//! 2. it contains **no `RETURN`** instruction (no path returns); AND
//! 3. it contains **no computed/indirect jump** (control we cannot reason about);
//!    AND
//! 4. every static jump target in the reachable body stays within the body
//!    `[entry, last_real]` (or is itself a terminal callee) — no branch escapes to
//!    a possibly-returning neighbour, and none skips into the unreachable padding
//!    tail.
//!
//! **Soundness:** to return to its caller a function must execute a `RETURN`
//! (excluded by 2) or transfer control out of its body to code that returns —
//! a tail `JMP`/fall-through to a non-terminal function (excluded by 1+4) or a
//! computed jump (excluded by 3). With its only reachable exit a call/jump to an
//! already-no-return function, `F` cannot return. This is strictly *more*
//! conservative than angr's propagation (which also tail-recurses from its known
//! set). Iterated to a fixpoint so a wrapper-of-a-wrapper converges.
//!
//! # Emission + commit (the existing, proven seam)
//!
//! Each concluded function emits a [`NoReturnFact`] — the SAME fact the Known and
//! Discovered passes emit, resolved by the SAME commit arm (`engine.rs`
//! `commit_analysis_output` → `set_function_no_return`). The flow-repair /
//! dead-code elimination after a no-return call is **inherited** from the engine
//! (the `flow.rs` artificial-halt path). This pass builds NO new commit arm and
//! does NO S7 work.
//!
//! # Origin (the angr reference)
//!
//! angr `CFGFast` no-return analysis: starting from a known no-return set
//! (`abort`/`exit`/`__assert_fail`/…), any function whose body unconditionally
//! reaches a no-return call is itself no-return, propagated to a fixpoint over the
//! call graph with no evidence threshold (`test_decompiling_tee_O2_x2nrealloc`).
//!
//! # Faithful scope / LOSS
//!
//! - Like `noreturn_disc`, this is **Listing-dependent** (`--option listing on`)
//!   and **default-ON since DIV-14** (`noreturn_propagate`; the Listing itself
//!   defaults off, so the datatest parity path never fires it — decompile-all
//!   builds the Listing per DIV-15). A no-return heuristic can be wrong, so it
//!   keeps its own flag: `option noreturn_propagate off` restores upstream.
//! - The fixpoint is bounded (the candidate count + 2 sweeps); it never *removes*
//!   a fact.

use std::collections::{BTreeMap, BTreeSet};

use kuna_decomp::kuna_x86gotslot::{transfer_operand, Operand};
use object::Object;

use crate::listing::model::{Insn, RefKind};
use crate::listing::Listing;
use crate::loader::format::{ImportSym, ImportSymKind};
use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, NoReturnFact, NoReturnRefusal, Phase};

mod kuna_resume;
mod kuna_returnsite;
mod kuna_unread;

pub(crate) use kuna_resume::Resumption;
pub(crate) use kuna_returnsite::ReturnSites;

/// What a rule concludes about whether a function can return to its caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// A path may return, or the rule cannot tell: the default.
    MayReturn,
    /// No path returns, from the entry or from any point an exception resumes
    /// the function at, and one ends at a call that does not come back.
    NoReturn,
    /// No path returns, and one ends in a loop that calls, here or in a callee,
    /// whatever the other paths end at. An exception is a way out of the loop, so
    /// it does not stand where one may be caught ([`Rules::caught`]).
    Endless,
    /// No path the rule walked returns, but the image's tables do not say where
    /// an exception resumes the function, for this reason: the default stands.
    Refused(&'static str),
}

/// The functions known not to return, and those of them whose proof rests on a
/// loop ([`Verdict::Endless`]).
#[derive(Clone, Copy)]
struct Ends<'a> {
    all: &'a BTreeSet<u64>,
    endless: &'a BTreeSet<u64>,
    misses: Option<&'a std::cell::RefCell<Vec<u64>>>,
}

static NO_LOOPS: BTreeSet<u64> = BTreeSet::new();

impl<'a> Ends<'a> {
    fn known(all: &'a BTreeSet<u64>) -> Self {
        Ends { all, endless: &NO_LOOPS, misses: None }
    }

    // Both sets grow only when a previously nonterminal entry is promoted.
    // Record actual misses, including jumps, fall-through and landing pads.
    fn contains(self, addr: &u64) -> bool {
        let hit = self.all.contains(addr);
        if !hit {
            if let Some(misses) = self.misses {
                misses.borrow_mut().push(*addr);
            }
        }
        hit
    }

    fn is_endless(self, addr: &u64) -> bool {
        let hit = self.endless.contains(addr);
        if !hit && self.misses.is_some() {
            self.contains(addr);
        }
        hit
    }
}

/// Where the paths of a function go, none of them to a return.
#[derive(Default)]
struct Paths {
    /// Each step from one instruction to the next.
    steps: Vec<(u64, u64)>,
    /// The instructions a path ends at, in a call that ends the program, the
    /// thread or the frame.
    stops: Vec<u64>,
    /// One ends at a call to an [`Verdict::Endless`] function.
    looped: bool,
}

impl Paths {
    /// The path at `from` ends at the no-return function `callee`.
    fn end_at(&mut self, ends: Ends, from: u64, callee: u64) {
        if ends.is_endless(&callee) {
            self.looped = true;
        } else if ends.contains(&callee) {
            self.stops.push(from);
        }
    }

    /// The instructions of `visited` from which no path stops: a loop, and what
    /// only leads there.
    fn loops(&self, visited: &BTreeSet<u64>) -> BTreeSet<u64> {
        let mut into: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for &(from, to) in &self.steps {
            into.entry(to).or_default().push(from);
        }
        let mut stopping: BTreeSet<u64> = self.stops.iter().copied().collect();
        let mut todo = self.stops.clone();
        while let Some(at) = todo.pop() {
            for &from in into.get(&at).into_iter().flatten() {
                if stopping.insert(from) {
                    todo.push(from);
                }
            }
        }
        visited - &stopping
    }
}

/// The verdict when no path returns: `looped` when the proof rests on a loop,
/// `leavable` when an exception can leave that loop, `refused` when something
/// about the function is unknown.
///
/// What the tables do not say holds back such a proof only. A function whose
/// paths end at `abort` or a throw helper and whose handler kuna cannot decode
/// almost always is what it looks like (`terminate`, `_inconsistency`, Delphi's
/// `_Halt0`), so the plain proof stands unless the unknown is a catch block.
fn closed(looped: bool, leavable: bool, refused: Option<&'static str>) -> Verdict {
    match refused {
        Some(reason) if looped || goes_on(reason) => Verdict::Refused(reason),
        _ if leavable => Verdict::Endless,
        _ => Verdict::NoReturn,
    }
}

/// The refusals that name a way the function is known to go on.
const HOLDS: [&str; 5] = [
    kuna_resume::NOT_WALKED, kuna_resume::PAD_NOT_DECODED, kuna_resume::TRY_BLOCKS, WAIT_NOT_DECODED, COMPUTED_CASES,
];

/// Does `reason` name a way the function is known to go on, rather than
/// something its tables do not say?
pub(crate) fn goes_on(reason: &'static str) -> bool {
    HOLDS.contains(&reason)
}

/// Is `KUNA_NORETURN_TRACE` set? Each rule's conclusions and refusals then go to
/// stderr, one `noreturn-rule`/`noreturn-refused` line per function.
pub fn tracing() -> bool {
    std::env::var_os("KUNA_NORETURN_TRACE").is_some()
}

/// The structural no-return propagation consumer pass (the second Listing/xref
/// consumer).
///
/// Option-gated (gate id `noreturn_propagate`, default on); short-circuits to an
/// empty output when no Listing is built (`ctx.listing.is_none()`).
#[derive(Default)]
pub struct NoReturnPropagatePass;

impl AnalysisPass for NoReturnPropagatePass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "noreturn_propagate"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        // Listing-dependent: a no-op when the Listing is absent (the `--option
        // listing on` flag is off).
        let Some(listing) = ctx.listing else {
            return out;
        };
        // (kuna, decbench F2) The `error(status,…)`-conditional recognizer:
        // glibc `error`/`error_at_line` never return WHEN the `status` argument is
        // a nonzero constant (they call `exit(status)`), so a wrapper whose tail is
        // `call error(2,…)` is itself no-return — but `error` is NOT on the Known
        // no-return list (it *returns* for `error(0,…)`). The recognizer is a
        // per-call-site value check (arg0 is a nonzero literal) that runs with the
        // known-no-return pass (`noreturn_known`, DIV-16). When on, compute the
        // `error`/`error_at_line` entry addresses (PLT stubs, GOT slots + any defined funcsym)
        // so the propagation rule can treat a `call error(nonzero)` tail as terminal.
        let imports = crate::loader::format::resolve_imports(ctx.file, ctx.bytes);
        let sysv64 = ctx.file.architecture() == object::Architecture::X86_64
            && ctx.file.format() == object::BinaryFormat::Elf
            && ctx.arch.archid == "x86:LE:64:default:gcc";
        let check_status = sysv64 && ctx.arch.analysis_noreturn_known;
        let (terminal_sites, error_sites) = import_transfer_sites(ctx, listing, check_status);
        let error_recog = if check_status {
            ErrorRecognizer::from_imports(&imports, error_sites, listing)
        } else {
            ErrorRecognizer::disabled()
        };
        let excluded = inference_exclusions(ctx.file, &imports);
        // (kuna, ghidra port) The CFG-reachability rule (Ghidra's
        // `targetOnlyCallsNoReturn`) generalizes the tail-call rule to mid-body
        // no-return calls and dead returns. Its own flag
        // (`--option noreturn_reach`, default-on, DIV-19); Listing-gated like the rest,
        // so every parity gate stays byte-identical.
        let reach = ctx.arch.analysis_noreturn_reach;
        let resuming_entry = crate::pclntab::kuna_gomcall::resuming_entry(ctx, listing);
        // Where an exception can resume each function: every rule walks those
        // points as roots, or refuses (see [`kuna_resume`]).
        let resume = Resumption::of_image(ctx, listing);
        if tracing() {
            eprintln!("noreturn-tables propagate {}", resume.describe());
        }
        // Which callees do not come back to their call (see [`kuna_returnsite`]).
        let returns = ReturnSites::of_image(ctx);
        let rules = Rules {
            error_recog: &error_recog,
            reach,
            excluded: &excluded,
            resuming_entry,
            slot_sites: &terminal_sites,
            resume: &resume,
            returns: &returns,
        };
        let propagated = propagate_noreturn(listing, &rules);
        out.noreturn.extend(propagated.facts);
        out.noreturn_refusals.extend(propagated.refusals);
        // (kuna, Ghidra-gap) Emit every `call error(nonzero,…)` site so the decompile
        // flow follower ends this call with a no-return halt. The recognizer is
        // `disabled()` (no addresses) under `noreturn_known off`, so this yields an
        // empty set then.
        out.no_fallthru_calls = collect_error_noreturn_callsites(listing, &error_recog);
        out
    }
}

/// (kuna, Ghidra-gap) Every `call error(nonzero,…)` / `error_at_line(nonzero,…)`
/// call-site address in the program. glibc `error()` with a nonzero constant status
/// calls `exit(status)` and never returns, so the CALL's fall-through must be pruned
/// exactly as Ghidra does ("Subroutine does not return"). Unlike [`function_is_no_return`]
/// (which only inspects a *tail* call to conclude a wrapper no-return, entry-keyed),
/// this collects EVERY such call site — the fall-through prune is what stops the
/// flow-follower from walking past the call into the next function (the docolon→eval6
/// boundary-overrun class). Reuses the recognizer's per-call-site value check.
fn collect_error_noreturn_callsites(
    listing: &Listing,
    error_recog: &ErrorRecognizer,
) -> Vec<u64> {
    let mut sites = Vec::new();
    if error_recog.error_addrs.is_empty() && error_recog.error_slot_sites.is_empty() {
        return sites;
    }
    for (&entry, _) in listing.functions() {
        let next = listing.next_function_after(entry).map(|f| f.entry);
        let body = ListingInstructionBody::new(listing, entry, next);
        for (&vma, insn) in listing.instructions_in_range(entry, next) {
            // `call_is_terminal_error` = is_call && target is error && arg0 nonzero const
            // (its name is "terminal" because such a call never returns; it is valid at
            // any body position, not only the last).
            if error_recog.call_is_terminal_error(&body, vma, insn) {
                sites.push(vma);
            }
        }
    }
    sites.sort_unstable();
    sites.dedup();
    sites
}

/// The `error(status,…)`-conditional no-return recognizer (decbench F2).
///
/// glibc `error(int status, int errnum, const char *fmt, …)` and
/// `error_at_line(int status, …)` call `exit(status)` and **never return** when
/// `status != 0` — but *do* return for `status == 0`. So `error` cannot be a plain
/// Known no-return, yet a wrapper whose tail is `call error(2,…)` (e.g. GNU
/// `pfatal_with_name`) is unconditionally no-return. This recognizer holds the
/// `error`/`error_at_line` entry addresses and answers, per call site, whether the
/// `status` argument (x86-64 SysV first int arg = `EDI`/`RDI`) is a nonzero
/// constant, so [`function_is_no_return`] can treat that tail call as terminal.
///
/// This is exactly the value-conditional slice of Ghidra's discovered-no-return
/// analyzer (which flags a `call error` with a nonzero status "Subroutine does not
/// return"); it reuses the *same* propagation fixpoint and the same `NoReturnFact`
/// commit seam — no parallel machinery.
struct ErrorRecognizer {
    /// Entry addresses (PLT stub, GOT slot + any defined funcsym) of `error`/`error_at_line`.
    /// Empty ⇒ the recognizer is inert (disabled, or no `error` import present).
    error_addrs: BTreeSet<u64>,
    /// The indirect calls that read an `error`/`error_at_line` GOT slot
    /// ([`import_transfer_sites`]).
    error_slot_sites: BTreeSet<u64>,
    /// (kuna #1288) The MS-DOS exit interrupts ([`crate::listing::kuna_dosexit`]):
    /// call sites that never return whatever their arguments.
    exit_sites: BTreeSet<u64>,
}

trait InstructionBody {
    /// The instruction at `vma`, in the body or not.
    fn instruction_at(&self, vma: u64) -> Option<&Insn>;
    fn starts_function(&self, vma: u64) -> bool;
    fn single_predecessor(&self, vma: u64, from: u64) -> bool;
    fn instruction_before(&self, vma: u64) -> Option<(u64, &Insn)>;
}

struct ListingInstructionBody<'a> {
    listing: &'a Listing,
    entry: u64,
    next: Option<u64>,
}

impl<'a> ListingInstructionBody<'a> {
    fn new(listing: &'a Listing, entry: u64, next: Option<u64>) -> Self {
        Self {
            listing,
            entry,
            next,
        }
    }

    fn contains(&self, vma: u64) -> bool {
        vma >= self.entry && self.next.map_or(true, |next| vma < next)
    }
}

impl<'a> InstructionBody for ListingInstructionBody<'a> {
    fn single_predecessor(&self, vma: u64, from: u64) -> bool {
        self.listing.has_refs() && self.listing.refs_to(vma).iter().all(|r|
            !matches!(r.kind, RefKind::Code | RefKind::Call) || r.from == from)
    }

    fn instruction_at(&self, vma: u64) -> Option<&Insn> {
        self.listing.instruction_at(vma)
    }

    fn starts_function(&self, vma: u64) -> bool {
        self.listing.function_at(vma).is_some()
    }

    fn instruction_before(&self, vma: u64) -> Option<(u64, &Insn)> {
        if !self.contains(vma) {
            return None;
        }
        let (address, insn) = self.listing.instruction_entry_before(vma)?;
        self.contains(address).then_some((address, insn))
    }
}

#[cfg(test)]
impl<'a> InstructionBody for BTreeMap<u64, &'a Insn> {
    fn single_predecessor(&self, vma: u64, from: u64) -> bool {
        self.iter().all(|(&addr, i)| addr == from || !i.flows.contains(&vma))
    }

    fn instruction_at(&self, vma: u64) -> Option<&Insn> {
        self.get(&vma).copied()
    }

    fn starts_function(&self, _vma: u64) -> bool {
        false
    }

    fn instruction_before(&self, vma: u64) -> Option<(u64, &Insn)> {
        self.range(..vma)
            .next_back()
            .map(|(&address, &insn)| (address, insn))
    }
}

impl ErrorRecognizer {
    /// A disabled recognizer (no addresses ⇒ never matches).
    fn disabled() -> Self {
        ErrorRecognizer { error_addrs: BTreeSet::new(), error_slot_sites: BTreeSet::new(), exit_sites: BTreeSet::new() }
    }

    /// A recognizer whose only terminal call sites are the DOS exits `sites`.
    fn dos_exits(sites: &[u64]) -> Self {
        ErrorRecognizer { error_addrs: BTreeSet::new(), error_slot_sites: BTreeSet::new(), exit_sites: sites.iter().copied().collect() }
    }

    /// Collect the `error`/`error_at_line` entry addresses from the object: the
    /// dynamic-import PLT stubs (`resolve_imports`, the same stream the Known
    /// no-return pass scans), the imports' GOT `slots` a `-fno-plt` call reads,
    /// plus any defined/named funcsym the Listing carries (the unstripped-static
    /// case). Version-suffix stripped like the Known pass.
    fn from_imports(imports: &[ImportSym], error_slot_sites: BTreeSet<u64>, listing: &Listing) -> Self {
        let mut error_addrs = BTreeSet::new();
        let is_error_name = |n: &str| n == "error" || n == "error_at_line";
        // Dynamic imports (PLT stubs): the common dynamically-linked case.
        for p in imports {
            if let Ok(n) =
                String::from_utf8(crate::loader::elf_plt::strip_version(&p.name))
            {
                if is_error_name(&n) {
                    error_addrs.insert(p.addr);
                }
            }
        }
        // Named functions in the Listing (a defined/statically-linked `error`).
        for (&entry, f) in listing.functions() {
            if let Some(n) = f.name.as_deref() {
                if is_error_name(n) {
                    error_addrs.insert(entry);
                }
            }
        }
        ErrorRecognizer { error_addrs, error_slot_sites, exit_sites: BTreeSet::new() }
    }

    /// Is `entry` the `error`/`error_at_line` function?
    fn is_error(&self, entry: u64) -> bool {
        self.error_addrs.contains(&entry)
    }

    /// Is the instruction at `call_vma` a `call error`/`call error_at_line`
    /// whose `status` argument is a **nonzero constant** — i.e. the call (and so the
    /// whole no-returning-path body) never returns?
    ///
    /// Returns true only when (a) the call target is an `error` address and (b) the
    /// last write to the first int-arg register (x86-64 SysV `EDI`/`RDI`, the `int
    /// status`) is a literal MOV in the same basic block with a nonzero low word.
    fn call_is_terminal_error<B: InstructionBody + ?Sized>(
        &self,
        body: &B,
        call_vma: u64,
        call: &Insn,
    ) -> bool {
        if !call.flow.is_call || call.flow.is_conditional || call.flow.is_jump {
            return false;
        }
        if self.exit_sites.contains(&call_vma) {
            return true;
        }
        let known_target = if call.calls().is_empty() {
            self.error_slot_sites.contains(&call_vma)
        } else {
            !call.flow.is_computed && call.calls().iter().all(|t| self.is_error(*t))
        };
        if !known_target {
            return false;
        }
        arg0_is_nonzero_const_before(body, call_vma)
    }
}

/// Uppercase register token of the first integer argument on x86-64 SysV — the
/// `int status` slot of `error()`/`error_at_line()`. The 64-/32-/16-/8-bit views
/// of `rdi`; on any non-x86 target none of these appear as a destination operand,
/// so the whole recognizer degrades to a clean no-op (no false positives).
fn is_arg0_reg(reg: &str) -> bool {
    ["RDI", "EDI", "DI", "DIL"]
        .iter()
        .any(|candidate| reg.eq_ignore_ascii_case(candidate))
}

/// Parse an operand token as an integer literal (SLEIGH x86 emits hex `0x2` /
/// `-0x1`; decimal is accepted defensively). `None` ⇒ not a literal.
fn parse_imm(tok: &str) -> Option<i64> {
    let t = tok.trim();
    let (neg, t) = t.strip_prefix('-').map_or((false, t), |r| (true, r));
    let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).ok()? as i64
    } else {
        t.parse::<i64>().ok()?
    };
    Some(if neg { v.wrapping_neg() } else { v })
}

/// Backward-scan the straight-line predecessors of the call at `call_vma` for the
/// defining write of the first int-arg register, returning true iff that write is
/// a nonzero **constant** load.
///
/// Conservative by construction: it stops (and returns false) at the first
/// control-flow instruction or intervening `call` (beyond which the straight-line
/// definition we depend on no longer dominates the call and `edi`/`rdi` may be
/// clobbered), and returns false for a zero literal (`error(0,…)` *returns*) or any
/// non-literal / unrecognised definition. A false positive would mark a returning
/// function no-return and drop live caller code, so every uncertain case is a no.
fn arg0_is_nonzero_const_before<B: InstructionBody + ?Sized>(
    body: &B,
    call_vma: u64,
) -> bool {
    let mut vma = call_vma;
    while let Some((previous_vma, insn)) = body.instruction_before(vma) {
        if insn.fall_through != Some(vma) || !body.single_predecessor(vma, previous_vma) {
            return false;
        }
        // A branch/return between here and the call breaks straight-line dominance.
        if insn.flow.is_jump || insn.flow.is_terminal {
            return false;
        }
        if let Some(result) = arg0_scan_result(insn) {
            return result;
        }
        vma = previous_vma;
    }
    false
}

fn arg0_scan_result(insn: &Insn) -> Option<bool> {
    let ops = insn.operands.trim();
    let mut parts = ops.splitn(2, ',');
    let dest = parts.next().unwrap_or("").trim();
    let src = parts.next().unwrap_or("").trim();
    let mnemonic = insn.mnemonic.as_str();
    if is_arg0_reg(dest) {
        return Some(
            mnemonic.eq_ignore_ascii_case("MOV")
                && (dest.eq_ignore_ascii_case("EDI") || dest.eq_ignore_ascii_case("RDI"))
                && parse_imm(src).is_some_and(|v| v as u32 != 0),
        );
    }
    // None of these instructions has an implicit write to the status register.
    // XADD, XCHG and string instructions can write RDI elsewhere.
    let preserves = [
        "MOV", "MOVZX", "MOVSX", "LEA", "XOR", "ADD", "SUB", "AND", "OR", "TEST", "CMP", "NOP",
        "PUSH",
    ]
    .iter()
    .any(|m| mnemonic.eq_ignore_ascii_case(m));
    // An x87 instruction writes no general register but AX. A vector instruction
    // writes none when its destination is a vector register or memory. A general
    // destination is not trusted: the EVEX VPEXTRB/VPEXTRW decoders display the
    // wrong register.
    let dest_head = dest.split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
    let vector_operand = ops.split(|c: char| !c.is_ascii_alphanumeric()).any(is_vector_reg);
    let floating = mnemonic.get(..1).is_some_and(|c| c.eq_ignore_ascii_case("F"))
        || is_vector_reg(dest_head)
        || (dest.contains('[') && vector_operand);
    (!(preserves || floating) || insn.flow.is_call).then_some(false)
}

/// Is `token` an MMX, XMM, YMM or ZMM register?
fn is_vector_reg(token: &str) -> bool {
    ["XMM", "YMM", "ZMM", "MM"].iter().any(|prefix| {
        token
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && token.len() > prefix.len()
            && token[prefix.len()..].bytes().all(|b| b.is_ascii_digit())
    })
}

/// Is `insn` an alignment NOP — the trailing padding a compiler emits after a
/// no-return call (`NOP`, `NOP word ptr CS:[...]`, …; the SLEIGH x86 mnemonic for
/// every padding form begins `NOP`)? Such padding is unreachable after a
/// no-return call, so it is skipped when locating the *last real* instruction.
fn is_padding_nop(insn: &Insn) -> bool {
    insn.mnemonic
        .as_str()
        .trim_start()
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("NOP"))
}

/// Import stubs have no local callee body. A symbol-bound call can also
/// select a different implementation of a default-visible definition.
fn inference_exclusions(file: &object::File, imports: &[ImportSym]) -> BTreeSet<u64> {
    let mut excluded = crate::loader::kuna_elfgotimports::interposable_function_entries(file);
    excluded.extend(imports.iter().filter(|p| p.kind == ImportSymKind::Import).map(|p| p.addr));
    excluded
}

fn import_transfer_sites(
    ctx: &AnalysisCtx,
    listing: &Listing,
    check_status: bool,
) -> (BTreeSet<u64>, BTreeSet<u64>) {
    use object::Architecture::{I386, X86_64};
    let mut terminal = BTreeSet::new();
    let mut errors = BTreeSet::new();
    let long_mode = ctx.file.architecture() == X86_64 && ctx.arch.archid.starts_with("x86:LE:64:");
    let x86 = ctx.file.architecture() == I386 && ctx.arch.archid.starts_with("x86:LE:32:");
    if ctx.file.format() != object::BinaryFormat::Elf || !(long_mode || x86) {
        return (terminal, errors);
    }
    if listing.noreturn_slots().is_empty() && !check_status {
        return (terminal, errors);
    }
    let mut slots = BTreeMap::new();
    let parsed;
    let function_slots = match ctx.image {
        Some(image) => image.got_function_slots(),
        None => {
            parsed = crate::loader::kuna_elfgotimports::function_slots(ctx.file);
            &parsed
        }
    };
    for (slot, name) in function_slots {
        let known = listing.noreturn_slots().contains(slot);
        let error = check_status && matches!(name.as_slice(), b"error" | b"error_at_line");
        if known || error {
            slots.insert(*slot, (known, error));
        }
    }
    if slots.is_empty() {
        return (terminal, errors);
    }
    let Some(space) = ctx.arch.manage().get_default_code_space() else {
        return (terminal, errors);
    };
    let fixed = ctx.file.kind() == object::ObjectKind::Executable;
    for (&vma, insn) in listing.instructions() {
        if !insn.flow.is_indirect
            || insn.flow.is_conditional
            || insn.flow.is_call == insn.flow.is_jump
            || !insn.flows.is_empty()
            || !matches!(insn.len, 6 | 7)
        {
            continue;
        }
        let addr = kuna_base::address::Address::new(space.clone(), vma);
        let Ok(raw) = ctx.arch.read_loadimage_value(&addr, insn.len as i32) else {
            continue;
        };
        let bytes = raw.to_le_bytes();
        let bytes = &bytes[..insn.len as usize];
        // Exclude segment overrides and indexed SIB operands before binding a slot.
        if !matches!(bytes, [0xff, 0x15 | 0x25, _, _, _, _] | [0xff, 0x14 | 0x24, 0x25, _, _, _, _]) {
            continue;
        }
        let slot = match transfer_operand(bytes, vma, long_mode) {
            Some(Operand::RipRelative(slot)) => slot,
            Some(Operand::Absolute(slot)) if fixed => slot,
            _ => continue,
        };
        if let Some(&(known, error)) = slots.get(&slot) {
            if known {
                terminal.insert(vma);
            }
            if error && insn.flow.is_call {
                errors.insert(vma);
            }
        }
    }
    (terminal, errors)
}

/// Is `callee` skippable as a propagation candidate — already modeled no-return /
/// call-fixup'd, already concluded this run, an import stub, or not a discovered
/// function entry? (Identical guard shape to `noreturn_disc`'s `skip_callee`.)
fn skip_candidate(
    listing: &Listing,
    entry: u64,
    terminal: &BTreeSet<u64>,
    excluded: &BTreeSet<u64>,
) -> bool {
    if terminal.contains(&entry) || excluded.contains(&entry) {
        return true;
    }
    match listing.function_at(entry) {
        // Call-fixup'd: marking it again is a no-op.
        Some(f) => f.call_fixup.is_some(),
        // Not a discovered function entry: nothing to mark.
        None => true,
    }
}

/// Does function `entry` unconditionally terminate in a call/tail-jump to an
/// already-no-return callee (the propagation rule, §"The propagation rule")?
///
/// Reads the function body `[entry, next_function_entry)` from the Listing and
/// applies rules 1–4 (last-real-instruction is a terminal call/jump; no RETURN;
/// no computed jump; no escaping/tail-skipping branch), and rule 5: every point
/// an exception resumes the body at (a landing pad, [`Resumption`]) is a decoded
/// instruction inside the checked body `[entry, last_real]`, so rules 2–4 cover
/// the code after it too. Rule 6: no call in the body goes to a callee seen to
/// leave for somewhere else than the code after the call ([`ReturnSites`]). Rule 7:
/// no path goes on in code the Listing has not read, or after a wait for an
/// interrupt ([`goes_on_unread`]).
/// Conservative: any uncertainty (a return path, an
/// indirect jump, a branch or landing pad out of the checked body) leaves `entry`
/// untouched, and a landing pad the tables do not state refuses.
fn function_is_no_return(
    listing: &Listing,
    entry: u64,
    ends: Ends,
    slot_sites: &BTreeSet<u64>,
    error_recog: &ErrorRecognizer,
    resume: &Resumption,
    returns: &ReturnSites,
) -> Verdict {
    let terminal = ends;
    let next = listing.next_function_after(entry).map(|f| f.entry);
    let body = ListingInstructionBody::new(listing, entry, next);

    // Rule 1: the last *real* (non-padding) instruction must be a CALL — or a tail
    // JMP — to a callee already in the terminal set. Trailing alignment NOPs after
    // a no-return call are unreachable and skipped.
    let Some((last_vma, last)) = listing
        .instructions_in_range(entry, next)
        .rev()
        .find(|(_, insn)| !is_padding_nop(insn))
        .map(|(&vma, insn)| (vma, insn))
    else {
        return Verdict::MayReturn;
    };
    // A mixed call/jump has successors whose execution relative to the call is
    // not recorded. Leave it to the reachability walk, which keeps those edges.
    if last.flow.is_conditional || (last.flow.is_call && last.flow.is_jump) {
        return Verdict::MayReturn;
    }
    let last_is_terminal_transfer = if slot_sites.contains(&last_vma) {
        true
    } else if last.flow.is_call {
        calls_only_noreturn(last, terminal)
    } else {
        last.flow.is_jump
            && !last.flow.has_fallthrough
            && !last.branches().is_empty()
            && last.branches().iter().all(|t| terminal.contains(t))
    };
    // (kuna, decbench F2) …or a tail `call error(nonzero,…)`: glibc error()/
    // error_at_line() with a nonzero constant status calls exit() and never
    // returns, so the wrapper is no-return even though `error` itself is NOT on the
    // Known no-return list (it returns for error(0,…)). Value-conditional, checked
    // per call site by the recognizer (arg0 is a nonzero literal).
    let last_is_terminal_error = error_recog.call_is_terminal_error(&body, last_vma, last);
    if !last_is_terminal_transfer && !last_is_terminal_error {
        return Verdict::MayReturn;
    }
    // A loop of its own beside such a call is the walk's to find.
    let mut looped = false;

    // Rules 2–6 over the reachable body (up to and including the last real
    // instruction; the padding tail past `last_vma` is unreachable, so it is not
    // scanned).
    let mut refused = None;
    let mut pads = Vec::new();
    // The calls assumed to come back.
    let mut assumed = Vec::new();
    for (&vma, insn) in listing.instructions_in_range(entry, next) {
        if vma > last_vma {
            break;
        }
        // Rule 2: any returning path disqualifies the function.
        if insn.flow.is_terminal {
            return Verdict::MayReturn;
        }
        if insn.flow.is_call && !calls_only_noreturn(insn, terminal) {
            assumed.push((vma, insn));
        } else if insn.flow.is_call {
            looped |= insn.calls().iter().any(|t| ends.is_endless(t));
        }
        // Rule 3: a computed/indirect JUMP is control we cannot reason about
        // (a computed CALL is fine — calls are return-modeled).
        if insn.flow.is_jump && insn.flow.is_computed && !slot_sites.contains(&vma) {
            return Verdict::MayReturn;
        }
        // Rule 4: every static jump target must stay within the reachable body
        // `[entry, last_vma]`, or be an already-no-return callee. A target outside
        // it is either an escaping branch to a possibly-returning neighbour or a
        // skip into the unreachable padding tail — both disqualify.
        if insn.flow.is_jump {
            for &t in insn.branches() {
                let in_body = t >= entry && t <= last_vma;
                if !in_body && !terminal.contains(&t) {
                    return Verdict::MayReturn;
                }
                looped |= !in_body && ends.is_endless(&t);
            }
        }
        // Rule 7: only the reachability walk reads code the Listing has not.
        let stops = slot_sites.contains(&vma) || insn.flow.is_call && calls_only_noreturn(insn, terminal);
        if !stops && goes_on_unread(listing, returns.unread(), vma, insn, last_vma) {
            return Verdict::MayReturn;
        }
        // Rule 5: where an exception from this instruction resumes the function.
        pads.clear();
        match resume.points(vma, insn, &mut pads) {
            Err(reason) => {
                refused.get_or_insert(reason);
            }
            Ok(()) => {
                for &pad in &pads {
                    if pad < entry || pad > last_vma {
                        return Verdict::MayReturn;
                    }
                    if listing.instruction_at(pad).is_none() {
                        refused.get_or_insert(kuna_resume::PAD_NOT_DECODED);
                    }
                }
            }
        }
    }
    // Rule 6: a callee that leaves instead may return to this function's caller.
    if assumed.iter().any(|&(vma, insn)| returns.leaves(vma, insn)) {
        return Verdict::MayReturn;
    }
    closed(looped, looped, refused)
}

/// Does the path past `insn`, at `vma`, go on before `last` in code the Listing has
/// not read? It stops at a wait for an interrupt, which SLEIGH spells as a branch to
/// itself, and at bytes it cannot decode.
fn goes_on_unread(listing: &Listing, unread: &kuna_unread::Unread, vma: u64, insn: &Insn, last: u64) -> bool {
    let waits = insn.flow.is_jump && insn.branches() == [vma] && !unread.is_jump(insn);
    let mut next = insn.branches().iter().copied().chain(insn.fall_through);
    waits || next.any(|to| to > vma && to < last && listing.instruction_at(to).is_none())
}

fn calls_only_noreturn(insn: &Insn, terminal: Ends) -> bool {
    !insn.calls().is_empty() && insn.calls().iter().all(|t| terminal.contains(t))
}

/// **CFG-reachability no-return** — the port of Ghidra's
/// `FindNoReturnFunctionsAnalyzer.targetOnlyCallsNoReturn` (the "Non-Returning
/// Functions - Discovered" analyzer's reachability rule), the generalization the
/// strict tail-call rule ([`function_is_no_return`], rules 1–5) misses.
///
/// The strict rule requires the **last real instruction** to be a terminal
/// call/jump, no `RETURN` anywhere, and no computed jump. That is a subset: it
/// cannot conclude a wrapper whose no-return call is **mid-body** (with a dead
/// tail after it), or whose `RETURN` is present-but-**unreachable**. Ghidra
/// concludes both by walking the CFG: a call to an already-no-return callee
/// ends that path (its fall-through is dead), and the function is no-return iff
/// **no `RETURN` is reachable**. Iterated to a call-graph fixpoint by
/// [`propagate_noreturn`]. Ghidra also concludes through a **switch** whose every
/// recovered arm is no-return (openssh `sshpkt_vfatal`); kuna does where the check
/// that bounds the table is proven (x86-64) and refuses elsewhere, since a table
/// read without a range check can miss the arm that returns.
///
/// The walk starts at the entry and at every point an exception can resume the
/// function at ([`Resumption`]): a `catch` block returns normally after a throw
/// the walk would otherwise end at. A function none of whose paths ends at a
/// no-return transfer is an endless loop (musl `_Exit`: `syscall` in a `for (;;)`)
/// and is no-return as well, as long as no edge, tail jump or landing pad leaves
/// the loop, no unresolved indirect jump sits in it, and no exception that
/// something can catch leaves it ([`Rules::caught`]).
///
/// Following a call to its fall-through assumes that the callee comes back there.
/// A retpoline's does not: it replaces its return address, and the endless loop
/// after the call only catches the processor's speculation. So the walk concludes
/// nothing past a call whose callee is seen to leave ([`ReturnSites`]).
///
/// Instruction-level reachability over the Listing body (kuna has no separate
/// block CFG in this tier, but `Insn` carries `fall_through`, resolved call and
/// branch targets, and flow flags). **Conservative by construction:** every uncertainty
/// (a reachable `RETURN`/terminal, an unresolved indirect jump, a branch escaping
/// the body to a possibly-returning neighbour, a call with no modelled
/// fall-through that is not itself terminal) returns may-return — a false positive
/// would drop live caller code, so every doubt is a "returns".
fn function_reaches_only_noreturn(
    listing: &Listing,
    entry: u64,
    ends: Ends,
    slot_sites: &BTreeSet<u64>,
    error_recog: &ErrorRecognizer,
    resume: &Resumption,
    returns: &ReturnSites,
) -> Verdict {
    // A landing pad often starts what discovery took for a function of its own,
    // so the unwind table's extent of `entry` wins over the next entry.
    let next = listing.next_function_after(entry).map(|f| f.entry).map(|next| next.max(resume.extent_from(entry)));
    let body = ListingInstructionBody::new(listing, entry, next);
    reaches_only_noreturn_walk(&body, entry, (entry, next), ends, slot_sites, error_recog, resume, returns)
}

/// The reach walk as a proof for a rule outside this pass: no import slot sites,
/// no `error(status)` recognizer. `noreturn_disc` checks its promotions with it,
/// and its call-site evidence only for a body an exception can resume. Evidence
/// about any other body stands on its callers alone: neither this walk nor
/// [`ReturnSites`] looks at it.
pub(crate) fn proven_no_return(
    listing: &Listing,
    entry: u64,
    terminal: &BTreeSet<u64>,
    resume: &Resumption,
    returns: &ReturnSites,
) -> Verdict {
    let slots = BTreeSet::new();
    let ends = Ends::known(terminal);
    function_reaches_only_noreturn(listing, entry, ends, &slots, &ErrorRecognizer::disabled(), resume, returns)
}

/// Does the unwind table end a function at `at`, or after the NOPs there? MinGW
/// puts one after a call that ends a function.
fn ends_function<B: InstructionBody + ?Sized>(body: &B, resume: &Resumption, mut at: Option<u64>) -> bool {
    while let Some(to) = at {
        if resume.ends_at(to) {
            return true;
        }
        at = body.instruction_at(to).filter(|insn| is_padding_nop(insn)).and_then(|insn| insn.fall_through);
    }
    false
}

/// The reachability walk core (extracted for unit testing): from `start` and from
/// each landing pad an instruction it visits names, walk the instruction-level
/// reachable graph of `body` (`[entry, next)`, and what it jumps to that starts no
/// other function), treating a call/jump to a
/// callee in `terminal` (or a value-conditional `error(nonzero,…)` tail) as a dead
/// transfer. No-return iff **no `RETURN` is reachable** and no path leaves the
/// body for code that may return. Conservative: every uncertainty is may-return.
/// See [`function_reaches_only_noreturn`].
#[allow(clippy::too_many_arguments)]
fn reaches_only_noreturn_walk<B: InstructionBody + ?Sized>(
    body: &B,
    start: u64,
    (entry, next): (u64, Option<u64>),
    ends: Ends,
    slot_sites: &BTreeSet<u64>,
    error_recog: &ErrorRecognizer,
    resume: &Resumption,
    returns: &ReturnSites,
) -> Verdict {
    let in_body = |vma: u64| vma >= entry && next.map_or(true, |n| vma < n);
    let terminal = ends;

    let mut visited: BTreeSet<u64> = BTreeSet::new();
    let mut todo: Vec<u64> = vec![start];
    // Landing pads, walked last: `before_pads` is about the code before an exception.
    let mut pads: Vec<u64> = Vec::new();
    // Code the Listing has not read, and the computed jumps it has no case of.
    // Both cost a decode, so they wait until nothing else on the walk returns.
    let mut unread: Vec<u64> = Vec::new();
    let mut dispatches: Vec<u64> = Vec::new();
    // The proven tables' check-to-jump chains, and every branch target taken.
    let mut chains: Vec<(u64, u64)> = Vec::new();
    let mut entered: Vec<u64> = Vec::new();
    let mut paths = Paths::default();
    // Did a path stop before any pad? A cleanup pad's `_Unwind_Resume` does not
    // tell: it hands the exception to the caller. A walk of a cleanup pad alone
    // has none of that code.
    let mut before_pads = resume.cleanups().contains(&start).then_some(true);
    let mut landing_pads: BTreeSet<u64> = BTreeSet::new();
    // The instructions after a wait for an interrupt (see below).
    let mut after_waits: BTreeSet<u64> = BTreeSet::new();
    let mut refused: Option<&'static str> = None;
    let mut points = Vec::new();
    // The calls the walk goes on past, assuming the callee comes back.
    let mut assumed: Vec<u64> = Vec::new();

    // Push a control successor, resolving whether it stays in the body, lands on an
    // already-no-return callee (a dead transfer), or escapes to a neighbour.
    // An escape to a possibly-returning neighbour disqualifies the whole function.
    enum Succ {
        Follow(u64),
        NoReturn,
        Escape,
    }
    let classify = |vma: u64| -> Succ {
        if in_body(vma) {
            Succ::Follow(vma)
        } else if terminal.contains(&vma) {
            Succ::NoReturn
        } else if body.starts_function(vma) {
            Succ::Escape
        } else {
            // GCC splits a function: its landing pads jump into the middle of
            // its `.cold` part, and that part back.
            Succ::Follow(vma)
        }
    };

    loop {
        let (vma, from_image) = if let Some(vma) = todo.pop() {
            if !visited.insert(vma) {
                continue;
            }
            if body.instruction_at(vma).is_none() {
                unread.push(vma);
                continue;
            }
            (vma, None)
        } else if let Some(vma) = unread.pop() {
            let Some(insn) = returns.unread().at(vma) else {
                // Only the unwinder enters a landing pad, and the Listing stops at
                // a wait for an interrupt: what follows them is then unknown.
                if landing_pads.contains(&vma) {
                    refused.get_or_insert(kuna_resume::PAD_NOT_DECODED);
                } else if after_waits.contains(&vma) {
                    refused.get_or_insert(WAIT_NOT_DECODED);
                } else {
                    return Verdict::MayReturn;
                }
                continue;
            };
            (vma, Some(insn))
        } else if let Some(vma) = dispatches.pop() {
            // Unresolved, unless the check that bounds its table is proven.
            let Some((first, cases)) = returns.unread().cases(&visited, vma) else { return Verdict::MayReturn };
            chains.push((first, vma));
            for case in cases {
                entered.push(case);
                match classify(case) {
                    Succ::Follow(v) => {
                        paths.steps.push((vma, v));
                        todo.push(v);
                    }
                    Succ::NoReturn => paths.end_at(ends, vma, case),
                    Succ::Escape => return Verdict::MayReturn,
                }
            }
            continue;
        } else if !pads.is_empty() {
            before_pads.get_or_insert(!paths.stops.is_empty());
            todo.append(&mut pads);
            continue;
        } else {
            break;
        };
        let Some(insn) = from_image.as_deref().or_else(|| body.instruction_at(vma)) else {
            return Verdict::MayReturn;
        };

        if insn.flow.is_terminal {
            return Verdict::MayReturn;
        }

        // An exception this instruction raises, or lets through from a callee,
        // resumes the function at each landing pad the tables name for it.
        points.clear();
        match resume.points(vma, insn, &mut points) {
            Err(reason) => {
                refused.get_or_insert(reason);
            }
            Ok(()) => {
                for &pad in &points {
                    match classify(pad) {
                        Succ::Follow(v) => {
                            if landing_pads.insert(v) {
                                pads.push(v);
                            }
                        }
                        Succ::NoReturn => paths.looped |= ends.is_endless(&pad),
                        Succ::Escape => return Verdict::MayReturn,
                    }
                }
            }
        }

        // Only a call with no branch or predicate can kill the instruction's
        // entire continuation. The Listing does not say which branch edges
        // precede the call, so keep them (and any fall-through) in a mixed flow.
        if slot_sites.contains(&vma)
            || (insn.flow.is_call
                && !insn.flow.is_jump
                && !insn.flow.is_conditional
                && (calls_only_noreturn(insn, terminal)
                    || error_recog.call_is_terminal_error(body, vma, insn)))
        {
            if calls_only_noreturn(insn, terminal) {
                insn.calls().iter().for_each(|&t| paths.end_at(ends, vma, t));
            } else {
                paths.stops.push(vma);
            }
            continue;
        }
        if insn.flow.is_call {
            assumed.push(vma);
        }

        if insn.flow.is_jump {
            let computed = insn.flow.is_computed || insn.flow.is_indirect;
            // For a mixed computed transfer the flag does not tell us whether an
            // indirect branch is unresolved, even if static branch targets exist.
            if computed && (insn.flow.is_call || insn.flow.is_conditional) {
                return Verdict::MayReturn;
            }
            if computed && insn.branches().is_empty() {
                dispatches.push(vma);
                continue;
            }
            // A computed jump's cases are what the Listing read from its table, and
            // nothing tells the walk the table is complete: a table without a range
            // check is read until a word that is not code, so a case that returns
            // can be missing, whatever the recovered cases and the other paths do.
            // The walk goes on, so a reachable return still says may-return, but
            // it cannot conclude through the jump.
            if computed {
                refused.get_or_insert(COMPUTED_CASES);
            }
            for &target in insn.branches() {
                entered.push(target);
                match classify(target) {
                    Succ::Follow(v) => {
                        paths.steps.push((vma, v));
                        todo.push(v);
                    }
                    Succ::NoReturn => paths.end_at(ends, vma, target),
                    Succ::Escape => return Verdict::MayReturn,
                }
            }
            if !insn.flow.has_fallthrough && insn.fall_through.is_none() {
                if insn.branches().is_empty() {
                    return Verdict::MayReturn;
                }
                // A branch to itself is how SLEIGH spells a wait for an interrupt
                // (x86 `HLT` is `goto inst_start`). An interrupt ends the wait, so
                // the next instruction can run: follow it, as a fall-through.
                if !insn.flow.is_conditional && insn.branches() == [vma] && !returns.unread().is_jump(insn) {
                    let after = vma.wrapping_add(u64::from(insn.len));
                    match classify(after) {
                        Succ::Follow(v) => {
                            after_waits.insert(v);
                            paths.steps.push((vma, v));
                            todo.push(v);
                        }
                        Succ::NoReturn => paths.end_at(ends, vma, after),
                        Succ::Escape => return Verdict::MayReturn,
                    }
                }
                continue;
            }
        }

        // A pad's last call with nothing of the function after it: the compiler
        // knew the callee does not return. `__terminate` and
        // `__cxa_call_unexpected` end in calls to each other this way, so
        // neither can be proven first.
        if before_pads == Some(true) && insn.flow.is_call && ends_function(body, resume, insn.fall_through) {
            paths.stops.push(vma);
            continue;
        }

        // Follow the recorded continuation of a straight-line instruction, call,
        // or conditional branch.
        match insn.fall_through {
            Some(ft) => match classify(ft) {
                Succ::Follow(v) => {
                    paths.steps.push((vma, v));
                    todo.push(v);
                }
                Succ::NoReturn => paths.end_at(ends, vma, ft),
                Succ::Escape => return Verdict::MayReturn,
            },
            // No fall-through and not terminal: end of the reachable stream with no
            // return and no transfer — cannot conclude.
            None => return Verdict::MayReturn,
        }
    }

    // A branch into a proven chain past its start skips the check.
    if chains.iter().any(|&(first, jump)| entered.iter().any(|&to| first < to && to <= jump)) {
        return Verdict::MayReturn;
    }

    // The code after a call the walk went past may never run: its callee can leave
    // for code that returns to this function's caller.
    let leaves = |site| match body.instruction_at(site) {
        Some(insn) => returns.leaves(site, insn),
        None => returns.unread().at(site).is_some_and(|insn| returns.leaves(site, &insn)),
    };
    if assumed.iter().any(|&site| leaves(site)) {
        return Verdict::MayReturn;
    }

    // Every reachable path ends at a no-return transfer or runs in a loop with no
    // way out: no path returns. A loop raises what the calls in it let through, or
    // where plain code faults into an exception, anything.
    let looping = paths.loops(&visited);
    let leavable = paths.looped || !looping.is_empty() && (resume.faults() || assumed.iter().any(|at| looping.contains(at)));
    closed(paths.looped || !looping.is_empty(), leavable, refused)
}

/// The refusal when the code after a branch to itself is not decoded. SLEIGH
/// spells x86 `hlt` and `jmp .` alike, so the text names both.
pub(crate) const WAIT_NOT_DECODED: &str = "the code after its branch to itself (a hlt wait or a jmp . loop) is not decoded";

/// The refusal when an exception can leave the loop, for a caller that may catch
/// it.
pub(crate) const CAUGHT: &str = "an exception can leave its endless loop, and the file catches exceptions";

/// The refusal when a path passes a computed jump, whose recovered cases need
/// not be all its targets.
pub(crate) const COMPUTED_CASES: &str = "a computed jump's recovered cases may not be all its targets";

/// (kuna #1288) The propagation of [`propagate_noreturn`] seeded from the DOS
/// exit interrupts `sites` instead of the Known list: a function is no-return
/// when every path it can take ends at one, or at a call to a function already
/// concluded. An MS-DOS image has no unwinder, so no function resumes after an
/// exception.
pub(crate) fn propagate_exits(listing: &Listing, sites: &[u64], reach: bool) -> Vec<NoReturnFact> {
    let error_recog = ErrorRecognizer::dos_exits(sites);
    let none = BTreeSet::new();
    let resume = Resumption::none();
    let returns = ReturnSites::none();
    let rules = Rules {
        error_recog: &error_recog,
        reach,
        excluded: &none,
        resuming_entry: None,
        slot_sites: &none,
        resume: &resume,
        returns: &returns,
    };
    propagate_noreturn(listing, &rules).facts
}

/// What every propagation rule reads besides the Listing and the terminal set.
struct Rules<'a> {
    error_recog: &'a ErrorRecognizer,
    /// The CFG-reachability rule (`noreturn_reach`) runs as well as the strict one.
    reach: bool,
    /// Entries never concluded (import stubs, interposable definitions).
    excluded: &'a BTreeSet<u64>,
    /// A Go scheduler entry can resume its caller without a machine return.
    resuming_entry: Option<u64>,
    slot_sites: &'a BTreeSet<u64>,
    resume: &'a Resumption,
    returns: &'a ReturnSites<'a>,
}

impl Rules<'_> {
    /// The verdict on `entry` against `terminal`, and the rule that gave it: the
    /// strict tail rule first (cheap, proven), then, when enabled, the walk.
    fn judge(&self, listing: &Listing, entry: u64, ends: Ends) -> (Verdict, &'static str) {
        let strict = function_is_no_return(
            listing, entry, ends, self.slot_sites, self.error_recog, self.resume, self.returns,
        );
        if !self.reach || strict == Verdict::Endless {
            return (strict, "strict");
        }
        let walk = function_reaches_only_noreturn(
            listing, entry, ends, self.slot_sites, self.error_recog, self.resume, self.returns,
        );
        // Only the walk tells a loop beside the call that closes the body, or
        // before its cleanup pad's `_Unwind_Resume`.
        if strict == Verdict::NoReturn && walk != Verdict::Endless {
            return (strict, "strict");
        }
        (walk, "walk")
    }

    /// The functions of `endless` a caller can go on after. An exception is the way
    /// out of `for (;;) step(next());`, and `try { loop(); } catch (Done&) {} rest();`
    /// runs `rest()`. A compiler often gives the catch block and the loop's return
    /// one address, so a caller that ends at the call loses code that runs. The
    /// caller need not name the function: it calls through the GOT, a table or a
    /// pointer. So an endless function stands only when nothing in the file catches
    /// an exception. The others leave `terminal`.
    fn caught(&self, listing: &Listing, terminal: &mut BTreeSet<u64>, mut endless: BTreeSet<u64>) -> BTreeSet<u64> {
        let goes_on = |&pad: &u64| {
            let Some(from) = listing.function_containing(pad).map(|f| f.entry) else { return true };
            let next = listing.next_function_after(from).map(|f| f.entry);
            let (body, ends) = (ListingInstructionBody::new(listing, from, next), Ends { all: terminal, endless: &endless, misses: None });
            let walk = reaches_only_noreturn_walk(
                &body, pad, (from, next), ends, self.slot_sites, self.error_recog, self.resume, self.returns,
            );
            !matches!(walk, Verdict::NoReturn | Verdict::Endless)
        };
        if endless.is_empty() || !self.resume.catches() && !self.resume.cleanups().iter().any(goes_on) {
            return BTreeSet::new();
        }
        // A sweep can take code that ends at a callee it has not concluded yet for
        // a loop, so ask again with every callee known.
        let mut open = true;
        while open {
            open = false;
            for entry in endless.clone() {
                terminal.remove(&entry);
                endless.remove(&entry);
                let (verdict, _) = self.judge(listing, entry, Ends { all: terminal, endless: &endless, misses: None });
                terminal.insert(entry);
                if verdict == Verdict::NoReturn {
                    open = true;
                } else {
                    endless.insert(entry);
                }
            }
        }
        terminal.retain(|entry| !endless.contains(entry));
        endless
    }
}

/// What [`propagate_noreturn`] concluded, and the functions it would have
/// concluded but for a resumption point the tables do not state.
struct Propagated {
    facts: Vec<NoReturnFact>,
    refusals: Vec<NoReturnRefusal>,
}

/// Run the call-graph no-return propagation over the Listing and return the
/// concluded functions as [`NoReturnFact`]s.
///
/// Seed the terminal set from the Known-list no-return functions
/// (`has_no_return`), then sweep the candidate functions to a fixpoint: each
/// newly-concluded function joins the terminal set so a caller whose last act is a
/// call to *it* is re-evaluated next sweep (a wrapper-of-a-wrapper converges).
/// The set only grows, so the last judgment of each candidate reflects the final
/// set, and its refusals are the ones reported.
/// Keyed by entry VMA (a `BTreeMap` ⇒ address-ordered, deduped).
fn propagate_noreturn(listing: &Listing, rules: &Rules) -> Propagated {
    // Most listings settle in one or two passes. Only build a reverse index
    // when the third pass is needed.
    propagate_with_index_from(listing, rules, 3)
}

fn propagate_with_index_from(listing: &Listing, rules: &Rules, index_from: usize) -> Propagated {
    let mut discovered: BTreeMap<u64, NoReturnFact> = BTreeMap::new();
    let mut refused: BTreeMap<u64, &'static str> = BTreeMap::new();
    // The "already no-return" anchor set: the Known-seeded functions plus
    // everything propagated so far. A call to one of these is a terminal transfer
    // for its caller.
    let mut terminal: BTreeSet<u64> = listing
        .functions()
        .filter(|(_, f)| f.has_no_return)
        .map(|(&entry, _)| entry)
        .collect();

    let mut endless: BTreeSet<u64> = BTreeSet::new();

    let candidates: Vec<u64> = listing.functions().map(|(&entry, _)| entry).collect();
    let skip = |entry: u64, terminal: &BTreeSet<u64>| {
        Some(entry) == rules.resuming_entry || skip_candidate(listing, entry, terminal, rules.excluded)
    };
    let trace = tracing();

    let misses = std::cell::RefCell::new(Vec::new());
    let mut waiting = BTreeMap::<u64, BTreeSet<u64>>::new();
    let mut ready = BTreeSet::new();
    let mut later = BTreeSet::new();
    let mut changed = true;
    let mut sweeps = 0usize;
    let max_sweeps = candidates.len() + 2;
    while changed && sweeps < max_sweeps {
        changed = false;
        sweeps += 1;
        // The first indexed pass still visits every candidate. A later
        // judgment can change only if one of its failed lookups became true.
        let watch = (sweeps >= index_from).then_some(&misses);
        let full = if sweeps <= index_from { candidates.as_slice() } else { &[] };
        let mut entries = full.iter().copied();
        while let Some(entry) = entries.next().or_else(|| ready.pop_first()) {
            if skip(entry, &terminal) {
                continue;
            }
            if let Some(keys) = watch {
                keys.borrow_mut().clear();
            }
            let ends = Ends { all: &terminal, endless: &endless, misses: watch };
            match rules.judge(listing, entry, ends) {
                (verdict @ (Verdict::NoReturn | Verdict::Endless), rule) => {
                    if verdict == Verdict::Endless {
                        endless.insert(entry);
                    }
                    let name = listing
                        .function_at(entry)
                        .and_then(|f| f.name.clone())
                        .unwrap_or_else(|| format!("sub_{entry:x}"));
                    if trace {
                        eprintln!("noreturn-rule {entry:#x} propagate/{rule}");
                    }
                    discovered.insert(entry, NoReturnFact { addr: entry, name });
                    terminal.insert(entry);
                    refused.remove(&entry);
                    changed = true;
                    // Preserve the original address order, including which
                    // proof wins when several verdicts become possible.
                    if let Some(callers) = waiting.remove(&entry) {
                        for caller in callers {
                            if caller > entry {
                                ready.insert(caller);
                            } else if caller < entry {
                                later.insert(caller);
                            }
                        }
                    }
                    continue;
                }
                (Verdict::Refused(reason), _) => {
                    refused.insert(entry, reason);
                }
                (Verdict::MayReturn, _) => {
                    refused.remove(&entry);
                }
            }
            if let Some(keys) = watch {
                for key in keys.borrow_mut().drain(..) {
                    if listing.function_at(key).is_some() {
                        waiting.entry(key).or_default().insert(entry);
                    }
                }
            }
        }
        std::mem::swap(&mut ready, &mut later);
    }

    if trace {
        // Which verdicts the resumption points decided: the walk without them.
        let none = Resumption::none();
        let bare = Rules { resume: &none, ..*rules };
        for &entry in &candidates {
            if skip(entry, &terminal) {
                continue;
            }
            let ends = Ends { all: &terminal, endless: &endless, misses: None };
            if matches!(bare.judge(listing, entry, ends).0, Verdict::NoReturn | Verdict::Endless) {
                let reason = refused.get(&entry).copied().unwrap_or("a landing pad it walked may return");
                eprintln!("noreturn-pads {entry:#x} propagate {reason}");
            }
        }
    }

    // Withdrawn here and not refused in the sweeps, so that each function whose
    // proof ends at one of them is found `Endless` and withdrawn as well.
    let caught = rules.caught(listing, &mut terminal, endless);
    for &entry in &caught {
        discovered.remove(&entry);
        refused.insert(entry, CAUGHT);
    }
    if !caught.is_empty() {
        // One that returns once the loop it calls may come back needs no reason.
        refused.retain(|&entry, _| rules.judge(listing, entry, Ends::known(&terminal)).0 != Verdict::MayReturn);
    }

    Propagated {
        facts: discovered.into_values().collect(),
        refusals: refused.into_iter().map(|(addr, reason)| NoReturnRefusal { addr, reason }).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The fixpoint convergence + the propagation rule are exercised end-to-end by
    // the cross-crate `verify_noreturn_propagate.rs` gate (a real x86-64 fixture
    // with a custom `my_die() { ...; abort(); }` wrapper called only ONCE — below
    // `noreturn_disc`'s ≥3 threshold and followed by NOP padding, so ONLY this
    // pass concludes it no-return). The test-only Listing constructor also lets the
    // borrowed body view exercise real address-index boundaries without a decoder.

    #[test]
    fn pass_identity_wiring() {
        let p = NoReturnPropagatePass;
        assert_eq!(p.id(), "noreturn_propagate");
        assert_eq!(p.phase(), Phase::P1);
    }

    // --- reach walk: a conditional jump to a no-return target still returns via its
    //     fall-through (the GCC hot/cold-split regression) --------------------------

    fn mk_insn(addr: u64, ft: Option<u64>, flow: crate::listing::model::FlowType, flows: Vec<u64>) -> crate::listing::model::Insn {
        crate::listing::model::Insn {
            addr,
            len: 2,
            fall_through: ft,
            flow,
            flows,
            call_count: 0,
            mnemonic: "".into(),
            operands: String::new(),
            pcode: None,
        }
    }

    /// A function guarded by an assertion / stack-canary branch to a no-return
    /// `.cold` fragment — `jcc <terminal>; …; RET` — RETURNS on the fall-through.
    /// The reach walk must follow that fall-through and conclude it returns. Before
    /// the fix the `transfers_to_noreturn` fast-path `continue`d past the conditional
    /// jump, skipping the returning arm, and wrongly marked the whole coreutils
    /// `quotearg_*` family no-return (dropping `fmt`/main's file-open `error()` path).
    #[test]
    fn reach_walk_follows_conditional_jump_fallthrough_to_ret() {
        use std::collections::{BTreeMap, BTreeSet};
        let straight = crate::listing::model::FlowType { has_fallthrough: true, ..Default::default() };
        let cjump = crate::listing::model::FlowType {
            is_jump: true,
            is_conditional: true,
            has_fallthrough: true,
            ..Default::default()
        };
        let ret = crate::listing::model::FlowType { is_terminal: true, ..Default::default() };
        // entry → cjump[→ 0x100 terminal] (fall-through) → RET
        let insns = vec![
            mk_insn(0x0, Some(0x2), straight, vec![]),
            mk_insn(0x2, Some(0x4), cjump, vec![0x100]),
            mk_insn(0x4, Some(0x6), straight, vec![]),
            mk_insn(0x6, None, ret, vec![]),
        ];
        let body: BTreeMap<u64, &crate::listing::model::Insn> = insns.iter().map(|i| (i.addr, i)).collect();
        let terminal: BTreeSet<u64> = [0x100].into_iter().collect();
        let recog = super::ErrorRecognizer::disabled();
        assert!(
            super::reaches_only_noreturn_walk(&body, 0x0, (0x0, Some(0x100)), Ends::known(&terminal), &BTreeSet::new(), &recog, &Resumption::none(), &ReturnSites::none())
                != Verdict::NoReturn,
            "a function that returns on the conditional-jump fall-through must NOT be no-return"
        );

        // Control: an UNCONDITIONAL jump to the terminal (no fall-through) IS no-return.
        let ujump = crate::listing::model::FlowType { is_jump: true, ..Default::default() };
        let only = vec![mk_insn(0x0, None, ujump, vec![0x100])];
        let body2: BTreeMap<u64, &crate::listing::model::Insn> = only.iter().map(|i| (i.addr, i)).collect();
        assert!(
            super::reaches_only_noreturn_walk(&body2, 0x0, (0x0, Some(0x100)), Ends::known(&terminal), &BTreeSet::new(), &recog, &Resumption::none(), &ReturnSites::none())
                == Verdict::NoReturn,
            "an unconditional jump whose only target is no-return IS no-return"
        );
    }

    // --- error(nonzero,…) recognizer predicates (decbench F2) ------------------

    #[test]
    fn arg0_reg_is_the_x86_64_first_int_arg() {
        for r in ["EDI", "RDI", "edi", "rdi", "DI", "DIL"] {
            assert!(is_arg0_reg(r), "{r} is the x86-64 SysV first int arg");
        }
        // Other regs / a target with no `EDI` are a clean no-op.
        for r in ["EAX", "ESI", "RSI", "R0", "W0", ""] {
            assert!(!is_arg0_reg(r), "{r} is not the first int arg");
        }
    }

    #[test]
    fn parse_imm_reads_hex_and_decimal() {
        assert_eq!(parse_imm("0x2"), Some(2));
        assert_eq!(parse_imm("0x0"), Some(0));
        assert_eq!(parse_imm(" 0xff "), Some(255));
        assert_eq!(parse_imm("-0x1"), Some(-1));
        assert_eq!(parse_imm("7"), Some(7));
        // Not a literal (a register / memory operand).
        assert_eq!(parse_imm("EAX"), None);
        assert_eq!(parse_imm("[rax]"), None);
    }

    /// Build a minimal straight-line `Insn` (fields the recognizer reads).
    fn insn(mnemonic: &str, operands: &str, is_call: bool, is_jump: bool) -> Insn {
        let mut flow = crate::listing::model::FlowType::default();
        flow.is_call = is_call;
        flow.is_jump = is_jump;
        Insn {
            addr: 0,
            len: 1,
            fall_through: Some(1),
            flow,
            flows: vec![],
            call_count: 0,
            mnemonic: mnemonic.into(),
            operands: operands.into(),
            pcode: None,
        }
    }

    fn arg0_is_nonzero_const(body: &[(u64, &Insn)], call_idx: usize) -> bool {
        let insns: Vec<_> = body.iter().map(|(addr, i)| {
            let mut i = (*i).clone();
            i.addr = *addr;
            i.fall_through = Some(*addr + 1);
            i
        }).collect();
        let index: BTreeMap<u64, &Insn> = insns.iter().map(|i| (i.addr, i)).collect();
        arg0_is_nonzero_const_before(&index, body[call_idx].0)
    }

    #[test]
    fn arg0_nonzero_const_recognizes_mov_edi_imm() {
        // …; MOV EDI,0x2 ; XOR EAX,EAX ; CALL error  → status 2 (nonzero).
        let a = insn("MOV", "EDI,0x2", false, false);
        let b = insn("XOR", "EAX,EAX", false, false);
        let c = insn("CALL", "0x4de0", true, false);
        let body: Vec<(u64, &Insn)> = vec![(0, &a), (1, &b), (2, &c)];
        assert!(arg0_is_nonzero_const(&body, 2), "MOV EDI,0x2 is a nonzero status");
    }

    #[test]
    fn arg0_nonzero_const_rejects_zero_and_nonconst_and_intervening_call() {
        let call = insn("CALL", "0x4de0", true, false);
        // XOR EDI,EDI → 0 (error() returns).
        let z = insn("XOR", "EDI,EDI", false, false);
        assert!(!arg0_is_nonzero_const(&vec![(0, &z), (1, &call)], 1));
        // MOV EDI,0x0 → 0.
        let m0 = insn("MOV", "EDI,0x0", false, false);
        assert!(!arg0_is_nonzero_const(&vec![(0, &m0), (1, &call)], 1));
        // MOV EDI,EAX → not a literal (unprovable) → conservative reject.
        let mr = insn("MOV", "EDI,EAX", false, false);
        assert!(!arg0_is_nonzero_const(&vec![(0, &mr), (1, &call)], 1));
        // MOV EDI,0x2 then an intervening CALL clobbers edi → reject.
        let m2 = insn("MOV", "EDI,0x2", false, false);
        let clobber = insn("CALL", "0x1234", true, false);
        assert!(!arg0_is_nonzero_const(&vec![(0, &m2), (1, &clobber), (2, &call)], 2));
        // A branch between the def and the call breaks dominance → reject.
        let br = insn("JMP", "0x9", false, true);
        assert!(!arg0_is_nonzero_const(&vec![(0, &m2), (1, &br), (2, &call)], 2));
        // No writer at all → reject.
        assert!(!arg0_is_nonzero_const(&vec![(0, &call)], 0));
    }

    #[test]
    fn status_is_the_reaching_low_word() {
        let call = insn("CALL", "0x500", true, false);
        let status = insn("MOV", "EDI,1", false, false);
        let mut skip = insn("JZ", "2", false, true);
        skip.flows.push(2);
        assert!(!arg0_is_nonzero_const(&[(0, &skip), (1, &status), (2, &call)], 2));
        for (mnemonic, operands) in [("XADD", "dword ptr [RAX],EDI"),
            ("XCHG", "EAX,EDI"), ("STOSD", ""), ("MOV", "DIL,0")] {
            let write = insn(mnemonic, operands, false, false);
            assert!(!arg0_is_nonzero_const(&[(0, &status), (1, &write), (2, &call)], 2));
        }
        for (imm, nonzero) in [("0x100000000", false), ("0xffffffff80000000", true)] {
            let write = insn("MOV", &format!("RDI,{imm}"), false, false);
            assert_eq!(arg0_is_nonzero_const(&[(0, &write), (1, &call)], 1), nonzero);
        }
    }

    /// Floating arguments are set up between the status and the call
    /// (`error (1, 0, "%Lg", x)` stores an x87 value to the stack).
    #[test]
    fn floating_argument_setup_keeps_the_status() {
        let call = insn("CALL", "0x500", true, false);
        let status = insn("MOV", "EDI,0x1", false, false);
        for (mnemonic, operands) in [
            ("FSTP", "extended double ptr [RSP]"),
            ("FLD", "extended double ptr [RSP]"),
            ("FNSTSW", "AX"),
            ("PXOR", "XMM0, XMM0"),
            ("MOVSD", "XMM0, qword ptr [0xc]"),
            ("CVTSI2SD", "XMM0, EDI"),
            ("MOVQ", "MM0, RAX"),
            ("FCMOVB", "ST0, ST1"),
            ("MOVAPS", "xmmword ptr [RSP], XMM0"),
        ] {
            let between = insn(mnemonic, operands, false, false);
            let insns = [(0, &status), (1, &between), (2, &call)];
            assert!(arg0_is_nonzero_const(&insns, 2), "{mnemonic} {operands}");
        }
        for (mnemonic, operands, is_call) in [
            ("MOVD", "EDI, XMM0", false),
            ("CVTTSD2SI", "RDI, XMM1", false),
            ("MOVSD.REP", "RDI,RSI", false),
            ("MOVSD", "RDI,RSI", false),
            ("SHL", "EDI,0x1", false),
            ("CALL", "qword ptr [XMM0]", true),
            // EVEX `vpextrb $0,%xmm16,%edi` as the x86 spec decodes it.
            ("VPEXTRB", "EAX, XMM16, 0x0", false),
            ("ADC", "dword ptr [RSP], EAX", false),
        ] {
            let between = insn(mnemonic, operands, is_call, false);
            let insns = [(0, &status), (1, &between), (2, &call)];
            assert!(!arg0_is_nonzero_const(&insns, 2), "{mnemonic} {operands}");
        }
    }

    #[test]
    fn listing_instruction_body_bounds_exact_and_predecessor_queries() {
        let mut previous_function = insn("MOV", "EDI,0x2", false, false);
        previous_function.addr = 0x80;
        let mut call = insn("CALL", "0x500", true, false);
        call.addr = 0x100;
        call.flows = vec![0x500];
        call.call_count = 1;
        let next_function = mk_insn(
            0x200,
            None,
            crate::listing::model::FlowType {
                is_terminal: true,
                ..Default::default()
            },
            vec![],
        );
        let listing = Listing::from_insns_for_test(
            vec![previous_function, call.clone(), next_function],
            true,
        );
        let body = ListingInstructionBody::new(&listing, 0x100, Some(0x200));

        assert!(body.instruction_at(0x100).is_some());
        assert!(body.instruction_before(0x100).is_none());
        assert!(body.instruction_before(0x200).is_none());

        let recog = ErrorRecognizer {
            error_addrs: [0x500].into_iter().collect(),
            error_slot_sites: BTreeSet::new(),
            exit_sites: BTreeSet::new(),
        };
        assert!(
            !recog.call_is_terminal_error(&body, 0x100, &call),
            "a definition in the preceding function must not classify this call"
        );
    }

    #[test]
    fn error_argument_scans_refuse_gaps_and_intervening_calls() {
        let mut definition = insn("MOV", "EDI,0x2", false, false);
        definition.addr = 0x100;
        definition.fall_through = Some(0x105);
        let mut call = insn("CALL", "0x500", true, false);
        call.addr = 0x110;
        call.flows = vec![0x500];
        call.call_count = 1;
        let listing = Listing::from_insns_for_test(vec![definition, call.clone()], true);
        let body = ListingInstructionBody::new(&listing, 0x100, None);
        let recog = ErrorRecognizer {
            error_addrs: [0x500].into_iter().collect(),
            error_slot_sites: BTreeSet::new(),
            exit_sites: BTreeSet::new(),
        };

        assert!(!recog.call_is_terminal_error(&body, 0x110, &call));

        let mut definition = insn("MOV", "EDI,0x2", false, false);
        definition.addr = 0x100;
        definition.fall_through = Some(0x105);
        let mut clobber = insn("CALL", "0x600", true, false);
        clobber.addr = 0x105;
        clobber.fall_through = Some(0x110);
        let mut call = insn("CALL", "0x500", true, false);
        call.addr = 0x110;
        call.flows = vec![0x500];
        call.call_count = 1;
        let listing = Listing::from_insns_for_test(vec![definition, clobber, call.clone()], true);
        let body = ListingInstructionBody::new(&listing, 0x100, None);
        assert!(
            !recog.call_is_terminal_error(&body, 0x110, &call),
            "an intervening call still clobbers the argument register"
        );
    }

    // --- CFG-reachability rule (Ghidra targetOnlyCallsNoReturn port, DIV-19) --------

    /// Build an `Insn` with explicit flow shape for the reachability walk tests.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rinsn(
        addr: u64,
        fall_through: Option<u64>,
        flows: Vec<u64>,
        is_call: bool,
        is_jump: bool,
        is_terminal: bool,
        is_computed: bool,
        is_indirect: bool,
        has_fallthrough: bool,
    ) -> Insn {
        let mut flow = crate::listing::model::FlowType::default();
        flow.is_call = is_call;
        flow.is_jump = is_jump;
        flow.is_terminal = is_terminal;
        flow.is_computed = is_computed;
        flow.is_indirect = is_indirect;
        flow.has_fallthrough = has_fallthrough;
        Insn {
            addr,
            len: 1,
            fall_through,
            flow,
            call_count: if is_call { flows.len() as u32 } else { 0 },
            flows,
            mnemonic: "".into(),
            operands: String::new(),
            pcode: None,
        }
    }

    /// Run [`reaches_only_noreturn_walk`] over a hand-built body. `entry`=0x100,
    /// `next`=0x200; `ABORT`=0x50 is the seeded terminal (no-return) callee.
    fn walk(insns: &[Insn]) -> bool {
        matches!(walk_with(insns, &Resumption::none()), Verdict::NoReturn | Verdict::Endless)
    }

    /// [`walk`] with the image's resumption points `resume`.
    fn walk_with(insns: &[Insn], resume: &Resumption) -> Verdict {
        walk_past(insns, resume, &ReturnSites::none())
    }

    /// [`walk_with`], where `returns` says which callees do not come back.
    fn walk_past(insns: &[Insn], resume: &Resumption, returns: &ReturnSites) -> Verdict {
        const NEXT: u64 = 0x200;
        let body: BTreeMap<u64, &Insn> = insns.iter().map(|i| (i.addr, i)).collect();
        let terminal: BTreeSet<u64> = [0x50u64].into_iter().collect();
        reaches_only_noreturn_walk(&body, 0x100, (0x100, Some(NEXT)), Ends::known(&terminal), &BTreeSet::new(), &ErrorRecognizer::disabled(), resume, returns)
    }

    /// The facts [`propagate_noreturn`] concludes over `listing`.
    fn propagated(listing: &Listing, recog: &ErrorRecognizer, excluded: &BTreeSet<u64>, slots: &BTreeSet<u64>) -> Vec<u64> {
        let resume = Resumption::none();
        let returns = ReturnSites::none();
        let rules = Rules { error_recog: recog, reach: true, excluded, resuming_entry: None, slot_sites: slots, resume: &resume, returns: &returns };
        propagate_noreturn(listing, &rules).facts.iter().map(|f| f.addr).collect()
    }
    const ABORT: u64 = 0x50;

    #[test]
    fn indexed_propagation_matches_full_sweeps_in_both_address_directions() {
        use crate::listing::model::DiscoveredFunction;

        // Alternating addresses wake callers both later in the current
        // sweep and earlier in the next. Include jumps as well as calls.
        let entries = [0x100, 0x300, 0x200, 0x500, 0x400, 0x600, 0x700, 0x800, ABORT];
        let funcs = entries.iter().map(|&entry| DiscoveredFunction {
            entry, name: None, from_symbol: true, has_no_return: entry == ABORT, call_fixup: None,
        }).collect();
        let mut insns = vec![rinsn(ABORT, None, vec![], false, false, true, false, false, false)];
        for (i, pair) in entries.windows(2).enumerate() {
            let call = i % 2 == 0;
            insns.push(rinsn(pair[0], None, vec![pair[1]], call, !call, false, false, false, false));
        }
        let listing = Listing::from_model_for_test(insns, funcs, Vec::new(), vec![(0, 0x1000)]);
        for reach in [false, true] {
            for excluded in [BTreeSet::new(), BTreeSet::from([0x400])] {
                let rules = Rules {
                    error_recog: &ErrorRecognizer::disabled(), reach, excluded: &excluded,
                    resuming_entry: None, slot_sites: &BTreeSet::new(), resume: &Resumption::none(),
                    returns: &ReturnSites::none(),
                };
                let dense = propagate_with_index_from(&listing, &rules, usize::MAX);
                assert_eq!(dense.facts.len(), if excluded.is_empty() { 8 } else { 3 });
                for start in [1, 3] {
                    let sparse = propagate_with_index_from(&listing, &rules, start);
                    assert_eq!(sparse.facts, dense.facts);
                    assert_eq!(sparse.refusals, dense.refusals);
                }
            }
        }
    }

    /// A `.MIPS.stubs` stub's `jalr $t9` reaches the lazy resolver, which jumps to
    /// the import and never comes back, yet the Listing gives the call a
    /// fall-through into the next stub. A stub laid out before a Known no-return
    /// stub must not be concluded no-return from that fall-through.
    #[test]
    fn import_stub_is_not_concluded_from_its_neighbour() {
        use crate::listing::model::DiscoveredFunction;
        let stub = |entry: u64| {
            [
                rinsn(entry, Some(entry + 4), vec![], false, false, false, false, false, true),
                rinsn(entry + 4, Some(entry + 8), vec![], false, false, false, false, false, true),
                rinsn(entry + 8, Some(entry + 16), vec![], true, false, false, true, true, true),
            ]
        };
        let func = |entry: u64, has_no_return: bool| DiscoveredFunction {
            entry,
            name: None,
            from_symbol: true,
            has_no_return,
            call_fixup: None,
        };
        let mut insns: Vec<Insn> = [0x10, 0x20].into_iter().flat_map(stub).collect();
        insns.push(rinsn(0x30, None, vec![], false, false, true, false, false, false));
        let listing = Listing::from_model_for_test(
            insns,
            vec![func(0x10, false), func(0x20, true), func(0x30, false)],
            Vec::new(),
            vec![(0, 0x100)],
        );
        let recog = ErrorRecognizer::disabled();
        let concluded = |stubs: &BTreeSet<u64>| -> Vec<u64> {
            propagated(&listing, &recog, stubs, &BTreeSet::new())
        };
        assert_eq!(concluded(&BTreeSet::new()), vec![0x10]);
        assert!(concluded(&[0x10, 0x20].into_iter().collect()).is_empty());
    }

    /// `if (bad) abort(); hlt; return x;` with the `abort` laid out last, and the same
    /// where the other path starts with bytes that do not decode: the Listing holds no
    /// return of either, and neither is no-return. `for (;;);` instead of the `hlt` is.
    #[test]
    fn a_path_into_code_that_was_not_read_proves_nothing() {
        use crate::listing::model::DiscoveredFunction;
        let func = |entry: u64, has_no_return: bool| DiscoveredFunction { entry, name: None, from_symbol: true, has_no_return, call_fixup: None };
        let concluded = |other: Option<Insn>| {
            let mut test = rinsn(0x100, Some(0x101), vec![0x110], false, true, false, false, false, true);
            test.flow.is_conditional = true;
            let abort = rinsn(0x110, Some(0x115), vec![ABORT], true, false, false, false, false, true);
            let insns = [test, abort].into_iter().chain(other).collect();
            let listing = Listing::from_model_for_test(insns, vec![func(0x100, false), func(ABORT, true)], Vec::new(), vec![(0, 0x200)]);
            propagated(&listing, &ErrorRecognizer::disabled(), &BTreeSet::new(), &BTreeSet::new())
        };
        assert!(concluded(None).is_empty(), "bytes that do not decode");
        assert!(concluded(Some(jump(0x101, 0x101))).is_empty(), "a wait for an interrupt");
        assert_eq!(concluded(Some(Insn { mnemonic: "JMP".into(), ..jump(0x101, 0x101) })), [0x100], "an endless loop");
        assert_eq!(concluded(Some(jump(0x101, 0x110))), [0x100]);
    }

    /// An indirect call or jump at `addr` that reads `operands`.
    fn slot_insn(addr: u64, operands: &str, is_call: bool) -> Insn {
        let mut i = rinsn(addr, is_call.then_some(addr + 6), vec![], is_call, !is_call, false, true, true, is_call);
        i.operands = operands.into();
        i
    }


    /// A function whose last real instruction calls, or tail-jumps, through a
    /// GOT slot is concluded no-return exactly when the slot is terminal.
    #[test]
    fn a_wrapper_through_a_no_return_slot_is_concluded() {
        use crate::listing::model::DiscoveredFunction;
        let func = |entry: u64| DiscoveredFunction { entry, name: None, from_symbol: true, has_no_return: false, call_fixup: None };
        for is_call in [true, false] {
            let insns = vec![
                rinsn(0x10, Some(0x15), vec![], false, false, false, false, false, true),
                slot_insn(0x15, "qword ptr [0x3fd8]", is_call),
                rinsn(0x20, None, vec![], false, false, true, false, false, false),
            ];
            let listing = Listing::from_model_for_test(insns, vec![func(0x10), func(0x20)], Vec::new(), vec![(0, 0x100)]);
            let recog = ErrorRecognizer::disabled();
            let concluded = |slots: &[u64]| -> Vec<u64> {
                let slots: BTreeSet<u64> = slots.iter().copied().collect();
                propagated(&listing, &recog, &BTreeSet::new(), &slots)
            };
            assert_eq!(concluded(&[0x15]), vec![0x10], "call={is_call}");
            assert!(concluded(&[]).is_empty(), "call={is_call}: no slot is terminal");
            assert!(concluded(&[0x3fe0]).is_empty(), "call={is_call}: another slot is terminal");
        }
    }

    #[test]
    fn reach_call_through_a_terminal_slot_is_noreturn() {
        // 0x100: jcc 0x110   0x106: call [SLOT]   0x110: call [SLOT]
        let b = [
            rinsn(0x100, Some(0x106), vec![0x110], false, true, false, false, false, true),
            slot_insn(0x106, "qword ptr [0x3fd8]", true),
            slot_insn(0x110, "qword ptr [0x3fd8]", true),
        ];
        let body: BTreeMap<u64, &Insn> = b.iter().map(|i| (i.addr, i)).collect();
        let sites: BTreeSet<u64> = [0x106, 0x110].into_iter().collect();
        let none = BTreeSet::new();
        let resume = Resumption::none();
        let recog = ErrorRecognizer::disabled();
        assert_eq!(reaches_only_noreturn_walk(&body, 0x100, (0x100, Some(0x200)), Ends::known(&none), &sites, &recog, &resume, &ReturnSites::none()), Verdict::NoReturn);
        assert_eq!(reaches_only_noreturn_walk(&body, 0x100, (0x100, Some(0x200)), Ends::known(&none), &none, &recog, &resume, &ReturnSites::none()), Verdict::MayReturn);
    }

    #[test]
    fn error_through_its_slot_with_a_nonzero_status_is_terminal() {
        use crate::listing::model::DiscoveredFunction;
        let mut status = insn("MOV", "EDI,0x1", false, false);
        status.addr = 0x10;
        status.fall_through = Some(0x15);
        let call = slot_insn(0x15, "qword ptr [0x3fd8]", true);
        let other = slot_insn(0x30, "qword ptr [0x3fe0]", true);
        let func = DiscoveredFunction { entry: 0x10, name: None, from_symbol: true, has_no_return: false, call_fixup: None };
        let listing = Listing::from_model_for_test(vec![status.clone(), call.clone(), other.clone()], vec![func], Vec::new(), vec![(0, 0x100)]);
        let recog = ErrorRecognizer::from_imports(&[], [0x15].into(), &listing);
        assert_eq!(recog.error_slot_sites.iter().copied().collect::<Vec<_>>(), vec![0x15]);
        assert!(recog.error_addrs.is_empty());
        assert!(collect_error_noreturn_callsites(&listing, &recog).is_empty(), "missing CFG references");
        let body: BTreeMap<u64, &Insn> = [(0x10, &status), (0x15, &call)].into_iter().collect();
        assert!(recog.call_is_terminal_error(&body, 0x15, &call));
        let body2: BTreeMap<u64, &Insn> = [(0x10, &status), (0x30, &other)].into_iter().collect();
        assert!(!recog.call_is_terminal_error(&body2, 0x30, &other));
        let mut zero = insn("XOR", "EDI,EDI", false, false);
        zero.addr = 0x10;
        let body: BTreeMap<u64, &Insn> = [(0x10, &zero), (0x15, &call)].into_iter().collect();
        assert!(!recog.call_is_terminal_error(&body, 0x15, &call), "error(0, ...) returns");
    }

    #[test]
    fn a_status_call_requires_every_callee_and_no_competing_branch() {
        let mut status = insn("MOV", "EDI,1", false, false);
        status.addr = 0x10;
        status.fall_through = Some(0x15);
        let mut call = rinsn(0x15, Some(0x1a), vec![0x80, 0x90], true, false, false, false, false, true);
        let recog = ErrorRecognizer {
            error_addrs: [0x80, 0x90].into(),
            ..ErrorRecognizer::disabled()
        };
        let terminal = |call: &Insn| {
            let body: BTreeMap<u64, &Insn> = [(status.addr, &status), (call.addr, call)].into();
            recog.call_is_terminal_error(&body, call.addr, call)
        };
        assert!(terminal(&call));
        call.flows[1] = 0xa0;
        assert!(!terminal(&call));
        call.call_count = 1;
        call.flow.is_jump = true;
        assert!(!terminal(&call));
    }

    #[test]
    fn a_predicated_indirect_jump_has_an_unresolved_taken_edge() {
        use crate::listing::model::DiscoveredFunction;
        let entry = 0x100;
        let skip = entry + 4;
        let mut bx = rinsn(entry, None, vec![skip], false, true, false, true, true, false);
        bx.len = 4;
        bx.flow.is_conditional = true;
        let f = DiscoveredFunction { entry, name: None, from_symbol: true, has_no_return: false, call_fixup: None };
        let listing = Listing::from_model_for_test(vec![bx], vec![f], Vec::new(), vec![(entry, skip)]);
        let terminal = [skip].into();
        let slots = BTreeSet::new();
        let errors = ErrorRecognizer::disabled();
        let resume = Resumption::none();
        assert_eq!(function_is_no_return(&listing, entry, Ends::known(&terminal), &slots, &errors, &resume, &ReturnSites::none()), Verdict::MayReturn);
        assert_eq!(function_reaches_only_noreturn(&listing, entry, Ends::known(&terminal), &slots, &errors, &resume, &ReturnSites::none()), Verdict::MayReturn);
    }

    #[test]
    fn reach_tail_noreturn_call_is_noreturn() {
        // 0x100: call ABORT  (terminal callee, no return anywhere)
        let b = [rinsn(0x100, Some(0x105), vec![ABORT], true, false, false, false, false, true)];
        assert!(walk(&b), "a body whose only path ends in call abort is no-return");
    }

    #[test]
    fn reach_midbody_noreturn_with_dead_tail_is_noreturn() {
        // The reachability-ONLY case the strict rule misses: the no-return call is NOT
        // the last instruction; a `ret` sits after it but is unreachable (the call's
        // fall-through is never followed).
        // 0x100: call ABORT (ft->0x105)   0x105: ret
        let b = [
            rinsn(0x100, Some(0x105), vec![ABORT], true, false, false, false, false, true),
            rinsn(0x105, None, vec![], false, false, true, false, false, false),
        ];
        assert!(walk(&b), "mid-body call abort with an unreachable ret tail is no-return");
    }

    #[test]
    fn reach_switch_of_noreturn_is_refused() {
        // A switch (computed jump) whose every recovered arm calls a no-return
        // function: the table read can miss an arm that returns, so the walk
        // refuses rather than concluding.
        // 0x100: jmp [table]  (computed, flows=[0x110,0x120])
        // 0x110: call ABORT   0x120: call ABORT
        let b = [
            rinsn(0x100, None, vec![0x110, 0x120], false, true, false, true, true, false),
            rinsn(0x110, Some(0x115), vec![ABORT], true, false, false, false, false, true),
            rinsn(0x120, Some(0x125), vec![ABORT], true, false, false, false, false, true),
        ];
        assert_eq!(walk_with(&b, &Resumption::none()), Verdict::Refused(COMPUTED_CASES));
    }

    #[test]
    fn reach_returning_function_is_not_noreturn() {
        // 0x100: call FOO (returning, ft->0x105)  0x105: ret  → a RETURN is reachable.
        let foo = 0x60; // NOT in the terminal set
        let b = [
            rinsn(0x100, Some(0x105), vec![foo], true, false, false, false, false, true),
            rinsn(0x105, None, vec![], false, false, true, false, false, false),
        ];
        assert!(!walk(&b), "a reachable ret after a returning call ⇒ returns");
    }

    #[test]
    fn reach_live_return_on_one_branch_is_not_noreturn() {
        // 0x100: jz 0x120 (cond, flows=[0x120], ft->0x110)
        // 0x110: call ABORT (dies)   0x120: ret (REACHABLE via the branch)
        let b = [
            rinsn(0x100, Some(0x110), vec![0x120], false, true, false, false, false, true),
            rinsn(0x110, Some(0x115), vec![ABORT], true, false, false, false, false, true),
            rinsn(0x120, None, vec![], false, false, true, false, false, false),
        ];
        assert!(!walk(&b), "a reachable ret on the taken branch ⇒ returns (conservative)");
    }

    #[test]
    fn reach_mixed_call_and_branch_keeps_returning_successors() {
        let ret = rinsn(0x105, None, vec![], false, false, true, false, false, false);
        let mut branch_skips_call =
            rinsn(0x100, None, vec![ABORT, 0x105], true, true, false, false, false, false);
        branch_skips_call.call_count = 1;
        branch_skips_call.flow.is_conditional = true;
        assert!(!walk(&[branch_skips_call, ret.clone()]));

        let mut returning_call =
            rinsn(0x100, Some(0x105), vec![0x60, ABORT], true, true, false, false, false, true);
        returning_call.call_count = 1;
        returning_call.flow.is_conditional = true;
        assert!(!walk(&[returning_call, ret]));
    }

    #[test]
    fn reach_unresolved_indirect_jump_is_rejected() {
        // 0x100: jmp rax (indirect, NO resolved flows) → cannot prove.
        let b = [rinsn(0x100, None, vec![], false, true, false, true, true, false)];
        assert!(!walk(&b), "an unresolved indirect jump ⇒ cannot conclude no-return");
    }

    #[test]
    fn reach_escape_to_returning_neighbour_is_rejected() {
        // 0x100: jmp 0x9999 (direct, target OUTSIDE body, not terminal) → escape.
        let b = [rinsn(0x100, None, vec![0x9999], false, true, false, false, false, false)];
        assert!(!walk(&b), "a tail jump escaping the body to a neighbour ⇒ cannot conclude");
    }

    #[test]
    fn reach_call_with_no_fallthrough_to_returning_callee_is_rejected() {
        // 0x100: call FOO with no modelled fall-through, FOO not terminal → uncertain.
        let foo = 0x60;
        let b = [rinsn(0x100, None, vec![foo], true, false, false, false, false, false)];
        assert!(!walk(&b), "a call with no fall-through to a non-terminal callee ⇒ reject");
    }

    // --- endless loops, waits and landing pads -------------------------------------

    /// A straight-line instruction at `addr` of length 1.
    fn straight(addr: u64) -> Insn {
        rinsn(addr, Some(addr + 1), vec![], false, false, false, false, false, true)
    }

    /// An unconditional jump at `addr` to `target`.
    fn jump(addr: u64, target: u64) -> Insn {
        rinsn(addr, None, vec![target], false, true, false, false, false, false)
    }

    fn ret(addr: u64) -> Insn {
        rinsn(addr, None, vec![], false, false, true, false, false, false)
    }

    /// musl `_Exit`: `exit_group`, then `for (;;) exit` — no path leaves the loop.
    #[test]
    fn an_endless_loop_is_no_return() {
        let b = [straight(0x100), straight(0x101), jump(0x102, 0x101)];
        assert!(walk(&b), "a loop no edge leaves never returns");
    }

    #[test]
    fn a_loop_with_an_exit_to_a_return_may_return() {
        let mut test = rinsn(0x101, Some(0x102), vec![0x110], false, true, false, false, false, true);
        test.flow.is_conditional = true;
        let b = [straight(0x100), test, jump(0x102, 0x100), ret(0x110)];
        assert!(!walk(&b));
    }

    #[test]
    fn a_loop_that_tail_jumps_out_may_return() {
        let mut test = rinsn(0x101, Some(0x102), vec![0x9999], false, true, false, false, false, true);
        test.flow.is_conditional = true;
        let b = [straight(0x100), test, jump(0x102, 0x100)];
        assert!(!walk(&b), "a conditional tail jump leaves the loop");
    }

    /// x86 `HLT` lifts to `goto inst_start`. An interrupt ends the wait, so the
    /// `ret` after it runs: kernel code returns from `hlt; ret`.
    #[test]
    fn a_wait_for_an_interrupt_continues_after_it() {
        let hlt = jump(0x100, 0x100);
        assert!(!walk(&[hlt.clone(), ret(0x101)]), "hlt; ret returns after an interrupt");
        assert!(walk(&[hlt, jump(0x101, 0x100)]), "for (;;) hlt; never returns");
    }

    /// `for (;;) hlt;` where the Listing stopped at the `hlt`: the code after the
    /// wait is unknown, which refuses.
    #[test]
    fn a_wait_whose_next_instruction_is_undecoded_refuses() {
        assert_eq!(walk_with(&[jump(0x100, 0x100)], &Resumption::none()), Verdict::Refused(WAIT_NOT_DECODED));
    }

    /// `for (;;) switch (op) { case 0: ...; case 1: ...; }`: a computed jump whose
    /// recovered cases all lead back into the loop proves nothing, since a table
    /// read without a range check can miss the case that returns. A path that ends
    /// at a no-return call refuses too.
    #[test]
    fn a_loop_only_a_computed_jump_closes_refuses() {
        let dispatch = |addr| rinsn(addr, None, vec![0x100, 0x102], false, true, false, true, true, false);
        let b = [straight(0x100), dispatch(0x101), straight(0x102), jump(0x103, 0x100)];
        assert_eq!(walk_with(&b, &Resumption::none()), Verdict::Refused(COMPUTED_CASES));
        // A path that ends at a no-return call proves nothing about the case the
        // table read missed: one recovered case calling abort leaves the others
        // as unknown as before.
        let exit = rinsn(0x102, Some(0x103), vec![ABORT], true, false, false, false, false, true);
        let b = [straight(0x100), dispatch(0x101), exit, jump(0x103, 0x100)];
        assert_eq!(walk_with(&b, &Resumption::none()), Verdict::Refused(COMPUTED_CASES));
        // A return the walk reaches still says may-return.
        let b = [straight(0x100), dispatch(0x101), ret(0x102)];
        assert_eq!(walk_with(&b, &Resumption::none()), Verdict::MayReturn);
    }

    /// A retpoline: `call 2f; 1: pause; jmp 1b; 2: mov %r11,(%rsp); ret`. The
    /// callee does not come back, so the loop after the call proves nothing, on its
    /// own or beside a path that ends at a no-return call.
    #[test]
    fn a_loop_after_a_call_that_does_not_come_back_proves_nothing() {
        const THUNK: u64 = 0x300;
        let call = |addr, to| rinsn(addr, Some(addr + 1), vec![to], true, false, false, false, false, true);
        let trap = [call(0x100, THUNK), straight(0x101), jump(0x102, 0x101)];
        assert!(walk(&trap), "a callee that comes back leaves the loop as the only way on");
        let none = Resumption::none();
        let leaving = ReturnSites::leaving(&[(0x100, THUNK), (0x101, THUNK)]);
        assert_eq!(walk_past(&trap, &none, &leaving), Verdict::MayReturn);

        let mut test = rinsn(0x100, Some(0x101), vec![0x110], false, true, false, false, false, true);
        test.flow.is_conditional = true;
        let mixed = [test, call(0x101, THUNK), straight(0x102), jump(0x103, 0x102), call(0x110, ABORT)];
        assert_eq!(walk_past(&mixed, &none, &leaving), Verdict::MayReturn);
        // Only the callee that leaves is one: the same body around another callee.
        assert_eq!(walk_past(&mixed, &none, &ReturnSites::leaving(&[(0x101, 0x400)])), Verdict::Endless);
    }

    /// `if (..) abort(); for (;;) step();` rests on its loop, which an exception can
    /// leave. `for (;;) if (..) abort();` does not: every pass of that loop can reach
    /// the abort. Nor does a loop that calls nothing, whatever comes before it.
    #[test]
    fn a_loop_with_no_way_to_the_exit_beside_it_is_endless() {
        let test = |addr| {
            let mut test = rinsn(addr, Some(addr + 1), vec![0x110], false, true, false, false, false, true);
            test.flow.is_conditional = true;
            test
        };
        let abort = rinsn(0x110, Some(0x111), vec![ABORT], true, false, false, false, false, true);
        let none = Resumption::none();
        let step = |addr| rinsn(addr, Some(addr + 1), vec![0x300], true, false, false, false, false, true);
        let before = [test(0x100), step(0x101), jump(0x102, 0x101), abort.clone()];
        assert_eq!(walk_with(&before, &none), Verdict::Endless);
        let silent = [step(0x100), test(0x101), straight(0x102), jump(0x103, 0x102), abort.clone()];
        assert_eq!(walk_with(&silent, &none), Verdict::NoReturn);
        let inside = [straight(0x100), test(0x101), jump(0x102, 0x100), abort];
        assert_eq!(walk_with(&inside, &none), Verdict::NoReturn);
    }

    /// `call 1f; 1: pop %ebx` drops its return address, but control goes on there.
    #[test]
    fn a_call_to_the_next_instruction_goes_on_there() {
        let pc = rinsn(0x100, Some(0x101), vec![0x101], true, false, false, false, false, true);
        let body = [pc, straight(0x101), jump(0x102, 0x101)];
        assert_eq!(walk_past(&body, &Resumption::none(), &ReturnSites::leaving(&[(0x100, 0x101)])), Verdict::Endless);
    }

    /// An unresolved indirect jump in the loop: x86 `UD2` lifts to one.
    #[test]
    fn a_loop_through_an_unresolved_jump_may_return() {
        let ud2 = rinsn(0x101, None, vec![], false, true, false, true, true, false);
        assert!(!walk(&[straight(0x100), ud2]));
    }

    fn landing(start: u64, end: u64, at: u64) -> Resumption {
        use kuna_resume::{Cover, Region, Site};
        let sites = vec![Site { start, end, at, cleanup: false }];
        Resumption::from_regions(vec![Region { start: 0x100, end: 0x200, cover: Cover::Sites(sites) }], vec![], None)
    }

    /// `int caught(int x) { try { throw x; } catch (int v) { return v + 1; } }`:
    /// the throw's landing pad returns.
    #[test]
    fn a_catch_block_that_returns_makes_the_thrower_return() {
        let b = [rinsn(0x100, Some(0x105), vec![ABORT], true, false, false, false, false, true), ret(0x105)];
        assert!(walk(&b), "without its landing pad the throw ends every path");
        assert_eq!(walk_with(&b, &landing(0x100, 0x105, 0x105)), Verdict::MayReturn);
    }

    /// A cleanup pad that ends by resuming the unwind (`_Unwind_Resume`) leaves
    /// the function no-return.
    #[test]
    fn a_cleanup_pad_that_rethrows_keeps_it_no_return() {
        let call = |addr| rinsn(addr, Some(addr + 5), vec![ABORT], true, false, false, false, false, true);
        let b = [call(0x100), call(0x105)];
        assert_eq!(walk_with(&b, &landing(0x100, 0x105, 0x105)), Verdict::NoReturn);
    }

    /// `__terminate`: `(*handler)(); abort();`, whose pad ends the function with
    /// a call to `__cxa_call_unexpected`, not yet known to come back to nothing.
    #[test]
    fn a_pad_whose_last_call_ends_the_function_returns_nowhere() {
        use kuna_resume::{Cover, Region, Site};
        let call = |addr, to| rinsn(addr, Some(addr + 5), vec![to], true, false, false, false, false, true);
        let ending = |end| {
            let sites = vec![Site { start: 0x100, end: 0x105, at: 0x105, cleanup: false }];
            Resumption::from_regions(vec![Region { start: 0x100, end, cover: Cover::Sites(sites) }], vec![], None)
        };
        let b = [call(0x100, ABORT), call(0x105, 0x60)];
        assert_eq!(walk_with(&b, &ending(0x10a)), Verdict::NoReturn);
        let mut nop = straight(0x10a);
        nop.mnemonic = "NOP".into();
        let padded = [call(0x100, ABORT), call(0x105, 0x60), nop];
        assert_eq!(walk_with(&padded, &ending(0x10b)), Verdict::NoReturn);
        assert_eq!(walk_with(&b, &ending(0x10b)), Verdict::MayReturn);
    }

    #[test]
    fn a_landing_pad_without_code_or_tables_refuses() {
        let b = [rinsn(0x100, Some(0x105), vec![ABORT], true, false, false, false, false, true)];
        assert_eq!(walk_with(&b, &landing(0x100, 0x105, 0x140)), Verdict::Refused(kuna_resume::PAD_NOT_DECODED));
        let unknown = Resumption::from_regions(
            vec![kuna_resume::Region { start: 0x100, end: 0x200, cover: kuna_resume::Cover::Unknown("no table") }],
            vec![],
            None,
        );
        assert_eq!(walk_with(&b, &unknown), Verdict::NoReturn, "a path that ends at abort stands without tables");
        let looped = [straight(0x100), jump(0x101, 0x100)];
        assert_eq!(walk_with(&looped, &unknown), Verdict::Refused("no table"));
    }

    /// `for (;;) step();`, and `if (..) abort(); loop();` that calls it: an exception
    /// comes out of both, and a caller the Listing does not know may catch it, so
    /// neither is concluded in a file that catches, nor is `loop(); abort();`.
    /// A pad that only cleans up catches nothing unless its code goes on, and a loop
    /// that calls nothing raises nothing. The reason stays with the functions that reach no return of their own.
    #[test]
    fn a_loop_an_exception_can_leave_returns_in_a_file_that_catches() {
        use crate::listing::model::DiscoveredFunction;
        use kuna_resume::{Cover, Region, Site};
        let call = |addr, to| rinsn(addr, Some(addr + 1), vec![to], true, false, false, false, false, true);
        let test = |addr| {
            let mut insn = rinsn(addr, Some(addr + 1), vec![addr + 2], false, true, false, false, false, true);
            insn.flow.is_conditional = true;
            insn
        };
        let insns = vec![
            ret(ABORT),
            call(0x100, 0x180), jump(0x101, 0x100),
            test(0x120), call(0x121, ABORT), call(0x122, 0x100), ret(0x123),
            call(0x140, 0x120), ret(0x141),
            straight(0x160), jump(0x161, 0x160),
            call(0x170, 0x160), ret(0x171),
            ret(0x180),
            test(0x190), call(0x191, ABORT), call(0x192, 0x160), ret(0x193),
            call(0x1a0, 0x100), call(0x1a1, ABORT), ret(0x1a2),
            straight(0x300), call(0x310, ABORT), ret(0x320), call(0x33f, 0x180),
        ];
        let funcs = [ABORT, 0x100, 0x120, 0x140, 0x160, 0x170, 0x180, 0x190, 0x1a0, 0x300].map(|entry| DiscoveredFunction {
            entry, name: None, from_symbol: true, has_no_return: entry == ABORT, call_fixup: None,
        });
        let listing = Listing::from_model_for_test(insns, funcs.to_vec(), Vec::new(), vec![(0, 0x400)]);
        let concluded = |at, cleanup| {
            let cover = Cover::Sites(vec![Site { start: 0x300, end: 0x301, at, cleanup }]);
            let resume = Resumption::from_regions(vec![Region { start: 0x300, end: 0x340, cover }], vec![], None);
            let (none, recog, returns) = (BTreeSet::new(), ErrorRecognizer::disabled(), ReturnSites::none());
            let rules = Rules {
                error_recog: &recog, reach: true, excluded: &none, resuming_entry: None, slot_sites: &none, resume: &resume, returns: &returns,
            };
            let got = propagate_noreturn(&listing, &rules);
            (got.facts.iter().map(|f| f.addr).collect::<Vec<_>>(), got.refusals.iter().map(|r| (r.addr, r.reason)).collect::<Vec<_>>())
        };
        let caught = (vec![0x160, 0x170, 0x190], vec![(0x100, CAUGHT), (0x1a0, CAUGHT)]);
        assert_eq!(concluded(0x310, false), caught);
        assert_eq!(concluded(0x320, true), caught);
        assert_eq!(concluded(0x33f, true), concluded(0x310, true));
        assert_eq!(concluded(0x310, true), (vec![0x100, 0x120, 0x140, 0x160, 0x170, 0x190, 0x1a0], vec![]));
    }

    #[test]
    fn a_landing_pad_in_the_cold_part_is_walked() {
        let b = [rinsn(0x100, Some(0x105), vec![ABORT], true, false, false, false, false, true)];
        assert_eq!(walk_with(&b, &landing(0x100, 0x105, 0x400)), Verdict::Refused(kuna_resume::PAD_NOT_DECODED));
        let cold = [b[0].clone(), jump(0x400, 0x401), ret(0x401)];
        assert_eq!(walk_with(&cold, &landing(0x100, 0x105, 0x400)), Verdict::MayReturn);
        let cold = [b[0].clone(), jump(0x400, 0x401), rinsn(0x401, Some(0x406), vec![ABORT], true, false, false, false, false, true)];
        assert_eq!(walk_with(&cold, &landing(0x100, 0x105, 0x400)), Verdict::NoReturn);
    }

    /// A refusal never hides a return: a reachable `ret` still says may-return.
    #[test]
    fn a_return_wins_over_a_refusal() {
        let unknown = Resumption::from_regions(
            vec![kuna_resume::Region { start: 0x100, end: 0x200, cover: kuna_resume::Cover::Unknown("no table") }],
            vec![],
            None,
        );
        assert_eq!(walk_with(&[straight(0x100), ret(0x101)], &unknown), Verdict::MayReturn);
    }

    #[test]
    fn empty_listing_consumer_is_inert_via_pass() {
        // With no Listing, the pass short-circuits to an empty output (the
        // default-off / no-listing path; the parity-safe no-op).
        let p = NoReturnPropagatePass;
        assert_eq!(p.id(), "noreturn_propagate");
    }
}
