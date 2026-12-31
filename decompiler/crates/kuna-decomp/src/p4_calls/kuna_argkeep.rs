//! (kuna) `argkeep` — an argument register a caller loads once and keeps
//! across a call to a local function that never writes it is an argument of
//! the later call that reads it.
//!
//! # The symptom
//!
//! gcc at `-O2` allocates registers across calls to local functions whose
//! clobbers it knows (`-fipa-ra`), so a value a caller loads for one call may
//! be loaded long before it, ahead of a call that leaves the register alone:
//!
//! ```text
//!   if (saved_posix_vars) {              41028  mov  rdi,[saved_posix_vars]
//!     set_posix_options(saved_posix_vars); 41038  call set_posix_options
//!     free(saved_posix_vars);            4103d  mov  edx,0x77
//!   ...                                  41042  lea  rsi,"general.c"
//!                                        41049  call sh_xfree
//! ```
//!
//! kuna printed `sh_xfree();`: the pointer was lost, and with it the two
//! arguments loaded after it. The same shape lost `strxf_xfrmproto(id->proto)`
//! after `xfrm_xfrmproto_is_ro(id->proto)` in iproute2 and `fix_problem(ctx,
//! code, pctx)` after a one-line helper in e2fsprogs, and where the earlier
//! call was printed with the register as one more argument of its own
//! (`sub_2dab0(a2,a1,v1,v4,"pass4: check_ea_inode")`), the value went to the
//! wrong call.
//!
//! # Why the argument is lost
//!
//! `x86-64-gcc.cspec` names `RDI`, `RSI`, `RCX`, `R8` and `R9` neither
//! preserved nor killed, so heritage carries the value across the earlier call
//! through an INDIRECT, and `AncestorRealistic` rejects a register trial whose
//! value reached the call through one: upstream calls it "likely killed by
//! call". [`crate::p4_calls::kuna_calleepreserves::preserved_for_reader`]
//! already lets both bodies speak against that rule, and declined on every one
//! of these: the earlier callee calls other functions, so its one-body walk is
//! incomplete; or it is a leaf that stores nothing, which the body-is-a-body
//! gate refused; or the later callee's own entry walk ran out of budget (bash
//! `sh_xfree` tail-jumps into the allocator) or hands the register on to a
//! callee of its own before reading it.
//!
//! # What has to hold
//!
//! The value is the later call's argument when all of these are shown, and the
//! upstream answer stands otherwise:
//!
//! 1. **The earlier callee never writes the register** ([`leaves_alone`]). A
//!    direct call to a decoded local body, not bound through a PLT stub and
//!    with no explicit effect override. A leaf answers from its own complete
//!    walk; a body that calls others answers from its call tree, read as
//!    [`crate::p4_calls::kuna_callkeep`] reads one
//!    ([`crate::p4_calls::kuna_callkeep::read_register_tree`]): every body
//!    reached through returning direct calls, at most four calls deep and
//!    sixteen bodies in all, every path ending at a return or a known no-return
//!    call, no indirect call or jump, and no body that writes any byte of the
//!    register. Every body must also have done work no stub does (at least two
//!    instructions, and a store or a write of a register other than the stack
//!    pointer and the program counter): a bare `ret` or `endbr64; ret` proves
//!    the same absence, and the datatest corpus stubs callees exactly so.
//! 2. **The later callee reads the register** ([`reader_reads`]). Its entry
//!    walk reads the register's low byte before writing it, for a value that
//!    reaches something other than a store: a variadic callee's register-save
//!    prologue only stores the registers past its named ones, and says
//!    nothing about what a caller put there. A read on an abandoned walk
//!    counts ([`crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead::prefix_reads_low_byte`]):
//!    the walk follows each path from the entry with the set of bytes that path
//!    has written, and a read of a byte not in that set is a read of the
//!    caller's value on a path the callee really takes; the paths the walk
//!    never reached can add reads but cannot take one back. Or the callee hands
//!    the register, unwritten, to a direct call whose target takes it on the
//!    terms `passthrough` reads a forwarder by
//!    ([`crate::p4_calls::kuna_calleedeadarg::reads_through_calls`]).
//!
//! When both hold, the use of the same value as an argument of the earlier
//! call does not count against the later one ([`carried`], read by
//! `checkCallDoubleUse`): both callees read it. And an earlier call whose own
//! complete walk shows it never takes the register gives it up
//! ([`release_carried`]), from the end of its argument list only, so no
//! argument after it moves.
//!
//! # The function itself as the reader
//!
//! Every call gives up the second register of a returned pair (x86-64 `RDX`, PowerPC `r4`)
//! and the scratch registers that pass no argument (i386 `ECX` and `EDX`), so a value kept there was lost for the function too: `mix(mix(a,b),c)`
//! compiles to `call mix; mov %rdx,%rsi; call mix`, and the `mov` read a register that
//! nothing set. If the function reads the register before anything writes it, and the
//! callee [`leaves_alone`] it, the value crosses the call ([`keeps_for_itself`]). It does
//! so through an INDIRECT, like the registers the convention does not mention, so a later
//! call still takes it as an argument only by the evidence above.
//!
//! The trees are read before the pipeline runs, when the callee bytes can be
//! decoded ([`seed`]), and only for the registers a later call could take:
//! a register no op writes on some path from the call to a later direct call
//! whose body reads it.


