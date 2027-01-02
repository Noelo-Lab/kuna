//! (kuna `slotbarrier`) Heritage guards for a stack slot whose address escaped,
//! where another thread or the kernel can write it.
//!
//! A user operation has no effect on storage besides its own output
//! (`Heritage::call_op_indirect_effect`), so a slot stored before a system call,
//! a memory barrier or a locked instruction reads back as the stored value, even
//! when its address was handed out: `s = 1; while (s == 1) futex(&s);` prints
//! `while( true )` and what follows the loop is lost.
//!
//! [`barrier_ops`] lists the operations at which another agent's write can
//! become visible, by the user-op names the processor specs declare
//! ([`BARRIERS`]). Any other user operation (vector, crypto, floating point,
//! `cpuid`) stays without effect. [`polls`] covers a wait the machine code does
//! not mark: a loop that rereads a slot it never writes and leaves on that
//! value alone. A compiler that knew the slot to be private would have read it
//! once in front of the loop, so the source asked for the reread. The read of a
//! load-linked or of an atomic read-modify-write is shared too, and most specs
//! lift it to a plain LOAD: [`seed`] finds those by mnemonic.
//!
//! A barrier gets one INDIRECT per slot, as a call does. A shared read has no
//! operation to hang one on that later passes keep, so its INDIRECT, in front of
//! the read, names itself as its cause ([`guard_reads`], [`is_spontaneous`]).
//! Only a slot some address that left the function can reach is guarded
//! ([`super::kuna_slotescape`]).

use std::collections::BTreeSet;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;

use super::kuna_slotescape::Published;
use super::kuna_slotuse::{overlaps, SlotUse};
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};
use crate::userop::UserOpManage;
use crate::varnode::Varnode;

/// What `option slotbarrier` guards an escaped stack slot at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum SlotBarrierMode {
    /// Nothing but calls, as upstream.
    Off,
    /// System calls, memory barriers and atomic instructions.
    Sync,
    /// Those and the reads of a loop that only polls the slot.
    #[default]
    Poll,
}

impl SlotBarrierMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SlotBarrierMode::Off => "off",
            SlotBarrierMode::Sync => "sync",
            SlotBarrierMode::Poll => "poll",
        }
    }

    /// Parse an `option slotbarrier` value.
    pub fn parse(p1: &str) -> KunaResult<(SlotBarrierMode, String)> {
        let mode = match p1 {
            "off" => SlotBarrierMode::Off,
            "sync" => SlotBarrierMode::Sync,
            "poll" => SlotBarrierMode::Poll,
            other => {
                return Err(KunaError::parse(format!(
                    "Unknown slotbarrier value: {other} (expected off|sync|poll)"
                )))
            }
        };
        Ok((mode, format!("Escaped stack slot barriers set to {}", mode.as_str())))
    }
}

/// What a barrier user operation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Barrier {
    /// The kernel may write any slot it has the address of.
    SystemCall,
    /// A fence or a wait: what other agents wrote before is visible behind it.
    Fence,
    /// The start and the end of an x86 locked instruction, which works on one
    /// object of its own.
    Lock,
}

