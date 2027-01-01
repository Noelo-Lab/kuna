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

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;

use crate::architecture::Architecture;
use crate::kuna_fasthash::FxHashSet as HashSet;
use crate::p4_calls::kuna_calleepurge as purge;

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
    let found = walk(arch, entry, through);
    arch.kuna_callee_purge.borrow_mut().may_read.insert(key, found);
    found
}

fn walk(arch: &Architecture, entry: &Address, through: u8) -> u8 {
    let (Some(space), Some(regs)) = (entry.get_space().cloned(), purge::registers(arch)) else { return ALL };
    let at = |offset: uintb| Address::new(space.clone(), offset);
    let fixed = |v: &VarnodeData| {
        v.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR && s.get_index() != regs.space)
    };
    let (mut found, mut saves, mut writes) = (0u8, 0u8, 0u8);
    let mut seen: HashSet<(uintb, u8, u8)> = HashSet::default();
    // (instruction, registers written, callee-saved registers pushed)
    let mut work = vec![(entry.get_offset(), 0u8, 0u8)];
    while let Some((pc, mut written, mut pushed)) = work.pop() {
        if (found | written) & ALL == ALL || !seen.insert((pc, written, pushed)) {
            continue;
        }
        if seen.len() > STEPS {
            return ALL;
        }
        let Some(insn) = purge::decode(arch, &space, pc) else { continue };
        let mut falls = true;
        let mut call = None;
        let mut calls = false;
        let push = pushed_register(&insn.0, &regs);
        for (opc, out, ins) in &insn.0 {
            let same = matches!(opc, OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB)
                && ins.len() == 2
                && ins[0].offset == ins[1].offset
                && ins[0].size == ins[1].size
                && regs.exact(&ins[0]).is_some();
            if !same {
                for v in ins {
                    for r in regs.exact(v).into_iter().chain(regs.partial(v)) {
                        let bit = BITS[r] & !written;
                        if push == Some(r) && bit & !SCRATCH != 0 && pushed & bit == 0 {
                            pushed |= bit;
                            saves |= bit;
                        } else if push != Some(r) || bit & SCRATCH != 0 || pushed & bit != 0 {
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
                        work.push((t, written, pushed));
                        falls = false;
                    }
                }
                OpCode::CPUI_CBRANCH => {
                    work.extend(ins.first().and_then(far).map(|t| (t, written, pushed)));
                }
                OpCode::CPUI_CALL => (calls, call) = (true, ins.first().and_then(far)),
                OpCode::CPUI_CALLIND => calls = true,
                OpCode::CPUI_BRANCHIND => {
                    // A table the walk does not read. A jump through a fixed
                    // slot is an import's.
                    let register = |v: &VarnodeData| regs.exact(v).is_some();
                    let slot = insn.0.iter().flat_map(|(_, _, ins)| ins).find(|v| fixed(v));
                    if insn.0.iter().any(|(_, _, ins)| ins.iter().any(register)) {
                        found |= ALL & !written;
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
        }
        if calls {
            match call.map(at) {
                // A frame helper hands ECX and EDX on.
                Some(callee) if purge::moves_stack(arch, &callee) => {
                    found |= BITS[0] & !written;
                    written |= BITS[0];
                }
                Some(callee) => {
                    if crate::kuna_calleereginputs::callee_register_model(arch, &callee).is_some() {
                        found |= SCRATCH & !written;
                    }
                    if through > 0 && ALL & !written & !found != 0 {
                        found |= may_read(arch, &callee, through - 1) & !written;
                    }
                    written |= SCRATCH;
                }
                // `this` in ECX.
                None => {
                    found |= SCRATCH & !written;
                    written |= SCRATCH;
                }
            }
        }
        if falls {
            work.push((pc.wrapping_add(insn.1.max(1)), written, pushed));
        }
    }
    found | saves & !writes
}

/// The general register a `push` instruction stores.
fn pushed_register(
    ops: &[(OpCode, Option<VarnodeData>, Vec<VarnodeData>)],
    regs: &purge::Regs,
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
    let r = match source {
        Some((r, Some(t))) if t.offset == value.offset && t.size == value.size => r,
        _ => regs.exact(value)?,
    };
    moves.then_some(r)
}