use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::fspec::{effect_type, FuncCallSpecs};
use crate::funcdata::Funcdata;

/// A call tree's key: the callee entry `(space index, offset)` and the
/// argument register `(space index, offset, size)` it was read for.
pub type TreeKey = (int4, uintb, (int4, u64, int4));

/// How many blocks the forward scan from one call visits, nearest first.
const MAX_SCAN_BLOCKS: usize = 12;

/// How many ops the forward scan from one call reads in all.
const MAX_SCAN_OPS: usize = 160;

/// How many direct calls a path of the forward scan crosses before it ends.
const MAX_SCAN_CALLS: usize = 4;

/// How many INDIRECT links a carried value is followed across.
const MAX_CARRY_LINKS: usize = 8;

/// The general-purpose argument registers of `model`, as
/// `(space index, offset, size)`, in the convention's order.
fn argument_registers(model: &crate::fspec::ProtoModel) -> Vec<(int4, u64, int4)> {
    crate::p4_calls::kuna_passthrough::general_arg_registers(model)
        .into_iter()
        .filter_map(|(a, s)| a.get_space().map(|sp| (sp.get_index(), a.get_offset(), s)))
        .collect()
}

/// The argument registers of `model`, how many they are, and behind them the other
/// registers it says every call gives up. i386 passes nothing in `ECX` and `EDX`, but gcc
/// keeps values there across a call as well: `call r; mov %eax,%edx; call r; or %edx,%eax`.
/// The register a value is returned in, like `EAX`, is the last.
fn given_up_registers(model: &crate::fspec::ProtoModel) -> (Vec<(int4, u64, int4)>, usize) {
    let mut regs = argument_registers(model);
    let arguments = regs.len();
    for killed in model.effect_list().iter().filter(|e| e.get_type() == effect_type::KILLEDBYCALL) {
        let (addr, size) = (killed.get_address(), killed.get_size());
        let Some(space) = addr.get_space().filter(|sp| sp.get_type() == spacetype::IPTR_PROCESSOR) else { continue };
        let (idx, off) = (space.get_index(), addr.get_offset());
        if regs.first().is_none_or(|r| r.0 == idx)
            && !regs.iter().any(|r| r.1 < off + size as u64 && off < r.1 + r.2 as u64)
            && !crate::kuna_rustabi::returned_alone(Some(model), &addr, size)
        {
            regs.push((idx, off, size));
        }
    }
    for returned in model.output_list().into_iter().flat_map(|list| list.get_entry()) {
        let (idx, off, size) = (returned.get_space().get_index(), returned.get_base(), returned.get_size());
        if returned.get_type() == crate::dtype::type_class::TYPECLASS_GENERAL
            && returned.is_first_in_class()
            && returned.get_join_record().is_none()
            && returned.get_space().get_type() == spacetype::IPTR_PROCESSOR
            && regs.first().is_none_or(|r| r.0 == idx)
            && !regs.iter().any(|r| r.1 < off + size as u64 && off < r.1 + r.2 as u64)
        {
            regs.push((idx, off, size));
        }
    }
    (regs, arguments)
}

/// The convention a call is read under: its own model, or the default the
/// call guard gives a call that has none yet.
fn model_of<'a>(data: &'a Funcdata, fc: &'a FuncCallSpecs) -> Option<&'a crate::fspec::ProtoModel> {
    crate::kuna_rustabi::call_model(fc.proto()).or_else(|| data.get_arch().eval_fp_current().map(|m| m.as_ref()))
}

