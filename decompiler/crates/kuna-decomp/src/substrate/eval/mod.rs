//! Semantic evaluation substrate (M1 spike).
//!
//! A small **concrete** forward pcode interpreter over a [`Funcdata`] at the
//! raw post-lift / post-flow level: explicit `CPUI_LOAD`/`STORE`/`CALL`, before
//! heritage links defs and before optimizing actions lower memory into
//! `CPUI_INDIRECT`. Ops run in stable instruction-address order (the M1 decode
//! region is branch-free).
//!
//! State is a single byte-addressable map over every space (see
//! [`ConcreteEval`]), not a `VarnodeId -> u64` table. Two raw-FD facts force
//! this: the lifter mints a fresh [`VarnodeId`] per operand occurrence for one
//! physical register and leaves `get_def()` unlinked (so the demand/def-chain
//! [`crate::kuna_emulatefunction::EmulateFunction`] cannot run here), and SIMD
//! decoders are lifted as byte-wide vector lanes later read as 16-byte values.
//! Scalar arithmetic delegates to the engine's `OpBehavior`; wide `PIECE` /
//! `SUBPIECE` / `COPY` are handled at byte level because `uintb` is 64-bit.
//!
//! RAM reads fall back to the immutable LoadImage; writes never mutate it.
//! Calls go through a [`CallPolicy`]; the built-in policy models the leaf
//! AArch64 argument registers when the raw CALL has no explicit inputs.
//! Control-flow-order execution ([`ConcreteEval::run_control_flow`]) follows
//! branches/loops and internal calls are lifted/recursed generically
//! ([`RecursiveCallPolicy`]); broader region abstraction and non-AArch64 ABIs
//! are later milestones.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::AddrSpace;
use kuna_base::types::uintb;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::funcdata::Funcdata;

pub mod abi;
pub mod ground;
pub mod initdecode;
pub mod recursive;
mod kuna_controlground;

pub use ground::{addressed_ground, join_all, BindingTime, TrackedByte, UnknownSite};
pub use recursive::RecursiveCallPolicy;

/// Configuration for one evaluation run.
#[derive(Debug, Clone)]
pub struct EvalConfig {
    /// Tolerate an unresolvable register input (SP/parameter/PC base) as
    /// concrete 0 instead of aborting the op. The zero-filled byte is typed
    /// [`BindingTime::Dynamic`], so the tolerance can keep an evaluation
    /// running while every dependent byte is barred from an authoritative
    /// overlay. Strict mode (`false`) aborts the op instead.
    pub zero_unknown_inputs: bool,
}

impl Default for EvalConfig {
    fn default() -> Self {
        EvalConfig {
            zero_unknown_inputs: false,
        }
    }
}

/// Architecture-neutral stack placement for seeding a standalone entry.
/// The driver resolves the stack-pointer register location from the cspec; the
/// core only writes bytes, so it stays free of any per-architecture table.
#[derive(Clone, Copy, Debug)]
pub struct StackSeed {
    /// `(space index, byte offset)` of the stack-pointer register.
    pub sp_loc: (u32, u64),
    /// Stack pointer register width in bytes.
    pub sp_size: u32,
    /// Synthetic stack region `[base, base+size)` in RAM.
    pub base: u64,
    pub size: u64,
}

/// Sentinel return address pushed at `[SP]` so a stack-returning epilogue can
/// load a concrete value; the control-flow runner stops at RETURN regardless.
pub const STACK_SENTINEL: u64 = 0x4000_0000;
/// Default synthetic stack base (high, outside image segments).
pub const STACK_BASE: u64 = 0x7000_0000;
pub const STACK_SIZE: u64 = 0x20_0000;

/// Counters / diagnostics from a run.
#[derive(Debug, Default, Clone)]
pub struct EvalStats {
    pub loads: u64,
    pub stores: u64,
    pub calls: u64,
    pub ops_executed: u64,
    pub zero_inputs: u64,
    /// RAM stores whose value or address is not fully `Static`; they stay in
    /// the evaluator state but never enter an authoritative overlay.
    pub unproven_stores: u64,
    /// Capped sample of the unproven RAM writes, for the agent-facing report.
    pub unknown_sites: Vec<UnknownSite>,
    pub unsupported: Vec<String>,
}

/// Outcome of evaluating one function region.
#[derive(Debug)]
pub struct EvalReport {
    pub stats: EvalStats,
    pub overlay_bytes: usize,
}