/// The user operations, over every processor spec, at which memory another
/// thread, an interrupt handler or the kernel wrote can become visible. The
/// second half of a store-exclusive is left out: it fails if another agent
/// wrote the slot since the load, so nothing changes there. An instruction
/// barrier is left out too, except PowerPC's `isync`, the usual end of an
/// acquire.
const BARRIERS: &[(Barrier, &[&str])] = &[
    (Barrier::SystemCall, &[
        "syscall", "sysenter", "CallSupervisor", "CallHyperVisor", "CallSecureMonitor", "software_interrupt",
        "software_hvc", "software_smc", "secureMonitorCall", "ecall", "hvcl", "trap0", "TrapAlways", "sw_trap",
        "__m68k_trap",
    ]),
    (Barrier::Lock, &["LOCK", "UNLOCK"]),
    (Barrier::Fence, &[
        // x86
        "mwait", "mwaitx",
        // AArch64
        "DataMemoryBarrier", "DataSynchronizationBarrier", "LOAcquire", "LORelease", "WaitForEvent",
        "WaitForInterrupt", "Yield",
        // ARM
        "HintYield", "coproc_moveto_Data_Memory_Barrier", "coproc_moveto_Data_Synchronization",
        "coproc_moveto_Wait_for_interrupt", "coproc_movefrom_Data_Memory_Barrier",
        "coproc_movefrom_Data_Synchronization", "coproc_movefrom_Wait_for_interrupt",
        // MIPS
        "SYNC", "synch", "wait", "yield", "lockload", "octeon_sync", "octeon_synciobdma", "octeon_syncw",
        "octeon_syncws", "octeon_syncs", "octeon_sync_unknown",
        // PowerPC
        "sync", "memoryBarrier", "enforceInOrderExecutionIO", "instructionSynchronize", "waitOp",
        // RISC-V, LoongArch
        "fence", "wfi", "dbar", "idle",
        // Hexagon, TriCore, Xtensa, SuperH, V850, NDS32, AVR32
        "barrier", "syncht", "dmsyncht", "pause", "dsync", "memw", "extw", "acquire", "release", "s32c1i", "waiti",
        "SynchronizeDataOperation", "sleep", "__synchronize", "__halt", "dsb", "msync", "SynchMemory", "doSleep",
    ]),
];

/// The [`BARRIERS`] the loaded spec declares, by user-op index. One a compiler
/// spec gives its own p-code is left out: that p-code is the effect.
pub fn userop_ids(userops: &UserOpManage, mode: SlotBarrierMode) -> Vec<(uint4, Barrier)> {
    if mode == SlotBarrierMode::Off {
        return Vec::new();
    }
    BARRIERS
        .iter()
        .flat_map(|(kind, names)| names.iter().map(|name| (*kind, *name)))
        .filter_map(|(kind, name)| Some((kind, userops.get_op_by_name(name.as_bytes())?)))
        .filter(|(_, u)| u.get_inject_id().is_none())
        .map(|(kind, u)| (u.get_index() as uint4, kind))
        .collect()
}

/// The processors whose specs lift an atomic read to a plain LOAD. x86 marks
/// its own with `LOCK`.
const PLAIN_ATOMICS: &[&str] = &["ARM:", "AARCH64:", "MIPS:", "PowerPC:", "RISCV:", "Loongarch:", "sparc:"];

/// Load-linked mnemonics, in front of any width or ordering suffix.
const LOAD_LINKED: &[&str] = &[
    "ll", "lr.", "ldrex", "ldaex", "ldxr", "ldxp", "ldaxr", "ldaxp", "lbarx", "lharx", "lwarx", "ldarx", "lqarx",
];

/// Mnemonics of the instructions that read and write one address atomically, in
/// front of any suffix.
const READ_MODIFY_WRITE: &[&str] = &[
    "am", "cas", "swp", "swap", "ldstub", "ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin",
];

/// Record the instructions of the freshly lifted `fd` that read memory
/// atomically. Only a function where some instruction stores and also loads,
/// branches or returns a constant success, as an atomic read-modify-write and a
/// store-conditional do, has its LOADs' instructions printed.
pub fn seed(arch: &Architecture, fd: &mut Funcdata) {
    fd.atomic_reads.clear();
    if fd.get_arch().slot_barrier == SlotBarrierMode::Off || !PLAIN_ATOMICS.iter().any(|a| arch.archid.starts_with(a)) {
        return;
    }
    let mut stores: BTreeSet<Address> = BTreeSet::new();
    let mut loads: BTreeSet<Address> = BTreeSet::new();
    let mut others: BTreeSet<Address> = BTreeSet::new();
    for op in fd.obank().iter_alive().filter_map(|id| fd.obank().get(id)) {
        match op.code() {
            OpCode::CPUI_STORE => stores.insert(op.get_addr().clone()),
            OpCode::CPUI_LOAD => loads.insert(op.get_addr().clone()),
            OpCode::CPUI_CBRANCH => others.insert(op.get_addr().clone()),
            OpCode::CPUI_COPY if op.get_in(0).and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.is_constant()) => {
                others.insert(op.get_addr().clone())
            }
            _ => false,
        };
    }
    if !stores.iter().any(|at| loads.contains(at) || others.contains(at)) {
        return;
    }
    let atomic = |at: &Address| {
        let (mut mnemonic, mut body) = (String::new(), String::new());
        if arch.translate().print_assembly_into(at, &mut mnemonic, &mut body).is_err() {
            return false;
        }
        let mnemonic = mnemonic.to_ascii_lowercase();
        let names = if stores.contains(at) { READ_MODIFY_WRITE } else { LOAD_LINKED };
        names.iter().any(|name| mnemonic.starts_with(name))
    };
    fd.atomic_reads = loads.iter().filter(|at| atomic(at)).cloned().collect();
}