/// The register of `fc`'s convention ([`given_up_registers`]) that holds `[addr, addr+size)`.
fn register_holding(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> Option<(int4, u64, int4)> {
    let sp = addr.get_space()?;
    let (idx, off) = (sp.get_index(), addr.get_offset());
    given_up_registers(model_of(data, fc)?)
        .0
        .into_iter()
        .find(|&(ridx, roff, rsz)| ridx == idx && roff <= off && off + size.max(0) as u64 <= roff + rsz as u64)
}

/// The direct callee entry of `fc` worth reading: a valid entry, not a PLT
/// stub, and no explicit effect override.
fn local_callee(fc: &FuncCallSpecs) -> Option<&Address> {
    let entry = fc.get_entry_address();
    (!entry.is_invalid() && fc.plt_stub().is_none() && !fc.proto().has_effect_override()).then_some(entry)
}

/// Read, for every direct call of `data` whose callee's own walk stopped at a
/// returning call or at its bounds, the call tree of that callee for each argument register a
/// later call may take across it ([`scan_forward`]), and record it on `data`.
pub fn seed(arch: &mut Architecture, data: &mut Funcdata) {
    let userops = crate::kuna_rustabi::probe_user_ops(arch);
    let mut wanted: Vec<(Address, (int4, u64, int4))> = Vec::new();
    let mut carried: Vec<(OpId, Vec<((int4, u64, int4), OpId)>)> = Vec::new();
    let mut untaken: Vec<(Address, (int4, u64, int4))> = Vec::new();
    let mut reads = crate::kuna_fasthash::FxHashMap::default();
    let mut models: Vec<(&crate::fspec::ProtoModel, (Vec<(int4, u64, int4)>, usize))> = Vec::new();
    for i in 0..data.num_calls() {
        let fc = data.get_call_specs(i);
        let Some(entry) = local_callee(fc) else { continue };
        let Some(w) = data.kuna_callee_ret_writes(entry) else { continue };
        if !w.is_complete() && !w.stopped_short() {
            continue;
        }
        let Some(model) = model_of(data, fc) else { continue };
        if !models.iter().any(|(m, _)| std::ptr::eq(*m, model)) {
            models.push((model, given_up_registers(model)));
        }
        let Some((_, (regs, arguments))) = models.iter().find(|(m, _)| std::ptr::eq(*m, model)) else { continue };
        let (regs, arguments) = (regs.clone(), *arguments);
        let found = scan_forward(data, fc.get_op(), &regs, arguments, &mut reads);
        if found.is_empty() {
            continue;
        }
        let mut ask = |e: &Address, r: (int4, u64, int4)| {
            if !untaken.iter().any(|(x, y)| x == e && *y == r) && hands_on(data, e, r) {
                untaken.push((e.clone(), r));
            }
        };
        for &(r, reader) in found.iter().filter(|&&(_, reader)| reader != fc.get_op()) {
            ask(entry, r);
            let later = data.get_call_specs_index(reader).map(|k| data.get_call_specs(k)).and_then(local_callee);
            if let (Some(e2), Some(k)) = (later, regs.iter().position(|&x| x == r)) {
                for &r2 in &regs[k + 1..arguments] {
                    ask(e2, r2);
                }
            }
        }
        if !w.is_complete() {
            for &(r, _) in &found {
                // Most calls return a value that is read. Reading every callee's tree for that
                // register would cost much and prove little.
                let returned = !regs[..arguments].contains(&r)
                    && data.get_arch().manage().get_space(r.0).is_some_and(|space| {
                        let addr = Address::new(std::rc::Rc::clone(space), r.1);
                        crate::kuna_rustabi::returned_alone(Some(model), &addr, r.2)
                    });
                if !returned && !wanted.iter().any(|(e, x)| e == entry && *x == r) {
                    wanted.push((entry.clone(), r));
                }
            }
        }
        carried.push((fc.get_op(), found));
    }
    for (op, regs) in carried {
        for &(_, reader) in regs.iter().filter(|&&(_, reader)| reader != op) {
            data.kuna_add_argkeep_reader(reader);
        }
        data.kuna_set_argkeep_carried(op, regs);
    }
    for (entry, r) in untaken {
        let Some(sp) = entry.get_space() else { continue };
        let key = (sp.get_index(), entry.get_offset(), r);
        let never = match arch.kuna_callkeep.reg_untaken.get(&key) {
            Some(&n) => n,
            None => {
                let n = tree_never_takes(arch, &entry, r, 0, &mut Vec::new());
                arch.kuna_callkeep.reg_untaken.insert(key, n);
                n
            }
        };
        if never {
            data.kuna_set_argkeep_untaken(key);
        }
    }
    for (entry, r) in wanted {
        let Some(sp) = entry.get_space() else { continue };
        let tree = crate::p4_calls::kuna_callkeep::read_register_tree(arch, &entry, userops, r);
        data.kuna_set_argkeep_tree((sp.get_index(), entry.get_offset(), r), tree);
    }
}

/// Does the body at `entry` read the register `r` only by handing it, unwritten,
/// to the direct calls it makes, so that only their bodies can say whether it
/// is taken ([`tree_never_takes`])? Its own walk answers every other case.
fn hands_on(data: &Funcdata, entry: &Address, (idx, off, size): (int4, u64, int4)) -> bool {
    let Some(dead) = data.kuna_callee_entry_dead(entry) else { return false };
    let Some(space) = data.get_arch().manage().get_space(idx) else { return false };
    let addr = Address::new(std::rc::Rc::clone(space), off);
    dead.answers() && dead.never_takes_but_handed(&addr, size).is_some_and(|h| !h.is_empty())
}

/// Does the body at `entry` never take the register `r` (no path reads it
/// before writing it, and none leaves for code the walk does not read with it
/// unwritten), where a path that hands it unwritten to a direct call is
/// answered by that call's body in turn, at most
/// [`crate::p4_calls::kuna_callkeep::MAX_TREE_DEPTH`] calls deep and
/// [`crate::p4_calls::kuna_callkeep::MAX_TREE_BODIES`] bodies in all? A body
/// already on the way (recursion) answers no.
fn tree_never_takes(
    arch: &mut Architecture,
    entry: &Address,
    (idx, off, size): (int4, u64, int4),
    depth: u32,
    seen: &mut Vec<(int4, u64)>,
) -> bool {
    let Some(key) = entry.get_space().map(|sp| (sp.get_index(), entry.get_offset())) else { return false };
    if seen.contains(&key) || seen.len() >= crate::p4_calls::kuna_callkeep::MAX_TREE_BODIES {
        return false;
    }
    seen.push(key);
    let Some(space) = arch.manage().get_space(idx).cloned() else { return false };
    let addr = Address::new(space, off);
    let Some(dead) = crate::p4_calls::kuna_calleedeadarg::probe_cached(arch, entry, idx) else { return false };
    if !dead.answers() {
        return false;
    }
    let Some(handed) = dead.never_takes_but_handed(&addr, size) else { return false };
    if !handed.is_empty() && depth >= crate::p4_calls::kuna_callkeep::MAX_TREE_DEPTH {
        return false;
    }
    handed.iter().all(|t| tree_never_takes(arch, t, (idx, off, size), depth + 1, seen))
}

/// The registers of `regs` that some path from the call `call` carries, unwritten by any
/// op of this function, to an op of this function that reads them, each with `call`
/// itself, and the first `arguments` of them also to a later direct call whose callee
/// reads them ([`reader_reads`]), each with that call. A path goes on past a
/// call that reads the register, since the value may cross it to the next one,
/// and ends past [`MAX_SCAN_CALLS`] calls. The raw p-code is read before heritage: the
/// ops after the call in its block, then the blocks after it, each path ending
/// at an indirect call, a user op, a return or an indirect jump, within
/// [`MAX_SCAN_BLOCKS`] blocks and [`MAX_SCAN_OPS`] ops.
fn scan_forward(
    data: &Funcdata,
    call: OpId,
    regs: &[(int4, u64, int4)],
    arguments: usize,
    reads: &mut crate::kuna_fasthash::FxHashMap<(OpId, usize), bool>,
) -> Vec<((int4, u64, int4), OpId)> {
    let mut found: Vec<((int4, u64, int4), OpId)> = Vec::new();
    let all: u32 = if regs.len() >= 32 { u32::MAX } else { (1u32 << regs.len()) - 1 };
    let reg_space = regs.first().map_or(-1, |r| r.0);
    let mut work: std::collections::VecDeque<(Option<OpId>, u32, usize)> =
        std::collections::VecDeque::from([(next_in_block(data, call), all, 0)]);
    let mut seen_blocks: Vec<crate::context::BlockId> = Vec::with_capacity(MAX_SCAN_BLOCKS);
    let mut budget = MAX_SCAN_OPS;
    while let Some((mut cur, mut live, mut crossed)) = work.pop_front() {
        let mut last = call;
        while let Some(op) = cur {
            if live == 0 || budget == 0 {
                break;
            }
            budget -= 1;
            last = op;
            let Some(o) = data.obank().get(op) else { break };
            match o.code() {
                OpCode::CPUI_CALL => {
                    if let Some(fc) = data.get_call_specs_index(op).map(|i| data.get_call_specs(i)) {
                        for k in 0..arguments.min(32) {
                            if live & (1 << k) == 0 {
                                continue;
                            }
                            let takes = *reads.entry((op, k)).or_insert_with(|| {
                                let (idx, off, sz) = regs[k];
                                data.get_arch().manage().get_space(idx).is_some_and(|space| {
                                    reader_reads(data, fc, &Address::new(std::rc::Rc::clone(space), off), sz)
                                })
                            });
                            if takes && !found.contains(&(regs[k], op)) {
                                found.push((regs[k], op));
                            }
                        }
                    }
                    crossed += 1;
                    if crossed >= MAX_SCAN_CALLS {
                        live = 0;
                    }
                }
                OpCode::CPUI_CALLIND | OpCode::CPUI_CALLOTHER | OpCode::CPUI_RETURN | OpCode::CPUI_BRANCHIND => {
                    live = 0;
                    break;
                }
                _ => {
                    for (k, &reg) in regs.iter().enumerate().take(32) {
                        if live & (1 << k) != 0 && uses(data, op, reg) && !found.contains(&(reg, call)) {
                            found.push((reg, call));
                        }
                    }
                }
            }
            if let Some(out) = o.get_out().and_then(|v| data.vbank().get(v)) {
                if out.get_space().get_index() == reg_space {
                    let (ooff, oend) = (out.get_offset(), out.get_offset() + out.get_size().max(0) as u64);
                    for (k, &(_, off, sz)) in regs.iter().enumerate().take(32) {
                        if off < oend && ooff < off + sz as u64 {
                            live &= !(1 << k);
                        }
                    }
                }
            }
            cur = next_in_block(data, op);
        }
        if live == 0 || budget == 0 {
            continue;
        }
        let Some(parent) = data.obank().get(last).and_then(|o| o.get_parent()) else { continue };
        let block = data.bblocks_ref().block(parent);
        for k in 0..block.size_out() {
            let next = block.get_out(k);
            if seen_blocks.len() >= MAX_SCAN_BLOCKS || seen_blocks.contains(&next) {
                continue;
            }
            seen_blocks.push(next);
            let head = match data.bblocks_ref().block(next).kind() {
                crate::block::BlockKind::Basic(bd) => bd.op_head,
                _ => None,
            };
            work.push_back((head, live, crossed));
        }
    }
    found
}

/// Does the op `op` read a byte of the register `(idx, off, size)` for a result that
/// depends on it? `xor %edx,%edx` does not.
fn uses(data: &Funcdata, op: OpId, (idx, off, size): (int4, u64, int4)) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    let input = |i: int4| o.get_in(i).and_then(|v| data.vbank().get(v));
    let same = |a: &crate::varnode::Varnode, b: &crate::varnode::Varnode| {
        a.get_size() == b.get_size() && a.get_addr() == b.get_addr()
    };
    if matches!(o.code(), OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB)
        && input(0).zip(input(1)).is_some_and(|(a, b)| same(a, b))
    {
        return false;
    }
    (0..o.num_input()).filter_map(input).any(|v| {
        v.get_space().get_index() == idx
            && v.get_offset() < off + size as u64
            && off < v.get_offset() + v.get_size().max(0) as u64
    })
}