/// Policy for an internal `CPUI_CALL`. Returning `false` means "not modeled".
pub trait CallPolicy {
    fn handle(
        &mut self,
        ev: &mut ConcreteEval<'_>,
        target: u64,
        args: &[u64],
    ) -> KunaResult<bool>;
}

/// Policy that models no calls (used when recursively running a leaf callee
/// that itself contains no calls).
pub struct NoopPolicy;

impl CallPolicy for NoopPolicy {
    fn handle(
        &mut self,
        _ev: &mut ConcreteEval<'_>,
        _target: u64,
        _args: &[u64],
    ) -> KunaResult<bool> {
        Ok(false)
    }
}

/// Maximum unproven-site samples retained per evaluation.
const UNKNOWN_SITE_CAP: usize = 32;

/// Concrete forward pcode evaluator with a byte-addressable machine state.
///
/// All spaces — registers, temporaries and RAM — share one flat byte map keyed
/// by `(space index, byte offset)`, exactly like a `MemoryState` bank. This is
/// required because the raw lifter mints a fresh [`VarnodeId`] per operand
/// occurrence (the same `register@0x4040` is the ADRP output id 97 and the ADD
/// input id 102) and because vector registers are lifted as individual byte
/// varnodes (`V[i] ^= key[i]` over `0x5000..`) that are later read back as one
/// 16-byte value. A location/byte map resolves both without SSA or width tricks.
/// Each byte carries a [`BindingTime`]; RAM reads fall back to the immutable
/// LoadImage (typed `Static`) and writes never mutate it.
pub struct ConcreteEval<'a> {
    fd: &'a Funcdata,
    cfg: EvalConfig,
    /// Written bytes for every space (register/unique/RAM), each paired with
    /// the binding time that proves or disqualifies it. Keyed by
    /// `(space index, offset)`, so the engine is architecture-neutral: a
    /// caller and its callee share the same space geometry and pass arguments
    /// simply by the register bytes the caller already wrote.
    state: BTreeMap<(u32, u64), TrackedByte>,
    uncertain_spaces: BTreeSet<u32>,
    control_complete: bool,
    pub stats: EvalStats,
}

impl<'a> ConcreteEval<'a> {
    pub fn new(fd: &'a Funcdata, cfg: EvalConfig) -> Self {
        ConcreteEval {
            fd,
            cfg,
            state: BTreeMap::new(),
            uncertain_spaces: BTreeSet::new(),
            control_complete: true,
            stats: EvalStats::default(),
        }
    }

    fn loc_of(&self, vn: VarnodeId) -> Option<(u32, u64)> {
        let v = self.fd.vbank().get(vn)?;
        Some((v.get_space().get_index() as u32, v.get_offset()))
    }

    /// Seed a concrete stack pointer and a sentinel return slot. This makes
    /// stack-returning epilogues (x86 `ret` reads `[rsp]`) resolve instead of
    /// reading address 0. Both are driver-injected assumptions, so every byte
    /// here is [`BindingTime::Axiom`]: they drive the evaluation but can never
    /// by themselves make a global write admissible to the overlay. The
    /// immutable image is untouched. Little-endian encoding matches the
    /// current AArch64/x86-64 targets; big-endian seeding follows space order.
    pub fn seed_stack(&mut self, seed: StackSeed) -> KunaResult<()> {
        let sp = seed.base + seed.size - seed.sp_size as u64;
        let (sp_space, sp_off) = seed.sp_loc;
        for i in 0..seed.sp_size {
            self.state.insert(
                (sp_space, sp_off + i as u64),
                TrackedByte::new_axiom(((sp >> (8 * i)) & 0xff) as u8),
            );
        }
        let ram_idx = self.ram_space()?.get_index() as u32;
        for i in 0..seed.sp_size {
            self.state.insert(
                (ram_idx, sp + i as u64),
                TrackedByte::new_axiom(((STACK_SENTINEL >> (8 * i)) & 0xff) as u8),
            );
        }
        Ok(())
    }

    /// Write canonical little-endian tracked bytes of a value varnode into the
    /// state; every destination byte takes the joined ground of the inputs.
    fn put_tracked(&mut self, vn: VarnodeId, bytes: Vec<TrackedByte>) {
        let Some((idx, off)) = self.loc_of(vn) else { return };
        for (i, b) in bytes.into_iter().enumerate() {
            self.state.insert((idx, off.wrapping_add(i as u64)), b);
        }
    }

