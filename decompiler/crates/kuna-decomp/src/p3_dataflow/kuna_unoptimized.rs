//! (kuna) Was this function compiled without optimization?
//!
//! An unoptimizing compiler gives every parameter a home in its frame: the
//! prologue stores each incoming argument register to a slot of the function's
//! own frame and the body loads the value back from there whenever it needs
//! it. It sets up a frame pointer, and keeps a value in a callee-saved register
//! only for the length of one expression (a call's result while the next
//! argument is computed) or for a `register` variable. An optimizing one
//! computes with the argument registers directly and keeps values live across
//! calls in callee-saved registers. [`detect`] decides once per decompile,
//! right after the first heritage pass, when the registers are in SSA form but
//! the stack is not yet: a spill is still the raw `STORE` of an incoming
//! register to the entry stack pointer plus a constant, and a reload the raw
//! `LOAD` from the same offset. A pass over a switch `loweredswitch` re-rolled
//! from the compiler's compare tree keeps the verdict of the pass that read the
//! tree ([`keep`]): the installed switch reads the selector wherever the tree's
//! value reached its head, and the tree's own reloads are gone.
//!
//! AArch64's optimized code sets up the same frame pointer, the frame record
//! `stp x29,x30,[sp,#-N]!; mov x29,sp` of every function that calls another,
//! so there the frame pointer counts only beside a value [`homed`] in the
//! frame: a slot loaded back although the register it was stored from still
//! holds it. Optimized code reloads a slot only once a call has clobbered that
//! register, or a store through a pointer may have changed the slot.
//!
//! Code built without optimization and with `-fomit-frame-pointer` (ARM
//! firmware: `push {lr}; sub sp,#20; str r0,[sp,#4]; ...; ldr r0,[sp,#4]`)
//! has no frame pointer, and reloads a parameter into the register it came
//! from, which is no spill. With `option framelesshome` such a function is
//! unoptimized when a value is homed in its frame; a store of a loaded value
//! (the stack protector's canary) and a load nothing reads (the pop of an
//! argument register pushed to keep the stack aligned) do not count.
//!
//! The verdict reads no symbol and no type; a function with no parameter
//! evidence and no frame pointer is not called unoptimized.

use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::context::{BlockId, OpId, VarnodeId};
use crate::funcdata::Funcdata;
use crate::varnode::Varnode;

/// Longest chain of copies and constant offsets followed back to the stack pointer.
const WALK_DEPTH: u32 = 12;

/// Most blocks and rounds [`homed`] follows a slot across.
const MAX_BLOCKS: usize = 4096;
const MAX_ROUNDS: usize = 64;

/// What the first heritage saw of a function's parameter registers and frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Evidence {
    /// Parameter registers whose incoming value is only stored to a frame slot
    /// in the entry block, a slot the body loads into another register.
    pub spilled: u32,
    /// Parameter registers stored to the frame but never loaded back.
    pub stored: u32,
    /// Parameter registers the body computes with directly.
    pub live: u32,
    /// Frame accesses addressed through a callee-saved register that holds a
    /// frame address (a frame pointer).
    pub frame_pointer: u32,
    /// Callee-saved registers whose incoming value is saved to the frame and
    /// that the body then reuses for values of its own.
    pub callee_saved: u32,
    /// The entry block points a saved callee-saved register at the slot its
    /// own incoming value was saved to (`push rbp; mov rbp, rsp`): a frame
    /// pointer set up before the frame is allocated.
    pub frame_setup: bool,
    /// Loads of a frame slot holding a parameter or a value of the body's own,
    /// made while the register it was stored from still holds it.
    pub homed: u32,
    /// The target's optimized code sets up the same frame pointer (AArch64's
    /// frame record), so the setup alone is no evidence.
    pub record_kept: bool,
    /// [`homed`] was counted for a function with no frame pointer (`option
    /// framelesshome`): code built without optimization and with
    /// `-fomit-frame-pointer`, as ARM firmware is.
    pub frameless: bool,
}