/// The op after `op` in its basic block, `None` at the block's end.
fn next_in_block(data: &Funcdata, op: OpId) -> Option<OpId> {
    data.obank().get(op).and_then(|o| o.basic_neighbours().1)
}

/// Does the direct call `fc` provably leave `[addr, addr+size)` alone: its
/// callee is a decoded local body that never writes a byte of it, read whole
/// as a leaf or as its call tree, every body of which did work no stub does?
pub fn leaves_alone(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    if !addr.get_space().is_some_and(|sp| sp.get_type() == spacetype::IPTR_PROCESSOR) {
        return false;
    }
    let Some(entry) = local_callee(fc) else { return false };
    let Some(w) = data.kuna_callee_ret_writes(entry) else { return false };
    let model = crate::kuna_rustabi::call_model(fc.proto());
    if w.is_complete() {
        return w.proves_untouched_for(model, addr, size)
            && crate::p4_calls::kuna_callkeep::did_work(data.get_arch().manage(), w);
    }
    let (Some(sp), Some(reg)) = (entry.get_space(), register_holding(data, fc, addr, size)) else { return false };
    data.kuna_argkeep_tree(&(sp.get_index(), entry.get_offset(), reg))
        .is_some_and(|t| t.is_complete() && t.proves_untouched_for(model, addr, size))
}