    fn put_value(&mut self, vn: VarnodeId, val: uintb, ground: BindingTime) {
        let size = self.fd.vbank().get(vn).map(|v| v.get_size() as usize).unwrap_or(8).max(1);
        let mut bytes = vec![TrackedByte { value: 0, ground }; size];
        let le = val.to_le_bytes();
        for i in 0..size.min(8) {
            bytes[i].value = le[i];
        }
        self.put_tracked(vn, bytes);
    }

    /// Resolve a varnode to exactly `want` canonical little-endian tracked
    /// bytes, gathering consecutive byte locations (so a wide read reassembles
    /// byte writes / vector lanes). Constants and image reads are `Static`;
    /// unknown register bytes are `Dynamic` zero in tolerant mode.
    fn input_tracked(&mut self, vn: VarnodeId, want: usize) -> KunaResult<Vec<TrackedByte>> {
        let v = self
            .fd
            .vbank()
            .get(vn)
            .ok_or_else(|| KunaError::lowlevel("eval: dangling varnode"))?;
        let spc = v.get_space();
        let idx = spc.get_index() as u32;
        let off = v.get_offset();
        if v.is_constant() {
            let mut out = vec![TrackedByte::new_static(0); want];
            let le = off.to_le_bytes();
            for i in 0..want.min(8) {
                out[i].value = le[i];
            }
            return Ok(out);
        }
        let mut out = Vec::with_capacity(want);
        let mut missing = false;
        for i in 0..want {
            let a = off.wrapping_add(i as u64);
            if let Some(b) = self.state.get(&(idx, a)) {
                out.push(*b);
            } else if spc.get_name() == "ram" {
                let addr = Address::new(Rc::clone(spc), a);
                let b = self.fd.get_arch().get_load_image_value(&addr, 1)? as u8;
                out.push(TrackedByte {
                    value: b,
                    ground: self.image_ground(idx),
                });
            } else {
                missing = true;
                out.push(TrackedByte::new_dynamic(0));
            }
        }
        if missing {
            self.stats.zero_inputs += 1;
            if !self.cfg.zero_unknown_inputs {
                return Err(KunaError::lowlevel(format!(
                    "eval: undefined {:#x} varnode in {}",
                    off,
                    spc.get_name()
                )));
            }
        }
        Ok(out)
    }

    /// Execute the branch-free region in address order.
    pub fn run(&mut self, policy: &mut dyn CallPolicy) -> KunaResult<EvalReport> {
        let mut ops: Vec<(u64, OpId)> = self
            .fd
            .obank()
            .iter_alive()
            .map(|id| (self.fd.obank().get(id).map(|o| o.get_addr().get_offset()).unwrap_or(0), id))
            .collect();
        // Stable sort: equal-address ops keep arena (emission) order.
        ops.sort_by_key(|(addr, _)| *addr);

        for (addr, id) in ops {
            let Some(op) = self.fd.obank().get(id) else { continue };
            let code = op.code();
            if matches!(
                code,
                OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_BRANCHIND
                    | OpCode::CPUI_RETURN | OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT
                    | OpCode::CPUI_SEGMENTOP | OpCode::CPUI_CPOOLREF | OpCode::CPUI_NEW
            ) {
                continue;
            }
            if let Err(e) = self.exec_op(id, policy) {
                self.stats
                    .unsupported
                    .push(format!("@{addr:#x} {code:?}: {e}"));
            } else {
                self.stats.ops_executed += 1;
            }
        }

        Ok(EvalReport {
            stats: self.stats.clone(),
            overlay_bytes: self.state.len(),
        })
    }

    /// Execute a function in control-flow order with a bounded step budget.
    ///
    /// Follows the lifted basic-block CFG. Non-static conditions evaluate both
    /// arms to their common postdominator and merge byte proofs. The shared
    /// step budget bounds loops and forks; incomplete paths withdraw proofs.
    pub fn run_control_flow(
        &mut self,
        policy: &mut dyn CallPolicy,
        max_steps: u64,
    ) -> KunaResult<u64> {
        self.run_grounded_flow(policy, max_steps)
    }