impl Evidence {
    /// The verdict. A parameter computed with in its register means optimized
    /// code; one that lives in the frame means unoptimized code, unless more
    /// than one callee-saved register carries values (an unoptimizing compiler
    /// uses at most one, as a temporary). A function with no parameter in the
    /// frame is unoptimized when it reuses no callee-saved register and sets
    /// up a frame pointer, or addresses its frame through one and stores no
    /// parameter it never loads back. Where optimized code keeps the frame
    /// pointer too, either needs a value homed in the frame beside it. With
    /// `framelesshome`, a homed value alone decides a function with no frame
    /// pointer.
    pub fn unoptimized(&self) -> bool {
        if self.live > 0 {
            return false;
        }
        if self.spilled > 0 {
            return self.callee_saved <= 1;
        }
        let framed = self.frame_setup || (self.stored == 0 && self.frame_pointer > 0);
        if self.frameless && !framed {
            return self.callee_saved == 0 && self.homed > 0;
        }
        self.callee_saved == 0 && framed && (!self.record_kept || self.homed > 0)
    }
}

/// Compute and cache the verdict once, right after the first heritage pass,
/// unless the pass already [`keep`]s one.
pub(crate) fn detect(fd: &mut Funcdata) {
    if fd.get_heritage_pass() != 1 || fd.kuna_unoptimized.is_some() {
        return;
    }
    let ev = evidence(fd);
    fd.kuna_unoptimized = Some(ev.is_some_and(|e| e.unoptimized()));
    fd.kuna_frame_pointer = ev.is_some_and(|e| e.frame_pointer > 0 && !e.record_kept);
}

/// The verdict and frame-pointer reading this pass decided, if it has.
pub(crate) fn verdict(fd: &Funcdata) -> Option<(bool, bool)> {
    fd.kuna_unoptimized.map(|u| (u, fd.kuna_frame_pointer))
}

/// Before the first heritage pass, keep `verdict` from an earlier pass of the
/// same function, the one that read the code this pass has rewritten, unless
/// this pass already holds one.
pub(crate) fn keep(fd: &mut Funcdata, verdict: Option<(bool, bool)>) {
    if let (None, Some((unoptimized, frame_pointer))) = (fd.kuna_unoptimized, verdict) {
        (fd.kuna_unoptimized, fd.kuna_frame_pointer) = (Some(unoptimized), frame_pointer);
    }
}

/// The cached verdict; `false` until the first heritage pass decides it or a
/// re-rolled switch's install [`keep`]s one.
pub fn is_unoptimized(fd: &Funcdata) -> bool {
    fd.kuna_unoptimized == Some(true)
}

/// Whether the function addresses its frame through a frame pointer, which
/// optimizing compilers rarely keep, as the verdict's pass saw it; `false`
/// until there is a verdict, and where optimized code keeps one (AArch64).
pub fn frame_pointer(fd: &Funcdata) -> bool {
    fd.kuna_frame_pointer
}

fn sext(value: u64, size: int4) -> i64 {
    if !(1..8).contains(&size) {
        return value as i64;
    }
    let shift = 64 - 8 * size as u32;
    ((value << shift) as i64) >> shift
}

/// The value of a constant, or of a temporary copied from one (`sub sp,#8`
/// lowers to a copy of 8 and a subtraction of that copy).
fn constant_value(fd: &Funcdata, vn: VarnodeId) -> Option<i64> {
    let v = fd.vbank().get(vn)?;
    if v.is_constant() {
        return Some(sext(v.get_offset(), v.get_size()));
    }
    let def = fd.obank().get(v.get_def()?)?;
    if def.code() != OpCode::CPUI_COPY {
        return None;
    }
    let c = fd.vbank().get(def.get_in(0)?)?;
    c.is_constant().then(|| sext(c.get_offset(), c.get_size()))
}

/// Is `v` a register the calling convention preserves across calls?
fn callee_saved(fd: &Funcdata, v: &Varnode) -> bool {
    v.get_space().get_type() == spacetype::IPTR_PROCESSOR
        && fd.get_func_proto().has_effect(&v.get_addr(), v.get_size())
            == crate::fspec::effect_type::UNAFFECTED
}

