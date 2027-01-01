//! (kuna `calleereginputs custom`, `usercall`) Which registers may an x86-32
//! function read with the value its caller left in them?
//!
//! A bounded look at the instructions that answers before the function is
//! decompiled, and errs to "may": a register it leaves out is one the
//! decompiled body records no entry read of (`kuna_calleereginputs.rs
//! (record)`). A single-function run asks it of the callees it prints calls to,
//! to know whether any of them can take a register argument at all, and of the
//! functions it does not decompile, to know which registers a call to one
//! keeps.
//!
//! [`reads_on_entry`] is the same look erring the other way, to "no": what a
//! callee has to show before a run that prints one function spends a decompile
//! on it, and [`code_size`] says how large that decompile would be.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::architecture::Architecture;
use crate::kuna_fasthash::FxHashSet as HashSet;
use crate::p2_lift::kuna_int3pad::INT3_BYTE;
use crate::p4_calls::kuna_calleepurge as purge;
use crate::p4_calls::{kuna_calleenoreturn, kuna_calleereginputs, kuna_pushedentry};

/// Instruction visits per walk; a longer one answers every register.
const STEPS: usize = 1024;

/// Per general register (`EAX ECX EDX EBX ESP EBP ESI EDI`), its bit of a read
/// mask ([`crate::kuna_calleereginputs::USERCALL`], [`crate::kuna_calleereginputs::CUSTOM`]).
const BITS: [u8; 8] = [1 << 4, 1 << 5, 1 << 6, 1, 0, 0, 2, 4];
/// The bits of EAX, ECX and EDX, which a call does not keep.
const SCRATCH: u8 = (1 << 4) | (1 << 5) | (1 << 6);
const ALL: u8 = SCRATCH | 0b111;

/// The registers (bits as in a read mask) the code at `entry` may read before
/// writing them. The first push of a callee-saved register the code writes
/// somewhere is its save, and a register an instruction only combines with
/// itself to a constant (`xor eax,eax`, `sbb eax,eax`) is not read. One it
/// leaves alone up to a direct call counts where the callee may read it, asked
/// `through` calls deep.
pub fn may_read(arch: &Architecture, entry: &Address, through: u8) -> u8 {
    let key = (entry.get_offset(), through);
    if let Some(&hit) = arch.kuna_callee_purge.borrow().may_read.get(&key) {
        return hit;
    }
    let found = walk(arch, entry, through, Look::May);
    arch.kuna_callee_purge.borrow_mut().may_read.insert(key, found);
    found
}

/// The registers the code at `entry` shows it reads before writing them, erring
/// to none: a callee-saved one some instruction other than its save uses, a
/// scratch one whose value reaches something, or is pushed for a call that takes
/// it, and one left alone up to a direct call of a function that reads it,
/// asked `through` calls deep. An indirect call shows nothing, nor does code
/// past the steps of the walk; whether a call in between returns is left to
/// [`may_read`]. Only the registers of `among` are looked for.
pub fn reads_on_entry(arch: &Architecture, entry: &Address, through: u8, among: u8) -> u8 {
    let key = (entry.get_offset(), through, among);
    if let Some(&hit) = arch.kuna_callee_purge.borrow().reads_on_entry.get(&key) {
        return hit;
    }
    // A recursive call shows nothing of its own.
    arch.kuna_callee_purge.borrow_mut().reads_on_entry.insert(key, 0);
    let bits = |scratch: u8| (0..3).filter(|r| scratch & (1 << r) != 0).fold(0, |m, r| m | BITS[r]);
    let mut found = if among & SCRATCH != 0 { bits(kuna_calleereginputs::entry_reads(arch, entry)) & among } else { 0 };
    if among & SCRATCH & !found != 0 {
        found |= bits(kuna_pushedentry::pushed_reads(arch, entry)) & among;
    }
    found |= walk(arch, entry, through, Look::Shown(among & !found));
    arch.kuna_callee_purge.borrow_mut().reads_on_entry.insert(key, found);
    found
}

/// Those of [`reads_on_entry`] an instruction of the function itself uses for
/// more than a push, which its finished body reads too.
pub fn uses_on_entry(arch: &Architecture, entry: &Address) -> u8 {
    let scratch = kuna_calleereginputs::entry_reads(arch, entry);
    (0..3).filter(|r| scratch & (1 << r) != 0).fold(walk(arch, entry, 0, Look::Used), |m, r| m | BITS[r])
}

/// What a [`walk`] counts as a read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    /// Whatever may be one ([`may_read`]).
    May,
    /// What the code shows of these registers ([`reads_on_entry`]); its own reads
    /// of EAX, ECX and EDX are found elsewhere, those of a function it calls here.
    Shown(u8),
    /// A use in the function's own code ([`uses_on_entry`]).
    Used,
}