    /// Run a leaf callee on a clone of the current state, then merge its RAM
    /// writes back. Register/unique writes are local to the callee (the W1
    /// helpers return void and only mutate memory); RAM effects are the result.
    pub fn run_callee(&mut self, callee: &Funcdata, max_steps: u64) -> KunaResult<()> {
        let cfg = EvalConfig {
            zero_unknown_inputs: self.cfg.zero_unknown_inputs,
        };
        let mut child = ConcreteEval::new(callee, cfg);
        child.state = self.state.clone();
        child.uncertain_spaces = self.uncertain_spaces.clone();
        let mut noop = NoopPolicy;
        child.run_control_flow(&mut noop, max_steps)?;
        let complete = child.control_complete;
        self.merge_stats(child.stats);
        let ram_idx = self.ram_space()?.get_index() as u32;
        if child.uncertain_spaces.contains(&ram_idx) {
            self.uncertain_spaces.insert(ram_idx);
        }
        for ((space, off), byte) in child.state {
            if space == ram_idx {
                self.state.insert((space, off), byte);
            }
        }
        if complete {
            Ok(())
        } else {
            Err(KunaError::lowlevel("callee control-flow incomplete"))
        }
    }

    /// A code-space [`Address`] for a numeric target (for callee lifting).
    pub fn code_address(&self, off: u64) -> Address {
        let space = self
            .fd
            .get_arch()
            .manage()
            .get_space_by_name("code")
            .or_else(|| self.fd.get_arch().manage().get_default_code_space())
            .map(Rc::clone)
            .unwrap_or_else(|| self.ram_space().expect("ram space"));
        Address::new(space, off)
    }

    /// Type every cspec output (return) register `Dynamic` after an unmodeled
    /// call. Leaving the caller's stale bytes in place would let a missing
    /// model flow onward as apparently `Static` evidence (e.g. an argument
    /// pointer masquerading as a `strlen` result); the ABI gives the callee
    /// free rein over these slots, so the only sound residue is unknown.
    /// Register-space outputs only — stack return slots are not reachable
    /// without a modeled frame.
    pub fn clobber_call_outputs(&mut self) {
        let Some(model) = self.fd.get_arch().defaultfp.as_ref() else {
            return;
        };
        let Some(outputs) = model.output_list() else {
            return;
        };
        for entry in outputs.get_entry() {
            let spc = entry.get_space();
            if spc.get_name() != "register" {
                continue;
            }
            for i in 0..entry.get_size().max(0) as u64 {
                self.write_tracked(
                    spc,
                    entry.get_base().wrapping_add(i),
                    TrackedByte::new_dynamic(0),
                );
            }
        }
    }