/// Does the direct call `fc` keep `[addr, addr+size)`, which the convention
/// says it kills, for a later call that reads it: a path carries the register
/// from `fc` unwritten to a call whose callee reads it ([`seed`]), and `fc`'s
/// callee [`leaves_alone`] it?
///
/// The register the convention kills and also passes an argument in (x86-64
/// gcc's `RDX`, the second half of a returned pair) is given up at every call
/// whatever the callee does, and a value kept there across one call reached the
/// next as a value no op defines. A value-returning callee's own write proof
/// does not keep such a register ([`crate::p4_calls::kuna_calleeretpreserves`]),
/// since one kept for no reader is an argument the next call does not take;
/// here the reader is shown.
pub fn keeps_for_reader(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let Some(reg) = register_holding(data, fc, addr, size) else { return false };
    data.kuna_argkeep_carried(fc.get_op()).iter().any(|&(r, reader)| r == reg && reader != fc.get_op())
        && !crate::p4_calls::kuna_callkeep::is_tail_call(data, fc)
        && leaves_alone(data, fc, addr, size)
}

/// Does the direct call `fc` keep `[addr, addr+size)`, which the convention says it
/// kills, for this function: a path from `fc` reads the register before writing it
/// ([`seed`]), and `fc`'s callee [`leaves_alone`] it? A register that both passes the first
/// argument and returns a value by itself, like `X0`, still holds the call's result: a
/// callee that leaves it alone may return its argument. In i386 `EAX` it returns nothing.
pub fn keeps_for_itself(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let Some(reg) = register_holding(data, fc, addr, size) else { return false };
    data.kuna_argkeep_carried(fc.get_op()).contains(&(reg, fc.get_op()))
        && !model_of(data, fc).is_some_and(|model| {
            crate::kuna_rustabi::returned_alone(Some(model), addr, size) && argument_registers(model).contains(&reg)
        })
        && !crate::p4_calls::kuna_callkeep::is_tail_call(data, fc)
        && leaves_alone(data, fc, addr, size)
}

