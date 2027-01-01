//! **Outline calls**: print one call to the twin where a region repeats it.
//!
//! `--option outline twin` takes each region `outline report` finds
//! ([`kuna_outlinetwin`](super::kuna_outlinetwin)) and, when the region can be
//! proved to do what a call of the twin does, lifts one call of the twin in its
//! place. Every other region keeps its instructions and the function's header
//! says why. x86-64 only.
//!
//! # What is proved
//!
//! The matcher pairs each of the twin's instructions with one of the region's.
//! [`Proof`] runs the pairs together, from the twin's entry to its return, and
//! follows which register bytes of the two sides hold the same value
//! ([`Value`]). On every path:
//!
//! * a load, a store, a branch and a call must have equal operands on both
//!   sides, and a branch must lead both sides to the same pair, or to the
//!   twin's return and the region's one exit;
//! * the twin's incoming parameters take their value from wherever the region
//!   first reads it ([`Proof::guess`]): that register is the call's argument;
//! * a call in the pair reaches the same callee with equal argument registers,
//!   and leaves equal results and nothing else.
//!
//! An instruction of the caller the scheduler put inside the region is printed
//! before the call when nothing of the region above it affects it, else after
//! the call when nothing below it does ([`place`]). Each byte the caller reads
//! after the region must be the twin's result, a value from before the region
//! or a constant ([`Source`]); a second value the copy computes refuses it.
//!
//! # What is lifted
//!
//! The region's first instructions are served from a
//! [`PcodeOverlay`]: the caller's own instructions, copies into the argument
//! registers, `call twin`, copies of what the caller reads afterwards, and a
//! jump to the region's exit. The flow follower then never reaches the rest of
//! the region, and every later pass sees an ordinary call at an address of the
//! region. The call is locked to the prototype the twin is printed with: its
//! declared one, or the one its own decompile recovers.
//!
//! # What is checked afterwards
//!
//! The function is decompiled without the calls first, and that decompile
//! stands unless everything it shows outside the regions is the same in the one
//! with them ([`Shown`]): its parameters, its return type and the arguments of
//! every other call.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::kuna_pcodeoverlay::{OverlayInsn, OverlayOp, PcodeOverlay};
use kuna_sleigh::translate::UniqueLayout;

use super::kuna_outlinetwin::{self as twins, Body, Found, Inst};
use crate::architecture::Architecture;
use crate::fspec::{ParameterPieces, PrototypePieces};
use crate::funcdata::Funcdata;

mod effects;
mod frame;
mod proof;
mod shown;

use effects::{plain_jump, through_fixed_pointer, Bytes, Effect, Facts, Regs, REGISTER_LIMIT};
use proof::{register_name, Proof, Stop, Value, EXIT};
use shown::Shown;

/// Where a byte the caller reads after the region comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// Byte `.0` of the twin's result.
    Result(u64),
    /// The register byte as the region starts.
    Before(u64),
    /// The register byte as the caller's instruction `.0`, now before the call,
    /// left it.
    Own(u32, u64),
    Const(u8),
}

impl Source {
    fn follows(self, o: Source) -> bool {
        match (o, self) {
            (Source::Result(a), Source::Result(b)) | (Source::Before(a), Source::Before(b)) => b == a + 1,
            (Source::Own(f, a), Source::Own(g, b)) => f == g && b == a + 1,
            (Source::Const(_), Source::Const(_)) => true,
            _ => false,
        }
    }
    fn of(v: Value) -> Option<Source> {
        match v {
            Value::Before(x) => Some(Source::Before(x.into())),
            Value::Own(f, x) => Some(Source::Own(f, x.into())),
            Value::Const(c) => Some(Source::Const(c)),
            _ => None,
        }
    }
    /// The source `n` bytes below this one.
    fn back(self, n: u64) -> Option<Source> {
        match self {
            Source::Before(x) => x.checked_sub(n).map(Source::Before),
            Source::Own(f, x) => x.checked_sub(n).map(|x| Source::Own(f, x)),
            _ => None,
        }
    }
}

/// The prototype a call of the twin takes.
struct Prototype {
    /// What locks the call; `None` where the twin's symbol declares it.
    pieces: Option<PrototypePieces>,
    /// The parameters' registers, in order: offset and size.
    inputs: Vec<(u64, u64)>,
    output: Option<(u64, u64)>,
    /// The twin's own decompile.
    shown: Shown,
}