/// The kind of barrier `op` is, if it is one.
fn barrier(fd: &Funcdata, op: OpId) -> Option<Barrier> {
    let op = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_CALLOTHER && !o.is_dead())?;
    let id = fd.vbank().get(op.get_in(0)?)?.get_offset() as uint4;
    fd.get_arch().slot_barrier_userops.iter().find(|(at, _)| *at == id).map(|&(_, kind)| kind)
}

fn is_barrier(fd: &Funcdata, op: OpId) -> bool {
    barrier(fd, op).is_some()
}

/// Every [`BARRIERS`] operation of the function that `memory_ops` does not
/// guard already.
fn barrier_ops(fd: &Funcdata, memory_ops: &[OpId]) -> Vec<OpId> {
    if fd.get_arch().slot_barrier_userops.is_empty() {
        return Vec::new();
    }
    fd.obank()
        .iter_code(OpCode::CPUI_CALLOTHER)
        .filter(|&op| is_barrier(fd, op) && !memory_ops.contains(&op))
        .collect()
}

/// The barriers of [`barrier_ops`] that still guard a slot, for [`crosses_guard`].
pub fn guarding_barriers(fd: &Funcdata, memory_ops: &[OpId]) -> Vec<OpId> {
    let mut ops = barrier_ops(fd, memory_ops);
    ops.retain(|&op| {
        fd.obank()
            .get(op)
            .and_then(|o| o.basic_neighbours().0)
            .and_then(|prev| fd.obank().get(prev))
            .is_some_and(|prev| prev.code() == OpCode::CPUI_INDIRECT)
    });
    ops
}

/// Would the loaded value `vn`, on its way into a stack slot, be printed behind
/// one of the `barriers` it was loaded ahead of? Without a guard on the slot the
/// two stay in order by themselves.
pub fn crosses_guard(fd: &Funcdata, vn: VarnodeId, barriers: &[OpId]) -> bool {
    !barriers.is_empty()
        && reaches_slot(fd, vn, 0)
        && fd.vbank().get(vn).and_then(|v| v.cover()).is_some_and(|cover| {
            barriers.iter().any(|&op| {
                let block = fd.obank().get(op).and_then(|o| o.get_parent());
                block.is_some_and(|bl| cover.contain(fd.block_index_pub(bl), fd.op_cover_point_pub(op), 2))
            })
        })
}

/// Is `vn`, or an expression it is printed inside, written to a stack slot? The
/// write may be the copy in front of the slot's own guard.
fn reaches_slot(fd: &Funcdata, vn: VarnodeId, depth: u32) -> bool {
    let Some(v) = fd.vbank().get(vn) else { return false };
    depth < 8
        && v.descend_iter().filter_map(|id| fd.obank().get(id)).any(|op| {
            op.get_out().and_then(|out| Some((out, fd.vbank().get(out)?))).is_some_and(|(out, o)| {
                o.get_space().get_type() == spacetype::IPTR_SPACEBASE
                    || ((o.is_implied() || op.code() == OpCode::CPUI_COPY) && reaches_slot(fd, out, depth + 1))
            })
        })
}