/// Frame offsets of values, followed back to the entry stack pointer, and
/// which registers the calling convention preserves, each found once.
struct Frame<'a> {
    fd: &'a Funcdata,
    sp: VarnodeId,
    sp_offset: u64,
    memo: crate::kuna_fasthash::FxHashMap<VarnodeId, Option<(i64, bool)>>,
    preserved: crate::kuna_fasthash::FxHashMap<(int4, u64, int4), bool>,
}

impl Frame<'_> {
    /// [`callee_saved`], remembered per storage location.
    fn preserved(&mut self, v: &Varnode) -> bool {
        if v.get_space().get_type() != spacetype::IPTR_PROCESSOR {
            return false;
        }
        let fd = self.fd;
        *self.preserved.entry((v.get_space().get_index(), v.get_offset(), v.get_size())).or_insert_with(|| callee_saved(fd, v))
    }

    /// The entry-stack-pointer offset `vn` holds, and whether the chain passes
    /// through a callee-saved register other than the stack pointer.
    fn offset(&mut self, vn: VarnodeId) -> Option<(i64, bool)> {
        self.walk(vn, WALK_DEPTH)
    }

    fn walk(&mut self, vn: VarnodeId, depth: u32) -> Option<(i64, bool)> {
        if vn == self.sp {
            return Some((0, false));
        }
        if let Some(hit) = self.memo.get(&vn) {
            return *hit;
        }
        let res = if depth == 0 { None } else { self.step(vn, depth) };
        self.memo.insert(vn, res);
        res
    }

    fn step(&mut self, vn: VarnodeId, depth: u32) -> Option<(i64, bool)> {
        let fd = self.fd;
        let v = fd.vbank().get(vn)?;
        let via = v.get_offset() != self.sp_offset && self.preserved(v);
        let op = fd.obank().get(v.get_def()?)?;
        let constant = |i: int4| op.get_in(i).and_then(|c| constant_value(fd, c));
        let (base, delta) = match op.code() {
            OpCode::CPUI_COPY => (op.get_in(0)?, 0),
            OpCode::CPUI_INT_ADD => match (constant(0), constant(1)) {
                (None, Some(c)) => (op.get_in(0)?, c),
                (Some(c), None) => (op.get_in(1)?, c),
                _ => return None,
            },
            OpCode::CPUI_INT_SUB => (op.get_in(0)?, constant(1)?.wrapping_neg()),
            _ => return None,
        };
        let (off, fp) = self.walk(base, depth - 1)?;
        Some((off.wrapping_add(delta), fp || via))
    }
}

fn is_move(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_COPY | OpCode::CPUI_SUBPIECE | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT
    )
}

/// The value family of an incoming register: itself and what copies, pieces
/// and extensions of it compute.
fn family(fd: &Funcdata, vn: VarnodeId) -> Vec<VarnodeId> {
    let mut out = vec![vn];
    let mut i = 0;
    while i < out.len() && out.len() < 32 {
        let cur = out[i];
        i += 1;
        let Some(v) = fd.vbank().get(cur) else { continue };
        for op in v.descend_iter() {
            let Some(o) = fd.obank().get(op) else { continue };
            if is_move(o.code()) && o.get_in(0) == Some(cur) {
                if let Some(next) = o.get_out().filter(|n| !out.contains(n)) {
                    out.push(next);
                }
            }
        }
    }
    out
}

/// How an incoming register is used.
enum Use {
    /// Computed with: an operand of anything but a move, a call argument, a
    /// merge, a piece of a partial write or a frame store.
    Live,
    /// Only stored, to these slots of the function's own frame in the entry
    /// block.
    Spilled(Vec<i64>),
    /// Neither.
    Idle,
}

/// Does `bl` end in a return?
fn returns(fd: &Funcdata, bl: Option<BlockId>) -> bool {
    let Some(bl) = bl else { return false };
    let tail = match fd.bblocks_ref().block(bl).kind() {
        crate::block::BlockKind::Basic(bd) => bd.op_tail,
        _ => None,
    };
    tail.and_then(|t| fd.obank().get(t)).is_some_and(|t| t.code() == OpCode::CPUI_RETURN)
}