/// The function that holds the regions, as it is printed without the calls.
struct Plain {
    takes: Bytes,
    returns: Bytes,
    /// Its result, where nothing declares it: a value a call merely leaves in
    /// its register is not seen returned.
    output: Option<ParameterPieces>,
    shown: Shown,
}

/// One region that became a call.
struct Site {
    insns: Vec<(u64, OverlayInsn)>,
    call: u64,
    pieces: Option<PrototypePieces>,
    /// The addresses of the instructions it replaces.
    replaced: Vec<u64>,
}

/// What the flow follower lifts for a function with regions replaced.
struct Plan {
    entry: u64,
    overlay: Rc<PcodeOverlay>,
    calls: Vec<(u64, PrototypePieces)>,
    returns: Option<ParameterPieces>,
}

/// How each header line of this option starts.
pub(crate) const HEADER: &str = "WARNING: outline twin: ";

/// The plan of the decompile under way, set for that one drive
/// ([`with_calls`]).
#[derive(Default)]
pub struct OutlineCalls {
    plan: Option<Rc<Plan>>,
    /// The translator serves the plan's instructions.
    serving: bool,
}

/// Before `fd`'s flow is followed: lock its calls' prototypes and its result,
/// and serve its instructions, until [`withdraw`].
pub(crate) fn serve(arch: &mut Architecture, fd: &mut Funcdata) {
    let entry = fd.get_address().clone();
    let plan = arch.kuna_outline_calls.plan.clone().filter(|p| p.entry == entry.get_offset());
    let (Some(plan), Some(code)) = (plan, entry.get_space()) else { return };
    for (at, pieces) in &plan.calls {
        fd.get_override_mut().insert_proto_override(
            Address::new(Rc::clone(code), *at),
            Box::new(crate::overrides::PiecesProtoOverride { pieces: pieces.clone() }),
        );
    }
    if let (Some(output), Some(model), Ok(void)) = (&plan.returns, arch.default_fp(), arch.types().get_type_void()) {
        let own = fd.get_func_proto_mut();
        own.set_internal(Rc::clone(model), void);
        own.set_output(output);
        own.set_output_lock(true);
    }
    arch.kuna_outline_calls.serving = true;
    crate::kuna_deobf::install(arch, Some(Rc::clone(&plan.overlay)));
}

/// Once `fd`'s pipeline has run, its result counts as recovered again: a caller
/// that reads a `void` function's result has it decompiled once more
/// ([`crate::p4_calls::kuna_voidret`]), and a declared one never is.
pub(crate) fn unlock_result(arch: &Architecture, fd: &mut Funcdata) {
    let entry = fd.get_address().get_offset();
    if arch.kuna_outline_calls.plan.as_ref().is_some_and(|p| p.entry == entry && p.returns.is_some()) {
        fd.get_func_proto_mut().set_output_lock(false);
    }
}

/// Once the flow is followed, every later decode reads the function's own bytes.
pub(crate) fn withdraw(arch: &mut Architecture) {
    if std::mem::take(&mut arch.kuna_outline_calls.serving) {
        crate::kuna_deobf::uninstall(arch);
    }
}

