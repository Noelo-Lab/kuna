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

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;

use super::kuna_slotescape::Published;
use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};
use crate::userop::UserOpManage;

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

/// The user operations, over every processor spec, at which memory another
/// thread, an interrupt handler or the kernel wrote can become visible. The
/// second half of a store-exclusive is left out: it fails if another agent
/// wrote the slot since the load, so nothing changes there. An instruction
/// barrier is left out too, except PowerPC's `isync`, the usual end of an
/// acquire.
const BARRIERS: &[&str] = &[
    // x86
    "LOCK", "UNLOCK", "syscall", "sysenter", "mwait", "mwaitx",
    // AArch64
    "CallSupervisor", "CallHyperVisor", "CallSecureMonitor", "DataMemoryBarrier",
    "DataSynchronizationBarrier", "LOAcquire", "LORelease", "WaitForEvent", "WaitForInterrupt",
    "Yield",
    // ARM
    "software_interrupt", "software_hvc", "software_smc", "secureMonitorCall", "HintYield",
    "coproc_moveto_Data_Memory_Barrier", "coproc_moveto_Data_Synchronization",
    "coproc_moveto_Wait_for_interrupt", "coproc_movefrom_Data_Memory_Barrier",
    "coproc_movefrom_Data_Synchronization", "coproc_movefrom_Wait_for_interrupt",
    // MIPS
    "SYNC", "synch", "wait", "yield", "lockload", "octeon_sync", "octeon_synciobdma", "octeon_syncw",
    "octeon_syncws", "octeon_syncs", "octeon_sync_unknown",
    // PowerPC
    "sync", "memoryBarrier", "enforceInOrderExecutionIO", "instructionSynchronize", "waitOp",
    // RISC-V, LoongArch
    "ecall", "fence", "wfi", "dbar", "hvcl", "idle",
    // Hexagon, TriCore, Xtensa, SuperH, SPARC, V850, NDS32, AVR32
    "barrier", "syncht", "trap0", "pause", "dsync", "memw", "extw", "acquire", "release", "s32c1i",
    "waiti", "SynchronizeDataOperation", "TrapAlways", "sw_trap", "__synchronize", "__halt", "dsb",
    "msync", "SynchMemory", "doSleep",
];