/// How the incoming register whose value family is `members` is used. An
/// exclusive or of the value with itself in a return block is the epilogue
/// zeroing a used register (`-fzero-call-used-regs`), not a use; elsewhere it
/// is an optimizing compiler loading zero.
fn classify(fd: &Funcdata, frame: &mut Frame, members: &[VarnodeId], entry: Option<BlockId>, own: &dyn Fn(i64) -> bool) -> Use {
    let mut spills = Vec::new();
    for &m in members {
        let Some(mv) = fd.vbank().get(m) else { continue };
        for op in mv.descend_iter() {
            let Some(o) = fd.obank().get(op) else { continue };
            match o.code() {
                c if is_move(c) && o.get_out().is_some_and(|x| members.contains(&x)) => {}
                OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_PIECE | OpCode::CPUI_RETURN => {}
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if o.get_in(0) != Some(m) => {}
                OpCode::CPUI_INT_XOR
                    if (0..2).all(|i| o.get_in(i).is_some_and(|x| members.contains(&x))) && returns(fd, o.get_parent()) => {}
                OpCode::CPUI_STORE if o.get_in(2) == Some(m) && o.get_in(1) != Some(m) => {
                    match o.get_in(1).and_then(|a| frame.offset(a)) {
                        Some((off, _)) if !own(off) => {}
                        Some((off, _)) if o.get_parent() == entry => spills.push(off),
                        _ => return Use::Live,
                    }
                }
                _ => return Use::Live,
            }
        }
    }
    if spills.is_empty() {
        Use::Idle
    } else {
        Use::Spilled(spills)
    }
}

/// The frame slots the incoming value of the register whose value family is
/// `members` is stored to.
fn save_slots(fd: &Funcdata, frame: &mut Frame, members: &[VarnodeId]) -> Vec<i64> {
    let mut slots = Vec::new();
    for &m in members {
        let Some(mv) = fd.vbank().get(m) else { continue };
        let stores: Vec<OpId> = mv.descend_iter().collect();
        for op in stores {
            let Some(o) = fd.obank().get(op) else { continue };
            if o.code() == OpCode::CPUI_STORE && o.get_in(2) == Some(m) {
                if let Some((off, _)) = o.get_in(1).and_then(|a| frame.offset(a)) {
                    slots.push(off);
                }
            }
        }
    }
    slots
}

/// Does `op` copy the stack pointer (`mov rbp, rsp`, `add r7, sp, #0`)?
fn copies_sp(fd: &Funcdata, op: &crate::op::PcodeOp, sp_offset: u64) -> bool {
    let is_sp = |i: int4| {
        op.get_in(i)
            .and_then(|a| fd.vbank().get(a))
            .is_some_and(|a| a.get_offset() == sp_offset && a.get_space().get_type() == spacetype::IPTR_PROCESSOR)
    };
    let zero = |i: int4| op.get_in(i).and_then(|c| constant_value(fd, c)) == Some(0);
    match op.code() {
        OpCode::CPUI_COPY => is_sp(0),
        OpCode::CPUI_INT_ADD => (is_sp(0) && zero(1)) || (is_sp(1) && zero(0)),
        _ => false,
    }
}

/// Does `op` restore a register from the frame (a load, or a copy of one)?
fn restores(fd: &Funcdata, op: &crate::op::PcodeOp) -> bool {
    match op.code() {
        OpCode::CPUI_LOAD => true,
        OpCode::CPUI_COPY => op
            .get_in(0)
            .and_then(|i| fd.vbank().get(i))
            .and_then(|i| i.get_def())
            .and_then(|d| fd.obank().get(d))
            .is_some_and(|d| d.code() == OpCode::CPUI_LOAD),
        _ => false,
    }
}

/// A frame access or clobber, in block order. Offsets are from the entry stack
/// pointer, sizes in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    /// A store the slot then holds, as the register it came from does.
    Store(i64, int4),
    /// A store that only ends what the bytes held: a saved register.
    Kill(i64, int4),
    /// A load for use.
    Load(i64, int4),
    /// A call, or a store through a pointer that is no frame address: registers
    /// or slots may hold other values afterwards.
    Clobber,
}

type Slot = (i64, int4);

fn overlaps(a: Slot, b: Slot) -> bool {
    a.0 < b.0 + b.1 as i64 && b.0 < a.0 + a.1 as i64
}