/// Does the INDIRECT `indop` carry a value to the RETURN `reader` past a call that
/// [`keeps_for_itself`] its register? `mov $2,%eax; call get_pc_thunk; ret` returns 2.
pub fn kept_for_return(data: &Funcdata, indop: OpId, reader: OpId) -> bool {
    if data.obank().get(reader).is_none_or(|o| o.code() != OpCode::CPUI_RETURN) {
        return false;
    }
    let Some((out, iop)) = data.obank().get(indop).and_then(|o| Some((o.get_out()?, o.get_in(1)?))) else {
        return false;
    };
    let Some(iop) = data.vbank().get(iop).filter(|v| v.get_space().get_type() == spacetype::IPTR_IOP) else {
        return false;
    };
    let call = OpId::from(slotmap::KeyData::from_ffi(iop.get_offset()));
    let Some(fc) = data.get_call_specs_index(call).map(|i| data.get_call_specs(i)) else { return false };
    data.vbank().get(out).is_some_and(|v| keeps_for_itself(data, fc, &v.get_addr(), v.get_size()))
}

/// Did the pre-pipeline scan find the call `reader` reading the argument
/// register that holds `[addr, addr+size)` past the call `call` ([`seed`])?
/// Every proof that a value crosses `call` for `reader` needs both bodies the
/// scan asks about, so a pair it did not record has none.
pub fn scanned_to(data: &Funcdata, call: OpId, addr: &Address, size: int4, reader: OpId) -> bool {
    let carried = data.kuna_argkeep_carried(call);
    if carried.is_empty() {
        return false;
    }
    let Some(fc) = data.get_call_specs_index(call).map(|i| data.get_call_specs(i)) else { return false };
    let Some(reg) = register_holding(data, fc, addr, size) else { return false };
    carried.iter().any(|&(r, later)| r == reg && later == reader)
}

/// Does the direct call `fc`'s callee read `[addr, addr+size)` as its own
/// input: its entry walk reads the low byte before writing it, for a value
/// that reaches something other than a store, on a walk that finished or on
/// the paths an abandoned one had decoded; or, reading nothing of it itself,
/// it hands it unwritten to a direct call whose target takes it?
pub fn reader_reads(data: &Funcdata, fc: &FuncCallSpecs, addr: &Address, size: int4) -> bool {
    let Some(entry) = local_callee(fc) else { return false };
    let Some(dead) = data.kuna_callee_entry_dead(entry) else { return false };
    dead.prefix_reads_low_byte(addr, size)
        || (!dead.proves_read(addr, size)
            && data.kuna_callee_entry_through(entry).is_some_and(|t| t.proves_input(addr, size)))
}

/// Does the value `vn`, read by the direct call `call` in `[addr, addr+size)`,
/// reach a later direct call (`reader`, or any when `None`) as its argument in
/// the same register? Returns the reader it reached.
///
/// Across a call that may write the register, heritage carries the value
/// through an INDIRECT, and each one on the way must pass
/// [`crate::p4_calls::kuna_calleepreserves::preserved_for_reader_strictly`]
/// for the reader. A register the convention kills that [`keeps_for_reader`] kept
/// has no INDIRECT at all: the reader [`seed`] found for it reads `vn` itself,
/// its callee [`reader_reads`] the register, and `call`'s callee
/// [`leaves_alone`] it.
pub fn carried(
    data: &Funcdata,
    call: OpId,
    vn: VarnodeId,
    addr: &Address,
    size: int4,
    reader: Option<OpId>,
) -> Option<OpId> {
    if data.kuna_argkeep_carried(call).is_empty() {
        return None;
    }
    let Some(c) = data.obank().get(call) else { return None };
    let at = c.get_addr().clone();
    let firsts: Vec<OpId> = data
        .obank()
        .iter_at(&at)
        .map(|(_, id)| id)
        .filter(|&id| indirect_at(data, id, call) && output_overlaps(data, id, addr, size))
        .collect();
    for first in firsts {
        if let Some(r) = carried_from(data, first, reader) {
            return Some(r);
        }
    }
    let reg = data.get_call_specs_index(call).and_then(|i| register_holding(data, data.get_call_specs(i), addr, size))?;
    let fc = data.get_call_specs(data.get_call_specs_index(call)?);
    data.kuna_argkeep_carried(call).iter().filter(|&&(_, later)| later != call).find_map(|&(r, later)| {
        let reads_vn = data.obank().get(later).is_some_and(|o| o.get_slot(vn) >= 1);
        let fc2 = data.get_call_specs_index(later).map(|i| data.get_call_specs(i))?;
        (r == reg
            && reader.is_none_or(|x| x == later)
            && reads_vn
            && reader_reads(data, fc2, addr, size)
            && leaves_alone(data, fc, addr, size))
            .then_some(later)
    })
}