    fn exec_op(
        &mut self,
        id: OpId,
        policy: &mut dyn CallPolicy,
    ) -> KunaResult<()> {
        let op = self
            .fd
            .obank()
            .get(id)
            .ok_or_else(|| KunaError::lowlevel("eval: dangling op"))?;
        let code = op.code();

        if code == OpCode::CPUI_STORE {
            let sp_vn = op.get_in(0).ok_or_else(|| KunaError::lowlevel("store: space"))?;
            let addr_vn = op.get_in(1).ok_or_else(|| KunaError::lowlevel("store: addr"))?;
            let val_vn = op.get_in(2).ok_or_else(|| KunaError::lowlevel("store: value"))?;
            let spc = self.space_from_const(sp_vn)?;
            let (off, addr_ground) = self.input_value_tracked(addr_vn)?;
            let size = self.fd.vbank().get(val_vn).map(|v| v.get_size() as usize).unwrap_or(8).max(1);
            let mut bytes = self.input_tracked(val_vn, size)?;
            if spc.is_big_endian() {
                bytes.reverse();
            }
            let is_ram = spc.get_name() == "ram";
            if addr_ground == BindingTime::Dynamic {
                self.invalidate_space(spc.get_index() as u32);
            }
            for (i, mut b) in bytes.into_iter().enumerate() {
                // A store is a (address, value) pair: see `addressed_ground`.
                b.ground = addressed_ground(addr_ground, b.ground);
                let addr = off.wrapping_add(i as u64);
                if is_ram && !b.ground.is_static() {
                    self.stats.unproven_stores += 1;
                    if self.stats.unknown_sites.len() < UNKNOWN_SITE_CAP {
                        self.stats.unknown_sites.push(UnknownSite { addr, ground: b.ground });
                    }
                }
                self.write_tracked(&spc, addr, b);
            }
            self.stats.stores += 1;
            return Ok(());
        }

        if code == OpCode::CPUI_CALL || code == OpCode::CPUI_CALLIND {
            self.stats.calls += 1;
            let target_vn = op.get_in(0).ok_or_else(|| KunaError::lowlevel("call: target"))?;
            let target = self.resolve_call_target(target_vn)?;
            // Generic argument collection: explicit p-code inputs only. For raw
            // pre-prototype CALLs these are absent and the target receives its
            // arguments through the shared byte state (registers the caller
            // wrote), which `run_callee` clones — no architecture ABI table is
            // needed. A policy that wants a concrete argument vector can resolve
            // register locations through a cspec-backed [`abi::Abi`].
            let mut args: Vec<uintb> = Vec::new();
            let nargs = op.num_input().saturating_sub(1);
            for s in 1..=nargs {
                if let Some(vn) = op.get_in(s) {
                    args.push(self.input_value(vn)?);
                }
            }
            if !policy.handle(self, target, &args)? {
                self.stats
                    .unsupported
                    .push(format!("call {target:#x} args={args:?}"));
                // The callee is ABI-permitted to overwrite its return slots;
                // without a model their stale caller values are not evidence.
                self.clobber_call_outputs();
            }
            return Ok(());
        }

        // LOAD: read memory and define the output varnode. The loaded bytes
        // keep their content ground; only a `Dynamic` address (an unknown
        // pointer) forces the result dynamic, since the selected byte itself
        // is then unknowable. An `Axiom` address is the concrete synthetic
        // stack, so spilling a static value there and reloading it preserves
        // the value's ground rather than tainting it.
        if code == OpCode::CPUI_LOAD {
            let sp_vn = op.get_in(0).ok_or_else(|| KunaError::lowlevel("load: space"))?;
            let addr_vn = op.get_in(1).ok_or_else(|| KunaError::lowlevel("load: addr"))?;
            let spc = self.space_from_const(sp_vn)?;
            let (off, addr_ground) = self.input_value_tracked(addr_vn)?;
            let out_vn = op.get_out().ok_or_else(|| KunaError::lowlevel("load: out"))?;
            let out_size = self.fd.vbank().get(out_vn).map(|v| v.get_size() as usize).unwrap_or(8).max(1);
            let mut bytes = self.read_bytes_tracked(&spc, off, out_size)?;
            if spc.is_big_endian() {
                bytes.reverse();
            }
            for b in &mut bytes {
                b.ground = addressed_ground(addr_ground, b.ground);
            }
            self.put_tracked(out_vn, bytes);
            self.stats.loads += 1;
            return Ok(());
        }

        // Structural ops that can exceed 64 bits are handled at byte level; the
        // scalar OpBehavior is uintb-only and would truncate wide CONCAT chains.
        let out_vn = op.get_out().ok_or_else(|| KunaError::lowlevel("op: no output"))?;
        let out_size = self.fd.vbank().get(out_vn).map(|v| v.get_size() as usize).unwrap_or(8);
        if code == OpCode::CPUI_PIECE {
            let in0 = op.get_in(0).ok_or_else(|| KunaError::lowlevel("piece: hi"))?;
            let in1 = op.get_in(1).ok_or_else(|| KunaError::lowlevel("piece: lo"))?;
            let s0 = self.fd.vbank().get(in0).map(|v| v.get_size() as usize).unwrap_or(1);
            let s1 = self.fd.vbank().get(in1).map(|v| v.get_size() as usize).unwrap_or(1);
            let hi = self.input_tracked(in0, s0)?;
            let lo = self.input_tracked(in1, s1)?;
            // integer = hi << (8*s1) | lo  -> canonical LE bytes [lo, hi].
            let mut out = lo;
            out.extend_from_slice(&hi);
            self.put_tracked(out_vn, out);
            return Ok(());
        }
        if code == OpCode::CPUI_SUBPIECE {
            let val_vn = op.get_in(0).ok_or_else(|| KunaError::lowlevel("subpiece: val"))?;
            let off_vn = op.get_in(1).ok_or_else(|| KunaError::lowlevel("subpiece: off"))?;
            let src_size = self.fd.vbank().get(val_vn).map(|v| v.get_size() as usize).unwrap_or(out_size);
            let src = self.input_tracked(val_vn, src_size)?;
            let (off, off_ground) = self.input_value_tracked(off_vn)?;
            let off = off as usize;
            let mut out = vec![TrackedByte::new_dynamic(0); out_size];
            for i in 0..out_size {
                if let Some(b) = src.get(off + i) {
                    out[i] = *b;
                }
                out[i].ground = out[i].ground.join(off_ground);
            }
            self.put_tracked(out_vn, out);
            return Ok(());
        }
        if code == OpCode::CPUI_COPY {
            let in0 = op.get_in(0).ok_or_else(|| KunaError::lowlevel("copy: in"))?;
            let b = self.input_tracked(in0, out_size)?;
            self.put_tracked(out_vn, b);
            return Ok(());
        }

        // Generic unary/binary arithmetic via the SLEIGH OpBehavior. The value
        // is computed concretely; the ground is the join of every operand, so a
        // dynamic/axiom input taints the result without aborting the run.
        let behave = self
            .fd
            .get_arch()
            .op_behavior(code)
            .cloned()
            .ok_or_else(|| KunaError::lowlevel(format!("eval: no behavior for {code:?}")))?;

        let (val, ground) = if behave.is_unary() {
            let in0 = op.get_in(0).ok_or_else(|| KunaError::lowlevel("unary: in0"))?;
            let (v0, g0) = self.input_value_tracked(in0)?;
            let s0 = self.fd.vbank().get(in0).map(|v| v.get_size()).unwrap_or(out_size as i32);
            (behave.evaluate_unary(out_size as i32, s0, v0)?, g0)
        } else {
            let in0 = op.get_in(0).ok_or_else(|| KunaError::lowlevel("binary: in0"))?;
            let in1 = op.get_in(1).ok_or_else(|| KunaError::lowlevel("binary: in1"))?;
            let (v0, g0) = self.input_value_tracked(in0)?;
            let (v1, g1) = self.input_value_tracked(in1)?;
            let s0 = self.fd.vbank().get(in0).map(|v| v.get_size()).unwrap_or(out_size as i32);
            (
                behave.evaluate_binary(out_size as i32, s0, v0, v1)?,
                g0.join(g1),
            )
        };
        self.put_value(out_vn, val, ground);
        Ok(())
    }