/// Place the caller's instructions `passed` before the call or after it: each
/// before, when nothing of the region above it changes what it does, else
/// after, when it may trade places with everything below. A register it writes
/// and the region reads above it is no obstacle: the call's arguments are taken
/// before it runs. The stack the call may still read is freed after it. `live` holds the register bytes live before each instruction.
fn place(
    facts: &Facts,
    a: &[&Inst],
    region: &BTreeSet<usize>,
    head: usize,
    passed: &BTreeSet<usize>,
    effects: &[Effect],
    live: &[Bytes],
    exit: &Bytes,
) -> Result<(Vec<usize>, Vec<usize>), String> {
    let index: HashMap<u64, usize> = a.iter().enumerate().map(|(x, i)| (i.addr, x)).collect();
    let next = |x: usize| -> Vec<Option<usize>> {
        facts.sp.successors(a[x]).iter().map(|t| index.get(t).copied().filter(|y| region.contains(y))).collect()
    };
    // What runs after `x` inside the region, and whether control can leave.
    let after = |from: Vec<Option<usize>>, without: usize| {
        let (mut seen, mut leaves) = (BTreeSet::new(), false);
        let mut todo = from;
        while let Some(y) = todo.pop() {
            match y {
                None => leaves = true,
                Some(y) if y == without || !seen.insert(y) => {}
                Some(y) => {
                    let to = next(y);
                    leaves |= to.is_empty();
                    todo.extend(to);
                }
            }
        }
        (seen, leaves)
    };
    let effect = |x: usize| {
        let mut e = effects[x].clone();
        if facts.sp.is_frame(a[x]) {
            e.memory.clear();
        }
        e
    };
    let mut order: Vec<(usize, BTreeSet<usize>)> = Vec::new();
    for &f in passed {
        let at = a[f].addr;
        if a[f].ops.iter().any(|o| {
            matches!(
                o.opc,
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALL
                    | OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_RETURN
            )
        }) {
            return Err(format!("the caller's instruction at 0x{at:x} inside it is not a plain one"));
        }
        let (below, _) = after(next(f), usize::MAX);
        if below.contains(&f) || after(vec![Some(head)], f).1 {
            return Err(format!("the caller's instruction at 0x{at:x} runs on some paths of it only"));
        }
        order.push((f, below));
    }
    order.sort_by_key(|(f, below)| (std::cmp::Reverse(below.len()), a[*f].addr));
    let others: BTreeSet<usize> = region.difference(passed).copied().filter(|&m| plain_jump(facts.sp, a[m]).is_none()).collect();
    let (mut before, mut behind): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
    let mut read_later = exit.clone();
    for (f, _) in &order {
        read_later.union(&effects[*f].reads);
    }
    for (f, below) in &order {
        let e = effect(*f);
        let mut out = Bytes::default();
        for y in next(*f) {
            out.union(y.map_or(exit, |y| &live[y]));
        }
        let trades = |m: usize, read: &Bytes| {
            let o = effect(m);
            e.independent(&o) && e.writes.and(&o.writes).and(read).is_empty()
        };
        // A byte it may leave as it was counts as read.
        let mut reads = e.reads.clone();
        reads.union(&e.writes.minus(&e.always));
        let unchanged = |m: usize| {
            let o = effect(m);
            o.writes.and(&reads).is_empty() && !e.clashes(&o)
        };
        if !e.raises_sp && others.iter().filter(|m| !below.contains(m)).all(|&m| unchanged(m)) && behind.iter().all(|&m| trades(m, &out)) {
            before.push(*f);
        } else if !e.lowers_sp && others.iter().filter(|m| below.contains(m)).all(|&m| trades(m, &read_later)) {
            behind.push(*f);
        } else {
            return Err(format!("the caller's instruction at 0x{:x} belongs between two of its instructions", a[*f].addr));
        }
    }
    Ok((before, behind))
}

/// The container a register byte belongs to, so copies stay within one.
fn container(b: u64) -> u64 {
    match b {
        0..0x200 => b / 8,
        0x200..0x1200 => 0x1000 + b,
        _ => 0x10000 + b / 16,
    }
}