/// [`carried`] from the INDIRECT `first`: the chain of INDIRECTs its output
/// runs through, to a direct call that reads it.
fn carried_from(data: &Funcdata, first: OpId, reader: Option<OpId>) -> Option<OpId> {
    let mut links = vec![first];
    let mut todo = vec![first];
    while let Some(link) = todo.pop() {
        let out = data.obank().get(link)?.get_out()?;
        for d in data.vbank().get(out)?.descend_iter() {
            let Some(o) = data.obank().get(d) else { continue };
            match o.code() {
                OpCode::CPUI_CALL if reader.is_none_or(|r| r == d) => {
                    if o.get_slot(out) >= 1
                        && links
                            .iter()
                            .all(|&l| crate::p4_calls::kuna_calleepreserves::preserved_for_reader_strictly(data, l, d))
                    {
                        return Some(d);
                    }
                }
                OpCode::CPUI_INDIRECT
                    if !o.is_indirect_creation() && o.get_in(0) == Some(out) && links.len() < MAX_CARRY_LINKS =>
                {
                    links.push(d);
                    todo.push(d);
                }
                _ => {}
            }
        }
    }
    None
}

/// Does the call `reader` have a value for every argument register its
/// convention puts before `[addr, addr+size)`: one this function writes, or one
/// carried to it across earlier calls the argkeep evidence lets it through?
/// Only then does a register an earlier call gives up reach `reader`'s list,
/// which ends at the first register it has no value for.
fn fills_before(data: &Funcdata, reader: OpId, addr: &Address, size: int4) -> bool {
    let Some(fc) = data.get_call_specs_index(reader).map(|i| data.get_call_specs(i)) else { return false };
    let Some(o) = data.obank().get(reader) else { return false };
    let Some(model) = model_of(data, fc) else { return false };
    let regs = argument_registers(model);
    let Some(sp) = addr.get_space() else { return false };
    let Some(k) = regs.iter().position(|&(i, off, sz)| {
        i == sp.get_index() && off <= addr.get_offset() && addr.get_offset() < off + sz as u64
    }) else {
        return false;
    };
    regs[..k].iter().all(|&(idx, off, sz)| {
        (1..o.num_input()).filter_map(|j| o.get_in(j)).any(|v| {
            data.vbank().get(v).is_some_and(|x| {
                x.get_space().get_index() == idx
                    && x.get_offset() < off + sz as u64
                    && off < x.get_offset() + x.get_size().max(0) as u64
                    && written_for(data, v, reader)
            })
        })
    })
}

/// Is `vn`, read by the call `reader`, a value this function wrote, carried to
/// `reader` only across INDIRECTs that pass
/// [`crate::p4_calls::kuna_calleepreserves::preserved_for_reader_strictly`]?
fn written_for(data: &Funcdata, mut vn: VarnodeId, reader: OpId) -> bool {
    for _ in 0..MAX_CARRY_LINKS {
        let Some(v) = data.vbank().get(vn) else { return false };
        if v.is_constant() {
            return true;
        }
        let Some(def) = v.get_def() else { return false };
        let Some(o) = data.obank().get(def) else { return false };
        if o.code() != OpCode::CPUI_INDIRECT {
            return true;
        }
        if o.is_indirect_creation() || !crate::p4_calls::kuna_calleepreserves::preserved_for_reader_strictly(data, def, reader) {
            return false;
        }
        let Some(next) = o.get_in(0) else { return false };
        vn = next;
    }
    false
}

/// Does the output of `op` overlap `[addr, addr+size)`?
fn output_overlaps(data: &Funcdata, op: OpId, addr: &Address, size: int4) -> bool {
    data.obank()
        .get(op)
        .and_then(|o| o.get_out())
        .and_then(|v| data.vbank().get(v))
        .is_some_and(|v| v.intersects_range(addr, size))
}

/// Is `op` a non-creation INDIRECT guarding the call `call`?
fn indirect_at(data: &Funcdata, op: OpId, call: OpId) -> bool {
    let Some(o) = data.obank().get(op).filter(|o| o.code() == OpCode::CPUI_INDIRECT && !o.is_indirect_creation()) else {
        return false;
    };
    o.get_in(1)
        .and_then(|i| data.vbank().get(i))
        .filter(|i| i.get_space().get_type() == spacetype::IPTR_IOP)
        .is_some_and(|i| OpId::from(slotmap::KeyData::from_ffi(i.get_offset())) == call)
}