/// How much code a function holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CodeSize {
    /// The instructions its flow reaches.
    pub instructions: usize,
    /// No jump goes where this cannot read, which may be more code.
    pub whole: bool,
}

/// The size of the function at `entry`, or `None` past `limit` instructions. A
/// branch or a fall-through onto another function's entry is not followed.
pub fn code_size(arch: &Architecture, entry: &Address, limit: usize) -> Option<CodeSize> {
    let space = entry.get_space().cloned()?;
    let at = |offset: uintb| Address::new(space.clone(), offset);
    let mut size = CodeSize { instructions: 0, whole: true };
    let mut seen: HashSet<uintb> = HashSet::default();
    let mut work = vec![entry.get_offset()];
    while let Some(pc) = work.pop() {
        if pc != entry.get_offset() && purge::is_entry(arch, &space, pc) || !seen.insert(pc) {
            continue;
        }
        size.instructions += 1;
        if size.instructions > limit {
            return None;
        }
        let Some(insn) = purge::decode(arch, &space, pc) else { continue };
        let mut falls = true;
        for (opc, _, ins) in &insn.0 {
            let target = ins.first().filter(|v| v.space.as_ref().is_some_and(|s| s.get_type() != spacetype::IPTR_CONSTANT));
            match opc {
                OpCode::CPUI_BRANCH if target.is_some() => {
                    work.extend(target.map(|t| t.offset));
                    falls = false;
                }
                OpCode::CPUI_CBRANCH => work.extend(target.map(|t| t.offset)),
                OpCode::CPUI_CALL => {
                    falls &= !target.is_some_and(|t| never_returns(arch, &at(t.offset)));
                }
                OpCode::CPUI_BRANCHIND => {
                    match table_targets(arch, &space, pc, &insn.0) {
                        Some(targets) => work.extend(targets),
                        None => size.whole = false,
                    }
                    falls = false;
                }
                OpCode::CPUI_RETURN => falls = false,
                _ => {}
            }
        }
        if falls {
            work.push(pc.wrapping_add(insn.1.max(1)));
        }
    }
    Some(size)
}

/// Where the indirect jump at `pc` may go: the words at the constant a
/// `jmp [reg*4+table]` adds, as far as they name code near the jump. None for a
/// jump through a fixed slot, which leaves the function; `None` for one through
/// a register.
fn table_targets(
    arch: &Architecture,
    space: &std::rc::Rc<kuna_base::space::AddrSpace>,
    pc: uintb,
    ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
) -> Option<Vec<uintb>> {
    let regs = purge::registers(arch)?;
    let mut inputs = ops.iter().flat_map(|(_, _, ins)| ins);
    if !inputs.clone().any(|v| regs.exact(v).is_some()) {
        return Some(Vec::new());
    }
    let constant = |v: &&VarnodeData| v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT);
    let table = inputs.find(|v| constant(v) && v.size == 4 && v.offset >= 0x1000)?.offset;
    let word = |i: uintb| arch.read_loadimage_value(&Address::new(space.clone(), table.wrapping_add(4 * i)), 4).ok();
    let targets: Vec<uintb> = (0..1024).map_while(|i| word(i).filter(|to| to.abs_diff(pc) < TABLE_REACH)).collect();
    (!targets.is_empty()).then_some(targets)
}

/// How far from a jump through a table one of its targets may be.
const TABLE_REACH: uintb = 1 << 16;

/// Does no path of the direct call target `callee` return?
fn never_returns(arch: &Architecture, callee: &Address) -> bool {
    purge::summary(arch, callee, purge::DEPTH).effect == purge::Effect::NoReturn
        || kuna_calleenoreturn::is_no_return(arch, callee)
}

/// The registers `look` finds read from `entry` on. A path ends at a call that
/// does not return, which a compiler that knows it also shows where padding
/// follows one of the calls to the same function: a register read only past
/// such a call is no parameter.
fn walk(arch: &Architecture, entry: &Address, through: u8, look: Look) -> u8 {
    let found = walk_to(arch, entry, through, look, &HashSet::default());
    if found == 0 {
        return found;
    }
    let ends = padded_callees(arch, entry);
    if ends.is_empty() { found } else { walk_to(arch, entry, through, look, &ends) }
}