/// Prove that the region of `found` does what a call of its twin does, and
/// build the instructions that call it.
fn prove(facts: &mut Facts, body: &Body, found: &Found, twin: &Body, proto: &Prototype, own: &Plain) -> Result<Site, String> {
    let regs = facts.regs;
    let a: Vec<&Inst> = body.insts.iter().collect();
    let index: HashMap<u64, usize> = a.iter().enumerate().map(|(x, i)| (i.addr, x)).collect();
    let at: Vec<usize> = found.at.iter().map(|t| index[t]).collect();
    let core = twin.core(facts.sp);
    // A jump table could enter the region anywhere; a jump through a fixed
    // pointer is a tail call.
    if (0..a.len()).any(|x| a[x].ops.iter().any(|o| o.opc == OpCode::CPUI_BRANCHIND) && !through_fixed_pointer(facts.sp, &a, x)) {
        return Err("its function has a jump whose targets are not known here".into());
    }
    if a.iter().chain(&core).flat_map(|i| &i.ops).flat_map(|o| o.ins.iter().chain(&o.out)).any(|v| {
        facts.sp.class(v) == 2 && v.offset + u64::from(v.size) > REGISTER_LIMIT
    }) {
        return Err("a register the proof does not model".into());
    }
    let effects: Vec<Effect> = a.iter().map(|i| facts.effect(i, 0)).collect();
    if facts.uses_red_zone(&a) {
        return Err("its function keeps values below the stack pointer, where a call would write".into());
    }
    let frame: Vec<Effect> = twin.insts.iter().map(|i| facts.effect(i, 0)).collect();
    frame::check(facts, twin, &frame)?;
    // An argument register an unknown callee might read, which nothing was put
    // in before the region, holds no value.
    let put = facts.held_at(&a, &effects, &own.takes, at[0]);
    let mut listed = Bytes::default();
    proto.inputs.iter().for_each(|&(o, n)| listed.extend(o, n));
    let mut proof = Proof {
        sp: facts.sp, regs, a: &a, effects: &effects, at: &at, twin, core: &core, listed: &listed, held: &put,
        guess: BTreeMap::new(), bytes: Vec::new(), slot: HashMap::new(), states: HashMap::new(),
        todo: Vec::new(), exit: None, tails: false, passed: BTreeSet::new(), joins: BTreeSet::new(),
    };
    match proof.run(facts) {
        Ok(()) => {}
        Err(Stop::Refused(why)) => return Err(why),
        Err(Stop::Again) => return Err("the proof does not settle".into()),
    }
    let (Some(exit), Some(end)) = (proof.exit, proof.states.get(&EXIT)) else {
        return Err("the copy never returns".into());
    };
    if (0..at.len()).any(|j| !proof.states.contains_key(&(j, 0))) {
        return Err("part of the copy is not reached from its start".into());
    }
    // What the decompiler makes of the calls inside is not in the p-code.
    if let Some(x) = own.shown.calls_otherwise(&proto.shown, at.iter().zip(&core).map(|(&x, i)| (a[x].addr, i.addr))) {
        return Err(format!("the call at 0x{x:x} prints with other arguments than in the twin"));
    }

    // The region: the pairs, the caller's instructions between them and what
    // joins them. Control enters it at its first instruction alone.
    let start = a[at[0]].addr;
    let region: BTreeSet<usize> = at.iter().chain(&proof.passed).chain(&proof.joins).copied().collect();
    for (x, i) in a.iter().enumerate().filter(|(x, _)| !region.contains(x)) {
        for t in facts.sp.successors(i) {
            if t != start && index.get(&t).is_some_and(|y| region.contains(y)) {
                return Err(format!("the jump at 0x{:x} enters the copy past its start", a[x].addr));
            }
        }
    }

    let live = facts.live_in(&a, &effects, &own.returns, false);
    let sure = facts.live_in(&a, &effects, &own.returns, true);
    let Some(&leave) = index.get(&exit) else { return Err("the copy's exit is not part of its function".into()) };
    if proof.tails && !a[leave].returns() {
        return Err("the copy ends in a tail call and its other path does not return".into());
    }
    if region.contains(&leave) {
        return Err("the copy returns into itself".into());
    }
    let (before, behind) = place(facts, &a, &region, at[0], &proof.passed, &effects, &live, &live[leave])?;
    let mut wanted = live[leave].clone();
    let mut needed = sure[leave].clone();
    for &f in behind.iter().rev() {
        for w in [&mut wanted, &mut needed] {
            *w = w.minus(&effects[f].always);
            w.union(&effects[f].reads);
        }
    }

    // What the region itself writes, and where each wanted byte comes from.
    let mut written = Bytes::default();
    for &x in at.iter().chain(&before) {
        written.union(&effects[x].writes);
    }
    if proof.tails {
        written.union(&regs.scratch);
    }
    let held = |side: &[Value], b: u64| proof.slot.get(&(b as u32)).map(|&k| side[k]);
    let mut changed = regs.scratch.clone();
    changed.union(&written);
    let mut runs: Vec<(u64, u64, Source)> = Vec::new();
    let mut last: Option<(u64, Source)> = None;
    for t in wanted.and(&changed).iter() {
        let from = if !written.contains(t) {
            // What nothing put there is garbage, unless it is the second half of
            // a call's result or the function is printed reading it.
            let read = needed.contains(t) && (regs.results.contains(t) || own.shown.reads_unset(t));
            if !put.contains(t) && !read {
                continue;
            }
            Source::Before(t)
        } else {
            let v = held(&end.a, t).unwrap_or(Value::Junk);
            let (ro, rn) = proto.output.unwrap_or((0, 0));
            let result = (0..rn).filter(|i| v.is_known() && held(&end.b, ro + i) == Some(v)).map(Source::Result);
            let result: Vec<Source> = result.collect();
            let next = result.iter().copied().find(|r| last.is_some_and(|(_, l)| r.follows(l)));
            // A constant is itself, unless it is the top of a wider result.
            match (next.or(result.first().copied().filter(|_| !matches!(v, Value::Const(_)))), v) {
                (Some(r), _) => r,
                (None, Value::Before(_) | Value::Const(_)) => Source::of(v).unwrap(),
                (None, Value::Own(f, _)) if before.contains(&(f as usize)) => Source::of(v).unwrap(),
                _ => {
                    let name = register_name(facts.arch, facts.regs, t);
                    return Err(if needed.contains(t) {
                        format!("the caller goes on to use a value (in {name}) the twin does not return")
                    } else {
                        format!("a later call may read what the copy leaves in {name}")
                    });
                }
            }
        };
        match (runs.last_mut(), last) {
            (Some(r), Some((p, l))) if p + 1 == t && container(p) == container(t) && from.follows(l) => r.1 += 1,
            _ => runs.push((t, 1, from)),
        }
        last = Some((t, from));
    }

    // The argument registers.
    let mut args: Vec<(u64, u64, Source)> = Vec::new();
    for (n, &(r, size)) in proto.inputs.iter().enumerate() {
        let from: Vec<Option<Source>> = (0..size)
            .filter_map(|i| proof.guess.get(&((r + i) as u32)).map(|&v| Source::of(v).and_then(|s| s.back(i))))
            .collect();
        let Some(&first) = from.first() else { return Err(format!("the twin does not read its argument {}", n + 1)) };
        match first.filter(|_| from.iter().all(|f| *f == first)) {
            Some(Source::Own(f, _)) if !before.contains(&(f as usize)) => {
                return Err(format!("the caller's instruction at 0x{:x} sets an argument of the call", a[f as usize].addr));
            }
            Some(s @ (Source::Before(o) | Source::Own(_, o))) if container(o) == container(o + size - 1) => args.push((r, size, s)),
            _ => return Err(format!("argument {} is not in one register of the caller", n + 1)),
        }
    }

    // Lay the new instructions out over the addresses of the old.
    let op = |opc, out: Option<VarnodeData>, ins: Vec<VarnodeData>| OverlayOp { opc, out, ins };
    let mut temp = u64::from(facts.arch.translate().get_unique_start(UniqueLayout::INJECT)) + 0x4000;
    let mut fresh = |size: u64| {
        temp += 16;
        regs.uniq(temp - 16, size as u32)
    };
    let lifted = |x: usize| a[x].ops.iter().map(|o| op(o.opc, o.out.clone(), o.ins.clone())).collect::<Vec<_>>();
    // Every value the call and the caller need is taken where it is made: as the
    // region starts, or right after the caller's own instruction that leaves it.
    let (mut first, mut made): (Vec<OverlayOp>, BTreeMap<u32, Vec<OverlayOp>>) = Default::default();
    let mut taken = |from: Source, size: u64| -> VarnodeData {
        let t = fresh(size);
        let (o, list) = match from {
            Source::Own(f, o) => (o, made.entry(f).or_default()),
            Source::Before(o) => (o, &mut first),
            _ => unreachable!("only registers are taken"),
        };
        list.push(op(OpCode::CPUI_COPY, Some(t.clone()), vec![regs.reg(o, size as u32)]));
        t
    };
    let mut take = Vec::new();
    let mut moves = Vec::new();
    for &(r, size, from) in &args {
        let t = taken(from, size);
        moves.push(op(OpCode::CPUI_COPY, Some(regs.reg(r, size as u32)), vec![t]));
    }
    // A result is moved out before its own register is written.
    let own = |t: u64| proto.output.is_some_and(|(o, n)| t >= o && t < o + n);
    if runs.iter().any(|&(t, _, from)| own(t) && matches!(from, Source::Result(i) if proto.output.is_some_and(|(o, _)| t != o + i))) {
        return Err("the caller uses the twin's result in another order".into());
    }
    runs.sort_by_key(|&(t, _, from)| (!matches!(from, Source::Result(_)), own(t), t));
    let mut k = 0;
    while k < runs.len() {
        let (t, size, from) = runs[k];
        k += 1;
        match from {
            Source::Result(i) => {
                let (ro, _) = proto.output.unwrap_or((0, 0));
                let zeros = runs.iter().position(|&(z, n, c)| {
                    z == t + size && matches!(c, Source::Const(_)) && matches!(size + n, 2 | 4 | 8 | 16)
                        && (z..z + n).all(|b| held(&end.a, b) == Some(Value::Const(0)))
                });
                if let Some(z) = zeros {
                    let (_, n, _) = runs.remove(z);
                    take.push(op(OpCode::CPUI_INT_ZEXT, Some(regs.reg(t, (size + n) as u32)), vec![regs.reg(ro + i, size as u32)]));
                } else if t != ro + i {
                    take.push(op(OpCode::CPUI_COPY, Some(regs.reg(t, size as u32)), vec![regs.reg(ro + i, size as u32)]));
                }
            }
            Source::Before(_) | Source::Own(..) => {
                let u = taken(from, size);
                take.push(op(OpCode::CPUI_COPY, Some(regs.reg(t, size as u32)), vec![u]));
            }
            Source::Const(_) => {
                for b in t..t + size {
                    let Some(Value::Const(c)) = held(&end.a, b) else { continue };
                    take.push(op(OpCode::CPUI_COPY, Some(regs.reg(b, 1)), vec![regs.cons(c.into(), 1)]));
                }
            }
        }
    }
    let mut groups: Vec<Vec<OverlayOp>> = Vec::new();
    if before.is_empty() {
        first.append(&mut moves);
    }
    groups.push(first);
    for &x in &before {
        let mut ops = lifted(x);
        ops.extend(made.remove(&(x as u32)).unwrap_or_default());
        groups.push(ops);
    }
    groups.push(moves);
    groups.retain(|g| !g.is_empty());
    let call_at = groups.len();
    groups.push(Vec::new());
    if !take.is_empty() {
        groups.push(take);
    }
    groups.extend(behind.iter().map(|&x| lifted(x)));
    let hosts: Vec<&Inst> = region.iter().filter(|&&x| x >= at[0]).map(|&x| a[x]).take(groups.len()).collect();
    if hosts.len() < groups.len() {
        return Err("the copy is too short to hold the call".into());
    }
    let mut insns = Vec::new();
    for (g, mut ops) in groups.into_iter().enumerate() {
        let (host, to) = (hosts[g], hosts.get(g + 1).map_or(exit, |h| h.addr));
        if g == call_at {
            let rsp = regs.reg(regs.sp, 8);
            ops.push(op(OpCode::CPUI_INT_SUB, Some(rsp.clone()), vec![rsp.clone(), regs.cons(8, 8)]));
            let ram = regs.cons(facts.sp.code.get_index() as u64, 8);
            ops.push(op(OpCode::CPUI_STORE, None, vec![ram, rsp, regs.cons(host.next(), 8)]));
            let entry = VarnodeData { space: Some(Rc::clone(&facts.sp.code)), offset: twin.entry, size: 8 };
            ops.push(op(OpCode::CPUI_CALL, None, vec![entry]));
        }
        if to != host.next() {
            let dest = VarnodeData { space: Some(Rc::clone(&facts.sp.code)), offset: to, size: 8 };
            ops.push(op(OpCode::CPUI_BRANCH, None, vec![dest]));
        }
        let length = host.next().wrapping_sub(host.addr) as i32;
        insns.push((host.addr, OverlayInsn { ops, length, mnemonic: String::new(), body: String::new() }));
    }
    let replaced = region.iter().map(|&x| a[x].addr).collect();
    Ok(Site { insns, call: hosts[call_at].addr, pieces: proto.pieces.clone(), replaced })
}