/// Give up, at the call spec `idx`, the active register trials at the end of
/// its argument list whose callee's call tree never takes them
/// ([`crate::p4_calls::kuna_calleedeadarg::CalleeEntryDead::never_takes`], or
/// [`tree_never_takes`] past the calls it makes): the value is [`carried`] to a
/// later call that reads it and has a value for every register before it
/// ([`fills_before`]), so the later call's list reaches it; or the list is one
/// this fix extended ([`extends`]).
///
/// The second case is the first one's other end. A list that was cut at a
/// register lost across an earlier call ends there no more, and the registers
/// after the last argument may hold what the caller left there for itself
/// (gcc keeps a value across a call that does not write it: `mov %eax,%ecx;
/// call take3; add %ecx,%eax`), which the list would now reach although the
/// callee never reads it.
///
/// Only from the end, so no argument after one moves: the highest active
/// register trial first, and the next below it only once that one is gone.
pub fn release_carried(data: &mut Funcdata, idx: int4) {
    let (op, positions, carries_in) = {
        let fc = data.get_call_specs(idx);
        let op = fc.get_op();
        if data.kuna_argkeep_carried(op).is_empty() && !data.kuna_argkeep_is_reader(op) {
            return;
        }
        if !data.obank().get(op).is_some_and(|o| !o.is_dead() && o.code() == OpCode::CPUI_CALL) {
            return;
        }
        let Some(entry) = local_callee(fc) else { return };
        let Some(dead) = data.kuna_callee_entry_dead(entry).filter(|d| d.answers()) else { return };
        let Some(model) = model_of(data, fc) else { return };
        let regs = argument_registers(model);
        let active = fc.active_input();
        let mut positions: Vec<(usize, int4, bool)> = Vec::new();
        let mut carries_in = false;
        for i in 0..active.get_num_trials() {
            let t = active.get_trial(i);
            if !t.is_active() {
                continue;
            }
            let a = t.get_address();
            let Some(sp) = a.get_space() else { return };
            if sp.get_type() != spacetype::IPTR_PROCESSOR {
                return;
            }
            let Some(k) = regs.iter().position(|&(ridx, roff, rsz)| {
                ridx == sp.get_index() && roff <= a.get_offset() && a.get_offset() < roff + rsz as u64
            }) else {
                return;
            };
            carries_in |= data.obank().get(op).and_then(|o| o.get_in(t.get_slot())).is_some_and(|v| extends(data, op, v));
            let key = (entry.get_space().map_or(-1, |sp| sp.get_index()), entry.get_offset(), regs[k]);
            let untaken = dead.never_takes(a, t.get_size()) || data.kuna_argkeep_untaken(&key);
            positions.push((k, i, untaken));
        }
        positions.sort_by(|x, y| y.0.cmp(&x.0));
        (op, positions, carries_in)
    };
    for (_, i, untaken) in positions {
        if !untaken {
            return;
        }
        let slot = data.get_call_specs(idx).active_input().get_trial(i).get_slot();
        let Some(vn) = data.obank().get(op).and_then(|o| o.get_in(slot)) else { return };
        let (addr, size) = {
            let t = data.get_call_specs(idx).active_input().get_trial(i);
            (t.get_address().clone(), t.get_size())
        };
        let handed = carried(data, op, vn, &addr, size, None).is_some_and(|r| fills_before(data, r, &addr, size));
        if !handed && !carries_in {
            return;
        }
        data.get_call_specs_mut(idx).get_active_input().get_trial_mut(i).mark_no_use();
        let size = data.vbank().get(vn).map_or(1, |v| v.get_size());
        let zero = data.new_constant(size, 0);
        let _ = data.op_set_input(op, zero, slot);
    }
}

/// Does the value `vn` reach the call `call` across an earlier call that only
/// the argkeep evidence lets it through
/// ([`crate::p4_calls::kuna_calleepreserves::preserved_only_by_argkeep`]): is
/// this an argument list the fix extended past where it used to end? The
/// INDIRECTs above `vn` are followed through their inputs, at most
/// [`MAX_CARRY_LINKS`] of them.
fn extends(data: &Funcdata, call: OpId, vn: VarnodeId) -> bool {
    let mut cur = vn;
    for _ in 0..MAX_CARRY_LINKS {
        let Some(def) = data.vbank().get(cur).and_then(|v| v.get_def()) else { return false };
        let Some(o) = data.obank().get(def).filter(|o| o.code() == OpCode::CPUI_INDIRECT && !o.is_indirect_creation()) else {
            return false;
        };
        if crate::p4_calls::kuna_calleepreserves::preserved_only_by_argkeep(data, def, call) {
            return true;
        }
        let Some(next) = o.get_in(0) else { return false };
        cur = next;
    }
    false
}

#[cfg(test)]
#[path = "kuna_argkeep/tests.rs"]
mod tests;