/// A loop closed by one back edge that calls nothing and stores through no
/// pointer.
#[derive(Debug)]
struct QuietLoop {
    blocks: FxHashSet<BlockId>,
    /// Does it pass a barrier? That guards the slot it waits on.
    barred: bool,
    /// The CBRANCHes that leave the loop.
    exits: Vec<OpId>,
    /// The memory the loop writes.
    written: Vec<(Address, int4)>,
    /// The memory any loop back to the same head writes.
    around: Vec<(Address, int4)>,
}

/// One heritage pass's barriers and polling loops, found when a slot first
/// needs them.
#[derive(Debug, Default)]
pub struct SlotBarriers {
    ops: Option<Vec<OpId>>,
    loops: Option<Vec<QuietLoop>>,
    published: Option<Published>,
    uses: Option<SlotUse>,
    signals: Option<Vec<OpId>>,
}

/// Could the range at `addr` be guarded: a stack slot, with the option on?
pub fn applies(fd: &Funcdata, addr: &Address) -> bool {
    fd.get_arch().slot_barrier != SlotBarrierMode::Off
        && addr.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE)
}

impl SlotBarriers {
    /// The stack addresses that left the function, from `find` on first use.
    pub fn published(&mut self, find: impl FnOnce() -> Published) -> &Published {
        self.published.get_or_insert_with(find)
    }

    /// Does the function hold anything to guard a slot at?
    pub fn any(&mut self, fd: &Funcdata, memory_ops: &[OpId]) -> bool {
        !self.ops.get_or_insert_with(|| barrier_ops(fd, memory_ops)).is_empty()
            || !fd.atomic_reads.is_empty()
            || (fd.get_arch().slot_barrier == SlotBarrierMode::Poll
                && !self.loops.get_or_insert_with(|| quiet_loops(fd)).is_empty())
    }

    /// The barriers to guard a slot at, and the operations to guard its reads in
    /// front of. `read` are the free reads of the slot `[addr, addr+size)`. The
    /// caller checks that the slot escaped.
    ///
    /// A system call may write any slot. A fence guards one whose value is tested,
    /// unless memory is accessed through it: as a rule that is a pointer some
    /// callee filled in. A locked instruction works on an object of its own, mostly
    /// a reference count, so it guards only a slot it works on itself, and a tested
    /// one the function sets to a constant, where the test would fold. A slot the
    /// function waits on is guarded at every barrier. Where it stops waiting all
    /// slots are guarded: what it waited for may have been written to them.
    pub fn sites(
        &mut self,
        fd: &Funcdata,
        memory_ops: &[OpId],
        stack: &Rc<AddrSpace>,
        addr: &Address,
        size: int4,
        read: &[VarnodeId],
    ) -> (Vec<OpId>, Vec<OpId>) {
        let ops = self.ops.get_or_insert_with(|| barrier_ops(fd, memory_ops));
        let loops = self.loops.get_or_insert_with(|| quiet_loops(fd));
        let uses = self.uses.get_or_insert_with(|| SlotUse::new(fd, stack));
        let reads = reads_of(fd, read.iter().copied());
        let mut shared: Vec<OpId> = Vec::new();
        let mut waited = false;
        for &(_, id) in &reads {
            let Some(op) = fd.obank().get(id) else { continue };
            let atomic = fd.atomic_reads.contains(op.get_addr());
            waited |= atomic
                || ops.iter().any(|&lock| {
                    barrier(fd, lock) == Some(Barrier::Lock)
                        && fd.obank().get(lock).is_some_and(|lock| lock.get_addr() == op.get_addr())
                });
            if atomic {
                shared.push(id);
            }
        }
        if !reads.is_empty() {
            let signals = self.signals.get_or_insert_with(|| {
                let published = self.published.as_ref();
                let escaped = |v: &Varnode| {
                    let last = v.get_offset().wrapping_add(v.get_size().saturating_sub(1) as u64);
                    published.is_none_or(|p| p.reaches(stack.wrap_offset(last)))
                };
                signals(fd, stack, uses, loops, escaped)
            });
            let own = |op: &OpId| reads.iter().any(|(_, id)| id == op);
            waited |= signals.iter().any(own)
                || loops.iter().filter(|quiet| quiet.barred).any(|quiet| !polls(fd, quiet, addr, size, &reads).is_empty());
            shared.extend(signals.iter());
            shared.sort_unstable();
            shared.dedup();
        }
        let guarded = uses.tests(addr, size) && !uses.follows(addr, size);
        let barriers = ops
            .iter()
            .copied()
            .filter(|&id| match barrier(fd, id) {
                Some(Barrier::SystemCall) => true,
                Some(Barrier::Fence) => waited || guarded,
                _ => waited || (guarded && uses.sets(addr, size)),
            })
            .collect();
        (barriers, shared)
    }
}