/// One block's effect on the slots that still hold what a register holds.
#[derive(Default)]
struct Summary {
    /// Loads before the block's first clobber of a slot it has not written.
    early: Vec<Slot>,
    /// Slots written before its first clobber.
    kills: Vec<Slot>,
    /// Slots stored after its last clobber.
    tail: Vec<Slot>,
    clobbers: bool,
}

/// A [`Summary`] over the slots some block leaves stored, numbered: a set of
/// them is a bit per slot, and only they can be held.
struct Flow {
    tail: Vec<u64>,
    /// The slots no write of the block overlaps; `None` when it clobbers.
    keep: Option<Vec<u64>>,
    early: Vec<usize>,
}

impl Flow {
    fn new(sum: &Summary, slots: &[Slot]) -> Flow {
        let words = slots.len().div_ceil(64);
        let mut tail = vec![0u64; words];
        for i in sum.tail.iter().filter_map(|t| slots.binary_search(t).ok()) {
            tail[i / 64] |= 1 << (i % 64);
        }
        let keep = (!sum.clobbers).then(|| {
            let mut keep = vec![!0u64; words];
            for (i, &slot) in slots.iter().enumerate() {
                if sum.kills.iter().any(|&k| overlaps(slot, k)) {
                    keep[i / 64] &= !(1 << (i % 64));
                }
            }
            keep
        });
        let early = sum.early.iter().filter_map(|e| slots.binary_search(e).ok()).collect();
        Flow { tail, keep, early }
    }

    /// The slots held at the block's end, given those held at its start.
    fn through(&self, mut held: Vec<u64>) -> Vec<u64> {
        let Some(keep) = &self.keep else { return self.tail.clone() };
        for ((h, k), t) in held.iter_mut().zip(keep).zip(&self.tail) {
            *h = (*h & k) | t;
        }
        held
    }
}

/// Count the loads of a frame slot made while the register the slot was stored
/// from still holds the value: on every path into the load, a store of the same
/// bytes filled the slot, and neither an [`Event::Clobber`] nor a write to any
/// of those bytes followed. `events` are (block, order in block, event);
/// `preds` gives a block's predecessors. In a function past [`MAX_BLOCKS`], or
/// one the analysis has not settled on after [`MAX_ROUNDS`], only loads in the
/// store's own block count.
pub(crate) fn homed(mut events: Vec<(BlockId, u32, Event)>, preds: &dyn Fn(BlockId) -> Vec<BlockId>) -> u32 {
    events.sort_by_key(|&(b, order, _)| (b, order));
    let mut count = 0;
    let mut blocks: Vec<(BlockId, Summary)> = Vec::new();
    for (block, _, event) in events {
        if blocks.last().map(|(b, _)| *b) != Some(block) {
            blocks.push((block, Summary::default()));
        }
        let Some((_, sum)) = blocks.last_mut() else { continue };
        match event {
            Event::Store(off, size) | Event::Kill(off, size) => {
                let slot = (off, size);
                if !sum.clobbers {
                    sum.kills.push(slot);
                }
                sum.tail.retain(|&t| !overlaps(t, slot));
                if matches!(event, Event::Store(..)) {
                    sum.tail.push(slot);
                }
            }
            Event::Load(off, size) if sum.tail.contains(&(off, size)) => count += 1,
            Event::Load(off, size) if !sum.clobbers && !sum.kills.iter().any(|&k| overlaps(k, (off, size))) => {
                sum.early.push((off, size))
            }
            Event::Load(..) => {}
            Event::Clobber => {
                sum.tail.clear();
                sum.clobbers = true;
            }
        }
    }
    if blocks.iter().all(|(_, s)| s.early.is_empty()) {
        return count;
    }
    let mut slots: Vec<Slot> = blocks.iter().flat_map(|(_, s)| s.tail.iter().copied()).collect();
    if slots.is_empty() {
        return count;
    }
    slots.sort_unstable();
    slots.dedup();
    let mut order: Vec<BlockId> = blocks.iter().map(|(b, _)| *b).collect();
    let mut seen: crate::kuna_fasthash::FxHashSet<BlockId> = order.iter().copied().collect();
    let mut i = 0;
    while i < order.len() {
        if order.len() > MAX_BLOCKS {
            return count;
        }
        for p in preds(order[i]) {
            if seen.insert(p) {
                order.push(p);
            }
        }
        i += 1;
    }
    order.reverse();
    let pos: crate::kuna_fasthash::FxHashMap<BlockId, usize> = order.iter().enumerate().map(|(i, b)| (*b, i)).collect();
    let pred_pos: Vec<Vec<usize>> = order.iter().map(|&b| preds(b).iter().filter_map(|p| pos.get(p).copied()).collect()).collect();
    let words = slots.len().div_ceil(64);
    let mut flow: Vec<Option<Flow>> = order.iter().map(|_| None).collect();
    for (b, sum) in &blocks {
        flow[pos[b]] = Some(Flow::new(sum, &slots));
    }
    // Slots held at each block's end. A block not yet reached holds every slot
    // (it is absent), the start of a must-analysis, so a loop keeps what its
    // entry and its latch both hold; a block with no predecessor holds none.
    let mut out: Vec<Option<Vec<u64>>> = vec![None; order.len()];
    let held_in = |p: usize, out: &[Option<Vec<u64>>]| -> Option<Vec<u64>> {
        if pred_pos[p].is_empty() {
            return Some(vec![0; words]);
        }
        let mut acc: Option<Vec<u64>> = None;
        for held in pred_pos[p].iter().filter_map(|&q| out[q].as_ref()) {
            match &mut acc {
                None => acc = Some(held.clone()),
                Some(a) => a.iter_mut().zip(held).for_each(|(x, y)| *x &= y),
            }
        }
        acc
    };
    let mut settled = false;
    for _ in 0..MAX_ROUNDS {
        let mut changed = false;
        for p in 0..order.len() {
            let Some(held) = held_in(p, &out) else { continue };
            let next = match &flow[p] {
                Some(f) => f.through(held),
                None => held,
            };
            if out[p].as_ref() != Some(&next) {
                out[p] = Some(next);
                changed = true;
            }
        }
        if !changed {
            settled = true;
            break;
        }
    }
    if !settled {
        return count;
    }
    for (p, f) in flow.iter().enumerate() {
        let (Some(f), Some(held)) = (f, held_in(p, &out)) else { continue };
        count += f.early.iter().filter(|&&i| held[i / 64] >> (i % 64) & 1 == 1).count() as u32;
    }
    count
}