/// The registers of a storage list, or `None` where one is no register.
fn in_registers(regs: &Regs, storage: impl IntoIterator<Item = (Address, int4)>) -> Option<Vec<(u64, u64)>> {
    let register = |a: &Address| a.get_space().is_some_and(|s| s.get_index() == regs.space.get_index());
    storage.into_iter().map(|(a, n)| register(&a).then(|| (a.get_offset(), n.max(0) as u64))).collect()
}

/// The prototype the twin at `entry` is printed with, its declared one or the
/// one its own decompile recovers, and what that decompile shows.
fn prototype(arch: &mut Architecture, regs: &Regs, entry: &Address) -> Result<Prototype, String> {
    use crate::p4_calls::kuna_protoorder::{model_return, model_storage, recovered_pieces, Decline};
    let (recovered, shown) = crate::decompile_drive::recover_callee_shape(arch, entry, |fd| {
        let proto = fd.get_func_proto();
        let recovered = match recovered_pieces(proto, "") {
            Ok((p, s)) => Some((p, s, proto.get_output_type().and_then(|_| {
                let o = proto.get_output();
                (o.get_size() > 0 && !o.get_address().is_invalid()).then(|| (o.get_address(), o.get_size()))
            }))),
            Err(Decline::VoidVoid) => Some((PrototypePieces::default(), Vec::new(), None)),
            Err(_) => None,
        };
        Shown::of(regs, fd).map(|s| (recovered, s))
    })
    .ok_or("its twin does not decompile")?;
    let declared = arch.symboltab.function_proto_pieces_across_scopes(entry).cloned();
    if declared.as_ref().is_some_and(|p| p.first_var_arg_slot >= 0) {
        return Err("the twin takes a variable argument list".into());
    }
    let (pieces, storage) = match (&declared, recovered) {
        (Some(p), _) => (p.clone(), None),
        (None, Some((p, inputs, output))) => (p, Some((inputs, output))),
        (None, None) => return Err("no prototype is recovered for the twin".into()),
    };
    let void = arch.types().get_type_void().map_err(|_| "no void type")?;
    let pieces = PrototypePieces {
        first_var_arg_slot: -1,
        outtype: Some(pieces.outtype.clone().unwrap_or(void)),
        ..pieces
    };
    let inputs = model_storage(&pieces, arch).ok_or("the twin's prototype has no storage")?;
    let returns = pieces.outtype.as_ref().filter(|t| t.get_metatype() != crate::dtype::type_metatype::TYPE_VOID);
    let wide = "the twin does not return its value in one register";
    let output = match returns {
        Some(t) => Some(model_return(t, arch).ok_or(wide)?),
        None => None,
    };
    if let Some((recovered, result)) = storage {
        if recovered != inputs || (output.is_some() && result != output) {
            return Err("the twin's recovered prototype is not where the convention puts it".into());
        }
    }
    Ok(Prototype {
        inputs: in_registers(regs, inputs).ok_or("the twin takes an argument on the stack")?,
        output: in_registers(regs, output).ok_or(wide)?.pop(),
        pieces: declared.is_none().then_some(pieces),
        shown,
    })
}