/// The Varnodes of `read` an operation of the function reads, with it. A marker
/// reads nothing.
fn reads_of(fd: &Funcdata, read: impl Iterator<Item = VarnodeId>) -> Vec<(VarnodeId, OpId)> {
    read.filter_map(|vn| Some((vn, reader(fd, vn)?)))
        .filter(|&(_, id)| fd.obank().get(id).is_some_and(|op| !op.is_marker()))
        .collect()
}

/// The reads of a slot of `stack`, among those `escaped` holds for, that learn
/// what another agent did: an acquire that decides a test, and under `poll` a
/// read that ends one of the `quiet` loops.
fn signals(
    fd: &Funcdata,
    stack: &Rc<AddrSpace>,
    uses: &SlotUse,
    quiet: &[QuietLoop],
    escaped: impl Fn(&Varnode) -> bool,
) -> Vec<OpId> {
    let free = fd.vbank().iter_loc_space(stack).filter(|&id| {
        uses.is_tested(id)
            && fd.vbank().get(id).is_some_and(|v| v.get_def().is_none() && !v.is_input() && escaped(v))
    });
    let reads = reads_of(fd, free);
    let mut found: Vec<OpId> = reads.iter().map(|&(_, id)| id).filter(|&id| acquires(fd, id)).collect();
    if fd.get_arch().slot_barrier != SlotBarrierMode::Poll || quiet.iter().all(|quiet| quiet.barred) {
        return found;
    }
    let mut ranges: Vec<(Address, int4)> =
        reads.iter().filter_map(|&(vn, _)| fd.vbank().get(vn)).map(|v| (v.get_addr().clone(), v.get_size())).collect();
    ranges.sort();
    ranges.dedup();
    for (addr, size) in ranges {
        let own: Vec<_> = reads
            .iter()
            .copied()
            .filter(|&(vn, _)| fd.vbank().get(vn).is_some_and(|v| overlaps(&[(v.get_addr().clone(), v.get_size())], &addr, size)))
            .collect();
        for quiet in quiet.iter().filter(|quiet| !quiet.barred) {
            found.extend(polls(fd, quiet, &addr, size, &own));
        }
    }
    found
}

/// Is the value read at `id` an acquire: does a barrier follow it in its block
/// with no call or store in between? A branch both ways to one block, PowerPC's
/// dependency in front of `isync`, ends no block here.
fn acquires(fd: &Funcdata, id: OpId) -> bool {
    let graph = fd.bblocks_ref();
    let Some(op) = fd.obank().get(id) else { return false };
    let (mut next, mut block) = (op.basic_neighbours().1, op.get_parent());
    for _ in 0..ACQUIRE {
        let Some(id) = next else {
            let Some(bl) = block else { return false };
            let outs = graph.block(bl).size_out();
            if outs == 0 || (1..outs).any(|i| graph.block(bl).get_out(i) != graph.block(bl).get_out(0)) {
                return false;
            }
            let to = graph.block(bl).get_out(0);
            if graph.block(to).size_in() != outs {
                return false;
            }
            block = Some(to);
            next = fd.bb_op_head(to);
            continue;
        };
        let Some(op) = fd.obank().get(id) else { return false };
        match op.code() {
            OpCode::CPUI_CALLOTHER if is_barrier(fd, id) => return barrier(fd, id) == Some(Barrier::Fence),
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_STORE => return false,
            _ => next = op.basic_neighbours().1,
        }
    }
    false
}