/// Is the loaded value `vn`, moved or not, only stored on: a copy from memory
/// to memory? A call it is still in a register at is no use of it.
fn copied_on(fd: &Funcdata, vn: VarnodeId) -> bool {
    let members = family(fd, vn);
    let mut stores = 0;
    for &m in &members {
        let Some(v) = fd.vbank().get(m) else { return false };
        for op in v.descend_iter() {
            match fd.obank().get(op) {
                Some(o) if o.code() == OpCode::CPUI_STORE && o.get_in(2) == Some(m) && o.get_in(1) != Some(m) => stores += 1,
                Some(o) if o.code() == OpCode::CPUI_INDIRECT => {}
                Some(o) if matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) && o.get_in(0) != Some(m) => {}
                Some(o) if is_move(o.code()) && o.get_out().is_some_and(|x| members.contains(&x)) => {}
                _ => return false,
            }
        }
    }
    stores > 0
}

/// Does `vn` hold the incoming value of a register no parameter arrives in,
/// moved or not: a callee-saved register or the return address, which a
/// prologue saves and an epilogue restores?
fn saved_register(fd: &Funcdata, vn: VarnodeId) -> bool {
    let mut cur = vn;
    for _ in 0..WALK_DEPTH {
        let Some(v) = fd.vbank().get(cur) else { return false };
        let Some(def) = v.get_def().and_then(|d| fd.obank().get(d)) else {
            return v.is_input() && !fd.get_func_proto().possible_input_param(&v.get_addr(), v.get_size());
        };
        match def.get_in(0).filter(|_| is_move(def.code())) {
            Some(next) => cur = next,
            None => return false,
        }
    }
    false
}