/// What the finished decompile `fd` says of the function that holds the regions.
fn plain(regs: &Regs, fd: &mut Funcdata) -> Result<Plain, String> {
    let shown = Shown::of_holder(regs, fd).ok_or("no prototype is recovered for its function")?;
    let proto = fd.get_func_proto();
    let mut takes = Bytes::default();
    for p in (0..proto.num_params()).filter_map(|i| proto.get_param(i)) {
        for (o, n) in in_registers(regs, [(p.get_address(), p.get_size())]).into_iter().flatten() {
            takes.extend(o, n);
        }
    }
    let type_ = proto.get_output_type().cloned().ok_or("no return type is recovered for its function")?;
    let addr = proto.get_output().get_address();
    let mut returns = Bytes::default();
    if type_.get_metatype() != crate::dtype::type_metatype::TYPE_VOID {
        let one = in_registers(regs, [(addr.clone(), proto.get_output().get_size())]);
        one.ok_or("its function does not return its value in one register")?.iter().for_each(|&(o, n)| returns.extend(o, n));
    }
    let output = (!proto.is_output_locked()).then(|| ParameterPieces { addr, type_: Some(type_), ..Default::default() });
    Ok(Plain { takes, returns, output, shown })
}

/// Does `--option outline twin` apply to this run?
pub(crate) fn wanted(arch: &Architecture) -> bool {
    !arch.outline_spec.is_empty() && twin_calls(arch).is_some()
}