/// How many operations behind a read its barrier is looked for.
const ACQUIRE: usize = 32;

/// The loops of the basic-block graph another agent's write could only be
/// noticed in by rereading. A cycle entered anywhere but at its head is left out.
fn quiet_loops(fd: &Funcdata) -> Vec<QuietLoop> {
    let graph = fd.bblocks_ref();
    let Some(root) = graph.root else { return Vec::new() };
    let count = graph.block(root).get_size();
    if count == 0 {
        return Vec::new();
    }
    let entry = graph.block(root).get_block(0);
    let mut heads: Vec<(BlockId, FxHashSet<BlockId>)> = Vec::new();
    let mut loops = Vec::new();
    for (latch, head) in back_edges(fd, entry) {
        let mut blocks: FxHashSet<BlockId> = FxHashSet::default();
        blocks.insert(head);
        let mut work = vec![latch];
        while let Some(bl) = work.pop() {
            if blocks.insert(bl) {
                work.extend((0..graph.block(bl).size_in()).map(|i| graph.block(bl).get_in(i)));
            }
        }
        if head != entry && blocks.contains(&entry) {
            continue;
        }
        match heads.iter_mut().find(|(at, _)| *at == head) {
            Some((_, all)) => all.extend(blocks.iter().copied()),
            None => heads.push((head, blocks.clone())),
        }
        loops.extend(quiet(fd, blocks).map(|quiet| (head, quiet)));
    }
    for (head, quiet) in &mut loops {
        let all = heads.iter().find(|(at, _)| at == head).map(|(_, all)| all);
        if let Some(all) = all.filter(|all| all.len() > quiet.blocks.len()) {
            quiet.around = all.iter().flat_map(|&bl| fd.bb_ops(bl)).filter_map(|op| write_of(fd, op)).collect();
        }
    }
    loops.into_iter().map(|(_, quiet)| quiet).collect()
}

/// The memory or register `op` writes. A marker writes nothing, and neither does
/// the full-width version heritage puts behind a write to a part of the range.
fn write_of(fd: &Funcdata, op: OpId) -> Option<(Address, int4)> {
    let op = fd.obank().get(op).filter(|op| !op.is_marker())?;
    let out = fd.vbank().get(op.get_out()?)?;
    (!out.is_write_mask() && out.get_space().get_type() != spacetype::IPTR_INTERNAL)
        .then(|| (out.get_addr().clone(), out.get_size()))
}

/// Each edge from a block to one that a depth-first walk from `entry` is still in.
fn back_edges(fd: &Funcdata, entry: BlockId) -> Vec<(BlockId, BlockId)> {
    let graph = fd.bblocks_ref();
    let mut open: FxHashMap<BlockId, bool> = FxHashMap::default();
    let mut edges = Vec::new();
    let mut walk = vec![(entry, 0)];
    open.insert(entry, true);
    while let Some(&(bl, i)) = walk.last() {
        if i >= graph.block(bl).size_out() {
            open.insert(bl, false);
            walk.pop();
            continue;
        }
        walk.last_mut().expect("open block").1 += 1;
        let next = graph.block(bl).get_out(i);
        match open.get(&next) {
            Some(true) => edges.push((bl, next)),
            Some(false) => {}
            None => {
                open.insert(next, true);
                walk.push((next, 0));
            }
        }
    }
    edges
}

fn quiet(fd: &Funcdata, blocks: FxHashSet<BlockId>) -> Option<QuietLoop> {
    let graph = fd.bblocks_ref();
    let mut exits = Vec::new();
    let mut barred = false;
    let mut written = Vec::new();
    let mut order: Vec<BlockId> = blocks.iter().copied().collect();
    order.sort_unstable_by_key(|&bl| graph.block(bl).get_index());
    for bl in order {
        let leaves = (0..graph.block(bl).size_out()).any(|i| !blocks.contains(&graph.block(bl).get_out(i)));
        for id in fd.bb_ops(bl) {
            let op = fd.obank().get(id)?;
            match op.code() {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => return None,
                OpCode::CPUI_CALLOTHER if is_barrier(fd, id) => barred = true,
                OpCode::CPUI_STORE => {
                    if !op.get_in(1).and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.is_constant()) {
                        return None;
                    }
                }
                OpCode::CPUI_CBRANCH if leaves => exits.push(id),
                _ => {}
            }
            written.extend(write_of(fd, id));
        }
    }
    (!exits.is_empty()).then_some(QuietLoop { blocks, barred, exits, written, around: Vec::new() })
}