    /// Resolve an input varnode to its concrete scalar value (≤64 bits) for the
    /// engine's `OpBehavior`. Wide values use [`Self::input_bytes`].
    fn input_value(&mut self, vn: VarnodeId) -> KunaResult<uintb> {
        Ok(self.input_value_tracked(vn)?.0)
    }

    /// Scalar value paired with the joined binding time of its bytes.
    fn input_value_tracked(&mut self, vn: VarnodeId) -> KunaResult<(uintb, BindingTime)> {
        let size = self
            .fd
            .vbank()
            .get(vn)
            .map(|v| v.get_size() as usize)
            .unwrap_or(8)
            .clamp(1, 8);
        let bytes = self.input_tracked(vn, size)?;
        let ground = join_all(&bytes);
        let mut v = 0u64;
        for (i, b) in bytes.iter().enumerate() {
            v |= (b.value as u64) << (8 * i);
        }
        Ok((v, ground))
    }

    /// All RAM-space writes with their raw values, including `Axiom` and
    /// `Dynamic` residuals. Offline audit tools (`kuna decode-init`, golden
    /// harnesses) use this for observation; authoritative overlays must use
    /// [`Self::proven_ram_patches`] instead.
    pub fn ram_patches(&self) -> KunaResult<BTreeMap<u64, u8>> {
        let ram = self.ram_space()?;
        let idx = ram.get_index() as u32;
        Ok(self
            .state
            .iter()
            .filter(|((s, _), _)| *s == idx)
            .map(|((_, off), b)| (*off, b.value))
            .collect())
    }

    /// RAM writes with per-byte binding times.
    pub fn ram_patches_grounded(&self) -> KunaResult<BTreeMap<u64, TrackedByte>> {
        let ram = self.ram_space()?;
        let idx = ram.get_index() as u32;
        Ok(self
            .state
            .iter()
            .filter(|((s, _), _)| *s == idx)
            .map(|((_, off), b)| (*off, *b))
            .collect())
    }

    /// The only patch set admissible to an authoritative image overlay: RAM
    /// writes whose every byte is [`BindingTime::Static`]. An `Axiom` stack
    /// transit or a `Dynamic` zero-fill dependency cannot appear here by
    /// construction, so unsound bytes are filtered at the type boundary rather
    /// than by a later heuristic check.
    pub fn proven_ram_patches(&self) -> KunaResult<BTreeMap<u64, u8>> {
        let ram = self.ram_space()?;
        let idx = ram.get_index() as u32;
        Ok(self
            .state
            .iter()
            .filter(|((s, _), b)| *s == idx && b.ground.is_static())
            .map(|((_, off), b)| (*off, b.value))
            .collect())
    }