fn twin_calls(arch: &Architecture) -> Option<super::kuna_outline::TwinCalls> {
    super::kuna_outline::OutlineSpec::parse(&arch.outline_spec).ok()?.twin
}

/// `fd` is a function's finished decompile. Return it decompiled once more with
/// each region proved to do what a call of its twin does lifted as that call,
/// or as it is where there is none or where the calls change anything else it
/// shows. Its header says what became of each region. `before` is what `fd`'s
/// own drive started from, and `drive` decompiles the function again.
pub(crate) fn with_calls(
    arch: &mut Architecture,
    mut fd: Funcdata,
    before: &crate::kuna_mba::Before,
    mut drive: impl FnMut(&mut Architecture) -> KunaResult<Funcdata>,
) -> Funcdata {
    let entry = fd.get_address().clone();
    let at = entry.get_offset();
    // A function decompiled again states its regions again.
    let forget = |arch: &mut Architecture| {
        arch.commentdb.retain_comments(|c| c.func_addr != entry || !c.text.starts_with(HEADER));
    };
    forget(arch);
    let Some(want) = twin_calls(arch) else { return fd };
    let Some((sp, index)) = twins::index_for(arch, want.params) else { return fd };
    let Some((body, found)) = twins::matches(arch, &sp, &index, at) else { return fd };
    let found: Vec<Found> = found.into_iter().filter(|f| want.entry.is_none_or(|e| e == f.cand.twin)).collect();
    let state = |arch: &mut Architecture, line: String| {
        arch.commentdb.add_comment_no_duplicate(
            crate::architecture::comment_type::warningheader, &entry, &entry, &format!("{HEADER}{line}"),
        );
    };
    if found.is_empty() {
        return fd;
    }
    let Some(regs) = Regs::of(arch) else {
        state(arch, "calls are made for x86-64 only".into());
        return fd;
    };
    let own = plain(&regs, &mut fd);
    let mut prototypes: BTreeMap<u64, Result<Prototype, String>> = BTreeMap::new();
    for twin in found.iter().map(|f| f.cand.twin).filter(|_| own.is_ok()) {
        if let Entry::Vacant(slot) = prototypes.entry(twin) {
            slot.insert(prototype(arch, &regs, &Address::new(Rc::clone(&sp.code), twin)));
        }
    }
    let mut facts = Facts { arch, sp: &sp, regs: &regs, entries: index.entries(), callees: HashMap::new() };
    let mut sites: Vec<Result<Site, String>> = found.iter().map(|f| {
        let own = own.as_ref().map_err(String::clone)?;
        let proto = prototypes[&f.cand.twin].as_ref().map_err(String::clone)?;
        let twin = twins::walk_body(facts.arch, &sp, f.cand.twin, index.entries()).ok_or("its twin does not decode")?;
        prove(&mut facts, &body, f, &twin, proto, own)
    }).collect();

    let mut chosen = fd;
    if let (Ok(own), true) = (&own, sites.iter().any(Result::is_ok)) {
        let proved = || sites.iter().flatten();
        let mut overlay = PcodeOverlay::new(sp.code.get_index());
        proved().for_each(|s| overlay.insns.extend(s.insns.iter().cloned()));
        let calls: BTreeSet<u64> = proved().map(|s| s.call).collect();
        let replaced: BTreeSet<u64> = proved().flat_map(|s| s.replaced.iter().copied()).collect();
        let plan = Rc::new(Plan {
            entry: at,
            overlay: Rc::new(overlay),
            calls: proved().filter_map(|s| s.pieces.clone().map(|p| (s.call, p))).collect(),
            returns: own.output.clone(),
        });
        let mut again = |arch: &mut Architecture| -> Result<Funcdata, String> {
            let deadline = arch.kuna_fn_deadline;
            before.restore_comments(arch);
            forget(arch);
            arch.kuna_outline_calls.plan = Some(Rc::clone(&plan));
            let driven = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drive(arch)));
            withdraw(arch);
            arch.kuna_outline_calls.plan = None;
            arch.kuna_fn_deadline = deadline;
            let mut fd = driven.ok().and_then(Result::ok).ok_or("its function does not decompile with the call")?;
            let new = Shown::of_holder(&regs, &mut fd).ok_or("no prototype is recovered for its function with the call")?;
            own.shown.changed(&new, |a| replaced.contains(&a), &calls, |b| register_name(arch, &regs, b)).map_or(Ok(fd), Err)
        };
        let between = crate::kuna_mba::Before::take(arch, &entry);
        // A structure only the discarded decompile measured answers nothing.
        let driven = again(arch).and_then(|fd| if before.discard_minted(arch) { again(arch) } else { Ok(fd) });
        match driven {
            Ok(fd) => chosen = fd,
            Err(why) => {
                between.discard_minted(arch);
                between.restore_comments(arch);
                sites.iter_mut().filter(|s| s.is_ok()).for_each(|s| *s = Err(format!("with the call, {why}")));
            }
        }
    }
    for (f, site) in found.iter().zip(&sites) {
        let c = &f.cand;
        let name = twins::twin_name(arch, c.twin);
        state(arch, match site {
            Ok(_) => format!("0x{:x}-0x{:x} is now the call to {name} at 0x{:x} ({} ops)", c.start, c.end, c.twin, c.ops),
            Err(why) => format!("0x{:x}-0x{:x} repeats {name} at 0x{:x} but stays: {why}", c.start, c.end, c.twin),
        });
    }
    chosen
}