/// The operations of `quiet` whose read of the slot `[addr, addr+size)` decides
/// an exit together with values the loop does not change. None if the loop
/// writes the slot, or if another way around the same head does and this one
/// also leaves on what it changed itself.
fn polls(fd: &Funcdata, quiet: &QuietLoop, addr: &Address, size: int4, read: &[(VarnodeId, OpId)]) -> Vec<OpId> {
    let reads: FxHashMap<VarnodeId, OpId> = read
        .iter()
        .copied()
        .filter(|&(_, id)| fd.obank().get(id).and_then(|op| op.get_parent()).is_some_and(|bl| quiet.blocks.contains(&bl)))
        .collect();
    if reads.is_empty() || overlaps(&quiet.written, addr, size) {
        return Vec::new();
    }
    let mut polled = Vec::new();
    let mut turns = false;
    for &exit in &quiet.exits {
        let mut walk = Walk { fd, quiet, reads: &reads, steady: FxHashMap::default(), polled: Vec::new() };
        if fd.obank().get(exit).and_then(|op| op.get_in(1)).is_some_and(|cond| walk.steady(cond, 0)) {
            polled.append(&mut walk.polled);
        } else {
            turns = true;
        }
    }
    if turns && overlaps(&quiet.around, addr, size) {
        return Vec::new();
    }
    polled
}

/// Put an INDIRECT of the range in front of each read in `reads`: the value may
/// have changed since the last one, whatever the function did.
pub fn guard_reads(fd: &mut Funcdata, reads: &[OpId], flags: uint4, addr: &Address, size: int4, write: &mut Vec<VarnodeId>) {
    let first = write.len();
    super::kuna_memoryguard::guard(fd, reads, flags, addr, size, write);
    for out in write[first..].to_vec() {
        let Some(op) = fd.vbank().get(out).and_then(|v| v.get_def()) else { continue };
        let cause = fd.new_varnode_iop(op);
        fd.op_set_input(op, cause, 1).expect("read guard cause");
        fd.spontaneous_indirects = true;
    }
}

/// Is `op` an INDIRECT that names itself as its cause ([`guard_reads`])? It
/// happens where it stands, not at an operation behind it.
pub fn is_spontaneous(fd: &Funcdata, op: OpId) -> bool {
    fd.spontaneous_indirects && super::kuna_indirectanchor::anchor_of(fd, op) == Some(op)
}

/// Is `op` an INDIRECT this option placed: at a barrier, or in front of a read?
/// A walk along one slot's versions with a depth limit passes these for free,
/// so a run of locked instructions does not hide where the slot was stored.
pub fn is_slot_guard(fd: &Funcdata, op: OpId) -> bool {
    fd.get_arch().slot_barrier != SlotBarrierMode::Off
        && super::kuna_indirectanchor::anchor_of(fd, op).is_some_and(|cause| cause == op || is_barrier(fd, cause))
}