    /// Read `n` tracked bytes at `off` in `spc`, state first then the immutable
    /// image (whose bytes are [`BindingTime::Static`]).
    pub fn read_bytes_tracked(
        &self,
        spc: &Rc<AddrSpace>,
        off: u64,
        n: usize,
    ) -> KunaResult<Vec<TrackedByte>> {
        let idx = spc.get_index() as u32;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let a = off.wrapping_add(i as u64);
            if let Some(b) = self.state.get(&(idx, a)) {
                out.push(*b);
            } else if spc.get_name() == "ram" {
                let addr = Address::new(Rc::clone(spc), a);
                let v = self.fd.get_arch().get_load_image_value(&addr, 1)?;
                out.push(TrackedByte {
                    value: v as u8,
                    ground: self.image_ground(idx),
                });
            } else {
                return Err(KunaError::lowlevel(format!(
                    "eval: no image/overlay for {} byte at {:#x}",
                    spc.get_name(),
                    a
                )));
            }
        }
        Ok(out)
    }

    /// Read `n` bytes at `off` in `spc`, state first then the immutable image.
    pub fn read_bytes(&self, spc: &Rc<AddrSpace>, off: u64, n: usize) -> KunaResult<Vec<u8>> {
        Ok(self
            .read_bytes_tracked(spc, off, n)?
            .into_iter()
            .map(|b| b.value)
            .collect())
    }

    pub fn read_byte(&self, spc: &Rc<AddrSpace>, off: u64) -> KunaResult<u8> {
        Ok(self.read_bytes(spc, off, 1)?[0])
    }

    pub fn write_tracked(&mut self, spc: &Rc<AddrSpace>, off: u64, b: TrackedByte) {
        self.state.insert((spc.get_index() as u32, off), b);
    }

    /// Read a byte span from the ram space.
    pub fn read_ram(&self, off: u64, n: usize) -> KunaResult<Vec<u8>> {
        let spc = self.ram_space()?;
        self.read_bytes(&spc, off, n)
    }

    /// Resolve a CALL slot-0 varnode to the callee entry address. Raw direct
    /// calls encode the target as an `fspec` side-table handle; fall back to a
    /// concrete/constant value for already-folded or indirect targets.
    fn resolve_call_target(&mut self, vn: VarnodeId) -> KunaResult<uintb> {
        if let Some(v) = self.fd.vbank().get(vn) {
            if v.get_space().get_name() == "fspec" {
                if let Some(info) = kuna_base::space::fspec_lookup(v.get_offset()) {
                    return Ok(info.entry.get_offset());
                }
                return Err(KunaError::lowlevel(format!(
                    "eval: fspec handle {:#x} not registered",
                    v.get_offset()
                )));
            }
            if v.is_constant() {
                return Ok(v.get_offset());
            }
        }
        self.input_value(vn)
    }

    /// The processor RAM space (`.rodata`/`.data` live here).
    pub fn ram_space(&self) -> KunaResult<Rc<AddrSpace>> {
        let manage = self.fd.get_arch().manage();
        if let Some(s) = manage.get_space_by_name("ram") {
            return Ok(Rc::clone(s));
        }
        manage
            .get_space(3)
            .cloned()
            .ok_or_else(|| KunaError::lowlevel("eval: no ram space"))
    }

    /// Collect a call input's concrete value when the engine already folded it
    /// to a constant; returns `None` otherwise.
    pub fn constant_input(&self, vn: VarnodeId) -> Option<u64> {
        let v = self.fd.vbank().get(vn)?;
        v.is_constant().then(|| v.get_offset())
    }

    fn space_from_const(&self, vn: VarnodeId) -> KunaResult<Rc<AddrSpace>> {
        let idx = self
            .fd
            .vbank()
            .get(vn)
            .map(|v| v.get_offset())
            .ok_or_else(|| KunaError::lowlevel("space const: dangling vn"))?;
        let manage = self.fd.get_arch().manage();
        if idx >= manage.num_spaces() as u64 {
            return Err(KunaError::lowlevel("space const: bad index"));
        }
        manage
            .get_space(idx as i32)
            .cloned()
            .ok_or_else(|| KunaError::lowlevel("space const: no space"))
    }
}