/// The functions a direct call from the code at `entry` has padding after.
fn padded_callees(arch: &Architecture, entry: &Address) -> HashSet<uintb> {
    let mut found = HashSet::default();
    let Some(space) = entry.get_space() else { return found };
    let mut seen: HashSet<uintb> = HashSet::default();
    let mut work = vec![entry.get_offset()];
    while let Some(pc) = work.pop() {
        if !seen.insert(pc) {
            continue;
        }
        if seen.len() > STEPS {
            break;
        }
        let Some(insn) = purge::decode(arch, space, pc) else { continue };
        let next = pc.wrapping_add(insn.1.max(1));
        let mut falls = true;
        for (opc, _, ins) in &insn.0 {
            let target = ins.first().filter(|v| v.space.as_ref().is_some_and(|s| s.get_type() != spacetype::IPTR_CONSTANT));
            match (opc, target) {
                (OpCode::CPUI_BRANCH, Some(to)) => {
                    work.push(to.offset);
                    falls = false;
                }
                (OpCode::CPUI_CBRANCH, Some(to)) => work.push(to.offset),
                (OpCode::CPUI_CALL, Some(to)) => {
                    let after = arch.read_loadimage_value(&Address::new(space.clone(), next), 1);
                    if after.is_ok_and(|byte| byte == INT3_BYTE) {
                        found.insert(to.offset);
                        falls = false;
                    }
                }
                (OpCode::CPUI_BRANCHIND | OpCode::CPUI_RETURN, _) => falls = false,
                _ => {}
            }
        }
        if falls {
            work.push(next);
        }
    }
    found
}

/// One [`walk`], ending each path at a call to one of `ends`.
fn walk_to(arch: &Architecture, entry: &Address, through: u8, look: Look, ends: &HashSet<uintb>) -> u8 {
    let shown = look != Look::May;
    let among = match look {
        Look::May => ALL,
        Look::Shown(among) => among,
        Look::Used => ALL & !SCRATCH,
    };
    let own = if shown { among & !SCRATCH } else { among };
    let (Some(space), Some(regs)) = (entry.get_space().cloned(), purge::registers(arch)) else {
        return if shown { 0 } else { ALL };
    };
    let at = |offset: uintb| Address::new(space.clone(), offset);
    let fixed = |v: &VarnodeData| {
        v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR && s.get_index() != regs.space)
    };
    let (mut found, mut saves, mut writes) = (0u8, 0u8, 0u8);
    let mut seen: HashSet<(uintb, u8, u8, u8)> = HashSet::default();
    // (instruction, registers written, callee-saved registers pushed, registers
    // written in part)
    let mut work = vec![(entry.get_offset(), 0u8, 0u8, 0u8)];
    while let Some((pc, mut written, mut pushed, mut partly)) = work.pop() {
        if (found | written) & among == among || !seen.insert((pc, written, pushed, partly)) {
            continue;
        }
        if seen.len() > STEPS {
            return if shown { found } else { ALL };
        }
        let Some(insn) = purge::decode(arch, &space, pc) else { continue };
        let mut falls = true;
        let mut call = None;
        let mut calls = false;
        let push = pushed_register(&insn.0, &regs, shown);
        for (opc, out, ins) in &insn.0 {
            // `and r,0`, `or r,-1`: the constant, whatever the register holds.
            let constant = |to: uintb, v: &VarnodeData| {
                v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
                    && v.offset & kuna_base::address::calc_mask(v.size as i32) == to & kuna_base::address::calc_mask(v.size as i32)
            };
            let absorbed = match opc {
                OpCode::CPUI_INT_AND => ins.iter().any(|v| constant(0, v)),
                OpCode::CPUI_INT_OR => ins.iter().any(|v| constant(uintb::MAX, v)),
                _ => false,
            };
            // `mov edi,edi`: padding at the front of a function.
            let kept = *opc == OpCode::CPUI_COPY
                && out.as_ref().zip(ins.first()).is_some_and(|(o, v)| regs.exact(o).is_some() && regs.exact(o) == regs.exact(v));
            if kept {
                continue;
            }
            let same = absorbed || matches!(opc, OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB)
                && ins.len() == 2
                && ins[0].offset == ins[1].offset
                && ins[0].size == ins[1].size
                && regs.exact(&ins[0]).is_some();
            if !same {
                for v in ins {
                    // `mov bl,[eax]; cmp bl,dl` reads no BL of the caller's.
                    let set = |r: &usize| !shown || partly & BITS[*r] == 0;
                    for r in regs.exact(v).into_iter().chain(regs.partial(v).filter(set)) {
                        let bit = BITS[r] & !written & own;
                        if push == Some(r) && bit & !SCRATCH != 0 && pushed & bit == 0 {
                            pushed |= bit;
                            saves |= bit;
                        } else if push != Some(r) || look != Look::Used && (bit & SCRATCH != 0 || pushed & bit != 0) {
                            found |= bit;
                        }
                    }
                }
            }
            let far = |v: &VarnodeData| {
                v.space.as_ref().is_some_and(|s| s.get_type() != spacetype::IPTR_CONSTANT).then_some(v.offset)
            };
            match opc {
                OpCode::CPUI_BRANCH => {
                    if let Some(t) = ins.first().and_then(far) {
                        work.push((t, written, pushed, partly));
                        falls = false;
                    }
                }
                OpCode::CPUI_CBRANCH => {
                    work.extend(ins.first().and_then(far).map(|t| (t, written, pushed, partly)));
                }
                OpCode::CPUI_CALL => (calls, call) = (true, ins.first().and_then(far)),
                OpCode::CPUI_CALLIND => calls = true,
                OpCode::CPUI_BRANCHIND => {
                    // A table the walk does not read. A jump through a fixed
                    // slot is an import's.
                    let register = |v: &VarnodeData| regs.exact(v).is_some();
                    let slot = insn.0.iter().flat_map(|(_, _, ins)| ins).find(|v| fixed(v));
                    if insn.0.iter().any(|(_, _, ins)| ins.iter().any(register)) {
                        found |= if shown { 0 } else { ALL & !written };
                    } else if slot.is_some_and(|v| purge::import_takes_registers(arch, &at(v.offset))) {
                        found |= SCRATCH & !written;
                    }
                    falls = false;
                }
                OpCode::CPUI_RETURN => falls = false,
                _ => {}
            }
            if let Some(r) = out.as_ref().and_then(|o| regs.exact(o)) {
                written |= BITS[r];
                writes |= BITS[r];
            }
            if let Some(o) = out {
                partly |= regs.partial(o).fold(0, |m, r| m | BITS[r]);
            }
        }
        if calls {
            let left = among & !written & !found;
            // What the code shows is asked of the callee first: whether that one
            // moves the stack or returns takes a walk through its own callees.
            let handed = match call.map(at) {
                Some(callee) if shown && through > 0 && left != 0 => reads_on_entry(arch, &callee, through - 1, left),
                _ => 0,
            };
            let helps = |callee: &Address| {
                (!shown || handed != 0 || through > 0 && left & SCRATCH != 0) && purge::moves_stack(arch, callee)
            };
            match call.map(at).filter(|_| !shown || left != 0) {
                // A frame helper hands ECX and EDX on.
                Some(callee) if helps(&callee) => {
                    found |= if shown { 0 } else { BITS[0] & !written };
                    written |= BITS[0];
                }
                Some(callee) => {
                    if !shown && kuna_calleereginputs::callee_register_model(arch, &callee).is_some() {
                        found |= SCRATCH & !written;
                    }
                    found |= handed;
                    if !shown && through > 0 && ALL & !written & !found != 0 {
                        found |= may_read(arch, &callee, through - 1) & !written;
                    }
                    written |= SCRATCH;
                    // With none left the path is over anyway.
                    falls &= !ends.contains(&callee.get_offset())
                        && (among & !written & !found == 0
                            || !if shown { kuna_calleenoreturn::is_no_return(arch, &callee) } else { never_returns(arch, &callee) });
                }
                // `this` in ECX.
                None => {
                    found |= if shown { 0 } else { SCRATCH & !written };
                    written |= SCRATCH;
                }
            }
        }
        if falls {
            work.push((pc.wrapping_add(insn.1.max(1)), written, pushed, partly));
        }
    }
    if look == Look::Used { found } else { found | saves & !writes }
}