/// The slot whose current versions a conditional join merges, if this option
/// guards it and a variable of its own also takes the value on. That variable
/// and the slot cannot both be the join's temporary, which would be written back
/// to the slot, a store the machine code does not have. So the join keeps the slot.
pub fn joined_slot(fd: &Funcdata, a: VarnodeId, b: VarnodeId) -> Option<Address> {
    if fd.get_arch().slot_barrier == SlotBarrierMode::Off {
        return None;
    }
    let at = |vn: VarnodeId| {
        let vn = fd.vbank().get(vn)?;
        let slot = vn.is_addr_tied() && vn.get_space().get_type() == spacetype::IPTR_SPACEBASE;
        slot.then(|| (vn.get_addr().clone(), vn.get_size()))
    };
    let slot = at(a).filter(|slot| at(b).as_ref() == Some(slot))?;
    // (operation, its output, is that the slot) for each MULTIEQUAL that reads `vn`.
    let joins = |vn: VarnodeId| {
        let ops = fd.vbank().get(vn).into_iter().flat_map(|v| v.descend_iter());
        let phi = |op: OpId| fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL)?.get_out().map(|out| (op, out));
        ops.filter_map(phi).map(|(op, out)| (op, out, at(out).as_ref() == Some(&slot))).collect::<Vec<_>>()
    };
    let (of_a, of_b) = (joins(a), joins(b));
    // An older version, kept while the slot has a newer one, never meets the other
    // block's in the slot's own MULTIEQUAL. With just two inputs that one collapses
    // into what the join makes, so its readers count too.
    let own: Vec<_> = of_a.iter().filter(|phi| phi.2 && of_b.contains(phi)).collect();
    let collapsed = own.iter().filter(|phi| fd.obank().get(phi.0).is_some_and(|o| o.num_input() == 2));
    let behind: Vec<_> = collapsed.flat_map(|phi| joins(phi.1)).collect();
    let taken_on = [&of_a, &of_b, &behind].into_iter().flatten().any(|phi| !phi.2);
    let guard = |vn| fd.vbank().get(vn).and_then(|v| v.get_def()).is_some_and(|op| is_slot_guard(fd, op));
    (!own.is_empty() && taken_on && fd.vbank().iter_loc_size_addr(slot.1, &slot.0).any(guard)).then_some(slot.0)
}

/// The operation that reads the free Varnode `vn`.
fn reader(fd: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    fd.vbank().get(vn)?.descend_iter().next()
}

/// How deep an exit condition is followed.
const DEPTH: u32 = 32;

struct Walk<'a> {
    fd: &'a Funcdata,
    quiet: &'a QuietLoop,
    reads: &'a FxHashMap<VarnodeId, OpId>,
    /// The answer per value; `false` while the value is being worked out, so
    /// one that depends on itself, a counter, is not steady.
    steady: FxHashMap<VarnodeId, bool>,
    /// The reads of the slot met on the way.
    polled: Vec<OpId>,
}

impl Walk<'_> {
    /// Is `vn` the same on every turn of the loop unless the slot changes?
    fn steady(&mut self, vn: VarnodeId, depth: u32) -> bool {
        if let Some(&known) = self.steady.get(&vn) {
            return known;
        }
        self.steady.insert(vn, false);
        let answer = depth < DEPTH && self.compute(vn, depth);
        self.steady.insert(vn, answer);
        answer
    }

    fn compute(&mut self, vn: VarnodeId, depth: u32) -> bool {
        let fd = self.fd;
        let Some(v) = fd.vbank().get(vn) else { return false };
        if v.is_constant() || v.is_input() {
            return true;
        }
        if let Some(&op) = self.reads.get(&vn) {
            self.polled.push(op);
            return true;
        }
        let Some(op) = v.get_def().and_then(|d| fd.obank().get(d)) else {
            // A read heritage has not linked yet.
            return v.get_space().get_type() != spacetype::IPTR_INTERNAL
                && !overlaps(&self.quiet.written, v.get_addr(), v.get_size());
        };
        if op.get_parent().is_none_or(|bl| !self.quiet.blocks.contains(&bl)) {
            return true;
        }
        let first = match op.code() {
            OpCode::CPUI_CALLOTHER | OpCode::CPUI_INDIRECT | OpCode::CPUI_NEW => return false,
            OpCode::CPUI_LOAD => 1,
            _ => 0,
        };
        (first..op.num_input()).all(|i| op.get_in(i).is_some_and(|input| self.steady(input, depth + 1)))
    }
}

#[cfg(test)]
#[path = "kuna_slotbarrier/tests.rs"]
mod tests;