/// The [`BARRIERS`] the loaded spec declares, by user-op index. One a compiler
/// spec gives its own p-code is left out: that p-code is the effect.
pub fn userop_ids(userops: &UserOpManage, mode: SlotBarrierMode) -> Vec<uint4> {
    if mode == SlotBarrierMode::Off {
        return Vec::new();
    }
    BARRIERS
        .iter()
        .filter_map(|name| userops.get_op_by_name(name.as_bytes()))
        .filter(|u| u.get_inject_id().is_none())
        .map(|u| u.get_index() as uint4)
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

fn is_barrier(fd: &Funcdata, op: OpId) -> bool {
    fd.obank()
        .get(op)
        .filter(|o| o.code() == OpCode::CPUI_CALLOTHER && !o.is_dead())
        .and_then(|o| o.get_in(0))
        .and_then(|v| fd.vbank().get(v))
        .is_some_and(|v| fd.get_arch().slot_barrier_userops.contains(&(v.get_offset() as uint4)))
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

/// A loop closed by one back edge that calls nothing, passes no barrier and
/// stores through no pointer.
#[derive(Debug)]
struct QuietLoop {
    blocks: FxHashSet<BlockId>,
    /// The CBRANCHes that leave the loop.
    exits: Vec<OpId>,
    /// The memory the loop writes.
    written: Vec<(Address, int4)>,
}

/// One heritage pass's barriers and polling loops, found when a slot first
/// needs them.
#[derive(Debug, Default)]
pub struct SlotBarriers {
    ops: Option<Vec<OpId>>,
    loops: Option<Vec<QuietLoop>>,
    published: Option<Published>,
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

    /// The barriers to guard a slot at, and the operations whose read of the slot
    /// `[addr, addr+size)`, one of its free reads `read`, is shared. The caller
    /// checks that the slot escaped.
    pub fn sites(
        &mut self,
        fd: &Funcdata,
        memory_ops: &[OpId],
        addr: &Address,
        size: int4,
        read: &[VarnodeId],
    ) -> (Vec<OpId>, Vec<OpId>) {
        let barriers = self.ops.get_or_insert_with(|| barrier_ops(fd, memory_ops)).clone();
        let mut shared: Vec<OpId> = Vec::new();
        if !fd.atomic_reads.is_empty() {
            shared.extend(read.iter().filter_map(|&vn| reader(fd, vn)).filter(|&id| {
                fd.obank().get(id).is_some_and(|op| !op.is_marker() && fd.atomic_reads.contains(op.get_addr()))
            }));
        }
        if fd.get_arch().slot_barrier == SlotBarrierMode::Poll && !read.is_empty() {
            for quiet in self.loops.get_or_insert_with(|| quiet_loops(fd)).iter() {
                for op in polls(fd, quiet, addr, size, read) {
                    if !shared.contains(&op) {
                        shared.push(op);
                    }
                }
            }
        }
        (barriers, shared)
    }
}

/// The loops of the basic-block graph another agent's write could only be
/// noticed in by polling. A cycle entered anywhere but at its head is left out.
fn quiet_loops(fd: &Funcdata) -> Vec<QuietLoop> {
    let graph = fd.bblocks_ref();
    let Some(root) = graph.root else { return Vec::new() };
    let count = graph.block(root).get_size();
    if count == 0 {
        return Vec::new();
    }
    let entry = graph.block(root).get_block(0);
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
        loops.extend(quiet(fd, blocks));
    }
    loops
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
    let mut written = Vec::new();
    let mut order: Vec<BlockId> = blocks.iter().copied().collect();
    order.sort_unstable_by_key(|&bl| graph.block(bl).get_index());
    for bl in order {
        let leaves = (0..graph.block(bl).size_out()).any(|i| !blocks.contains(&graph.block(bl).get_out(i)));
        for id in fd.bb_ops(bl) {
            let op = fd.obank().get(id)?;
            match op.code() {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => return None,
                OpCode::CPUI_CALLOTHER if is_barrier(fd, id) => return None,
                OpCode::CPUI_STORE => {
                    if !op.get_in(1).and_then(|v| fd.vbank().get(v)).is_some_and(|v| v.is_constant()) {
                        return None;
                    }
                }
                OpCode::CPUI_CBRANCH if leaves => exits.push(id),
                _ => {}
            }
            if let Some(out) = op.get_out().and_then(|v| fd.vbank().get(v)) {
                if !op.is_marker() && out.get_space().get_type() != spacetype::IPTR_INTERNAL {
                    written.push((out.get_addr().clone(), out.get_size()));
                }
            }
        }
    }
    (!exits.is_empty()).then_some(QuietLoop { blocks, exits, written })
}

/// The operations of `quiet` whose read of the slot `[addr, addr+size)` decides
/// an exit together with values the loop does not change. None if the loop
/// writes the slot.
fn polls(fd: &Funcdata, quiet: &QuietLoop, addr: &Address, size: int4, read: &[VarnodeId]) -> Vec<OpId> {
    let reads: FxHashMap<VarnodeId, OpId> = read
        .iter()
        .filter_map(|&vn| Some((vn, reader(fd, vn)?)))
        .filter(|&(_, id)| {
            fd.obank()
                .get(id)
                .is_some_and(|op| !op.is_marker() && op.get_parent().is_some_and(|bl| quiet.blocks.contains(&bl)))
        })
        .collect();
    if reads.is_empty() || writes(quiet, addr, size) {
        return Vec::new();
    }
    let mut polled = Vec::new();
    for &exit in &quiet.exits {
        let mut walk = Walk { fd, quiet, reads: &reads, steady: FxHashMap::default(), polled: Vec::new() };
        if fd.obank().get(exit).and_then(|op| op.get_in(1)).is_some_and(|cond| walk.steady(cond, 0)) {
            polled.append(&mut walk.polled);
        }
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

/// The operation that reads the free Varnode `vn`.
fn reader(fd: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    fd.vbank().get(vn)?.descend_iter().next()
}

fn writes(quiet: &QuietLoop, addr: &Address, size: int4) -> bool {
    quiet.written.iter().any(|(at, width)| at.overlap(0, addr, size) >= 0 || addr.overlap(0, at, *width) >= 0)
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
                && !writes(self.quiet, v.get_addr(), v.get_size());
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