/// The general register a `push` instruction stores, or, with `slots`, a `mov`
/// to the frame off ESP, which is how gcc saves one.
fn pushed_register(
    ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
    regs: &purge::Regs,
    slots: bool,
) -> Option<usize> {
    let [first, rest @ ..] = ops else { return None };
    let (source, rest) = match first {
        (OpCode::CPUI_COPY, Some(t), ins) => (ins.first().and_then(|v| regs.exact(v)).map(|r| (r, Some(t))), rest),
        _ => (None, ops),
    };
    let stores: Vec<&VarnodeData> = rest
        .iter()
        .filter(|(opc, ..)| *opc == OpCode::CPUI_STORE)
        .filter_map(|(_, _, ins)| ins.get(2))
        .collect();
    let [value] = stores[..] else { return None };
    let moves = ops.iter().any(|(_, out, _)| out.as_ref().and_then(|o| regs.exact(o)) == Some(purge::SP));
    let slot = || {
        let mut read = ops.iter().flat_map(|(_, _, ins)| ins).filter_map(|v| regs.exact(v));
        slots && read.clone().any(|r| r == purge::SP) && read.by_ref().filter(|&r| r != purge::SP).count() == 1
    };
    let r = match source {
        Some((r, Some(t))) if t.offset == value.offset && t.size == value.size => r,
        _ if slots => regs.exact(value).or_else(|| {
            ops.iter()
                .filter(|(opc, out, _)| {
                    *opc == OpCode::CPUI_COPY
                        && out.as_ref().is_some_and(|o| o.offset == value.offset && o.size == value.size)
                })
                .find_map(|(_, _, ins)| ins.first().and_then(|v| regs.exact(v)))
        })?,
        _ => regs.exact(value)?,
    };
    (moves || slot()).then_some(r)
}