/// Is `vn` the result of a load, through copies?
fn loaded(fd: &Funcdata, vn: VarnodeId) -> bool {
    let mut cur = vn;
    for _ in 0..WALK_DEPTH {
        let Some(def) = fd.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
            return false;
        };
        if def.code() == OpCode::CPUI_LOAD {
            return true;
        }
        match def.get_in(0).filter(|_| is_move(def.code())) {
            Some(next) => cur = next,
            None => return false,
        }
    }
    false
}

/// Does nothing but an INDIRECT read `vn`?
fn unread(fd: &Funcdata, vn: VarnodeId) -> bool {
    fd.vbank().get(vn).is_none_or(|v| v.descend_iter().all(|op| fd.obank().get(op).is_none_or(|o| o.code() == OpCode::CPUI_INDIRECT)))
}

/// What [`evidence`] notes of a frame access or call until it knows whether
/// the verdict needs [`homed`]: offset, size and the value loaded or stored.
enum Raw {
    Store(i64, int4, VarnodeId),
    Load(i64, int4, VarnodeId),
    Clobber,
}

/// Collect the [`Evidence`] for `fd`; `None` without a stack pointer input.
pub fn evidence(fd: &Funcdata) -> Option<Evidence> {
    let stack = fd.get_arch().manage().get_stack_space()?.clone();
    let sp = fd.find_spacebase_input(&stack)?;
    let sp_offset = fd.vbank().get(sp)?.get_offset();
    let mut frame = Frame { fd, sp, sp_offset, memo: Default::default(), preserved: Default::default() };
    let entry = fd.bblocks_ref().get_start_block(fd.bblocks_root_pub()).ok();
    // A slot in the function's own frame; the caller's side (a register
    // parameter's home or save area) is used by optimized code too.
    let grows_down = stack.stack_grows_negative();
    let own = move |off: i64| if grows_down { off < 0 } else { off > 0 };
    let mut ev = Evidence::default();
    // Frame loads as (instruction, frame offset, register filled).
    let mut loads: Vec<(u64, i64, Option<u64>)> = Vec::new();
    // Callee-saved registers written with a value of the body's own.
    let mut writes: Vec<(u64, u64)> = Vec::new();
    // Callee-saved registers the entry block points at the frame, with the offset.
    let mut setups: Vec<(u64, i64)> = Vec::new();
    let mut calls: Vec<u64> = Vec::new();
    let record_kept = fd.get_arch().frame_record_kept;
    let frameless_homed = fd.get_arch().frameless_home;
    let collect = record_kept || frameless_homed;
    let mut raws: Vec<(BlockId, u32, Raw, u64)> = Vec::new();
    let ops: Vec<OpId> = fd.obank().iter_alive().collect();
    for op in ops {
        let Some(o) = fd.obank().get(op) else { continue };
        let at = o.get_addr().get_offset();
        let mut raw = |r: Raw| {
            if let Some(b) = o.get_parent().filter(|_| collect) {
                raws.push((b, o.get_seq_num().get_order(), r, at));
            }
        };
        let size = |v: Option<VarnodeId>| v.and_then(|v| fd.vbank().get(v)).map_or(0, |v| v.get_size());
        match o.code() {
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                calls.push(at);
                raw(Raw::Clobber);
            }
            OpCode::CPUI_LOAD | OpCode::CPUI_STORE => {
                let address = o.get_in(1).and_then(|a| frame.offset(a));
                match (o.code(), address, o.get_out(), o.get_in(2)) {
                    (OpCode::CPUI_STORE, None, ..) => raw(Raw::Clobber),
                    (OpCode::CPUI_LOAD, Some((offset, _)), Some(out), _) if own(offset) => {
                        raw(Raw::Load(offset, size(Some(out)), out))
                    }
                    (OpCode::CPUI_STORE, Some((offset, _)), _, Some(value)) if own(offset) => {
                        raw(Raw::Store(offset, size(Some(value)), value))
                    }
                    _ => {}
                }
                if let Some((offset, fp)) = address {
                    if fp {
                        ev.frame_pointer += 1;
                    }
                    if o.code() == OpCode::CPUI_LOAD {
                        let reg = o
                            .get_out()
                            .and_then(|v| fd.vbank().get(v))
                            .filter(|v| v.get_space().get_type() == spacetype::IPTR_PROCESSOR)
                            .map(|v| v.get_offset());
                        loads.push((at, offset, reg));
                    }
                }
            }
            OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL => continue,
            _ => {}
        }
        let Some(out_id) = o.get_out() else { continue };
        let Some(out) = fd.vbank().get(out_id) else { continue };
        if out.get_offset() == sp_offset || out.get_size() < 4 || !frame.preserved(out) {
            continue;
        }
        match frame.offset(out_id) {
            None if !restores(fd, o) => writes.push((out.get_offset(), at)),
            Some((off, _)) if o.get_parent() == entry && copies_sp(fd, o, sp_offset) => {
                setups.push((out.get_offset(), off));
            }
            _ => {}
        }
    }
    // A load at a call reads the callee's stack argument, and a register a
    // call writes is its return address; neither is the body's own.
    calls.sort_unstable();
    loads.retain(|(at, _, _)| calls.binary_search(at).is_err());
    writes.retain(|(_, at)| calls.binary_search(at).is_err());
    let inputs: Vec<VarnodeId> = fd.vbank().iter_def_flag(crate::varnode::varnode_flags::input).collect();
    let mut saved: Vec<u64> = Vec::new();
    for vn in inputs {
        let Some(v) = fd.vbank().get(vn) else { continue };
        if vn == sp || v.get_space().get_type() != spacetype::IPTR_PROCESSOR {
            continue;
        }
        let reg = v.get_offset();
        let preserved = frame.preserved(v);
        let param = fd.get_func_proto().possible_input_param(&v.get_addr(), v.get_size());
        if !preserved && !param {
            continue;
        }
        let members = family(fd, vn);
        if preserved {
            let slots = save_slots(fd, &mut frame, &members);
            if !slots.is_empty() {
                saved.push(reg);
                ev.frame_setup |= setups.iter().any(|&(r, off)| r == reg && slots.contains(&off));
            }
        }
        if !param {
            continue;
        }
        match classify(fd, &mut frame, &members, entry, &own) {
            Use::Live => ev.live += 1,
            Use::Idle => {}
            Use::Spilled(offsets) => {
                if offsets.iter().any(|&off| loads.iter().any(|&(_, o, r)| o == off && r != Some(reg))) {
                    ev.spilled += 1;
                } else {
                    ev.stored += 1;
                }
            }
        }
    }
    let mut reused: Vec<u64> = writes.into_iter().map(|(r, _)| r).filter(|r| saved.contains(r)).collect();
    reused.sort_unstable();
    reused.dedup();
    ev.callee_saved = reused.len() as u32;
    ev.record_kept = record_kept;
    let framed = ev.frame_setup || (ev.stored == 0 && ev.frame_pointer > 0);
    ev.frameless = frameless_homed && !framed && ev.frame_pointer == 0;
    if (record_kept && framed || ev.frameless) && ev.live == 0 && ev.spilled == 0 && ev.callee_saved == 0 {
        let events = raws
            .into_iter()
            .filter_map(|(b, order, r, at)| {
                let e = match r {
                    Raw::Clobber => Event::Clobber,
                    Raw::Load(_, _, out) if calls.binary_search(&at).is_ok() || copied_on(fd, out) => return None,
                    // An epilogue's pop of an argument register pushed only to keep
                    // the stack aligned reloads a value nothing reads.
                    Raw::Load(_, _, out) if ev.frameless && unread(fd, out) => return None,
                    Raw::Load(off, size, _) => Event::Load(off, size),
                    Raw::Store(off, size, value) if saved_register(fd, value) => Event::Kill(off, size),
                    // Without a frame pointer, a value read from memory (the stack
                    // protector's canary, a global) is stored and checked again by
                    // optimized code too.
                    Raw::Store(off, size, value) if ev.frameless && loaded(fd, value) => Event::Kill(off, size),
                    Raw::Store(off, size, _) => Event::Store(off, size),
                };
                Some((b, order, e))
            })
            .collect();
        let preds = |b: BlockId| {
            let bl = fd.bblocks_ref().block(b);
            (0..bl.size_in()).map(|i| bl.get_in(i)).collect::<Vec<_>>()
        };
        ev.homed = homed(events, &preds);
    }
    Some(ev)
}

#[cfg(test)]
mod tests;
