//! (kuna) The upper half of a vector register that a narrow write zero-fills is
//! not part of the value a function returns.
//!
//! AAPCS64 returns a `double` in `d0`, the low doubleword of `q0`, and the
//! compiler spec's floating output entries are the whole 16-byte `q0`..`q3`.
//! SLEIGH models a scalar or 64-bit vector write (`scvtf d0,w0`, `fmul d0,..`,
//! `fadd v0.2s,..`) as the low lane plus a COPY of zero into each higher lane
//! of the register (`zext_zd`), so heritage gives the RETURN a second trial in
//! `q0`, its upper doubleword, holding a literal 0. Scoring accepts a constant
//! as returned (`ancestorOpUse` stops at the COPY), and the output fill-in
//! joins the two into a 16-byte `q0`: `undefined16 scale(int)` with
//! `v1._8_8_ = 0`. A `float` in `s0` is not affected: the dead-code trim of a
//! zero-extended return narrows it, but its masks are 64 bits wide, so it
//! cannot narrow a 16-byte value to its low 8 bytes.
//!
//! [`seed`] runs on the lifted p-code before heritage, while each instruction's
//! ops are still the ones SLEIGH emitted, and marks a COPY of zero into the
//! upper doubleword of a floating output entry wider than 8 bytes when its
//! instruction writes the low lane of that same register, at most 8 bytes of
//! it, and nothing but zero into the rest of the entry. Once heritage has run
//! this cannot be told apart from a 128-bit write whose upper half is zero
//! (`movi v0.2d,#0`, `ldr q0`): heritage splits that write into lanes, and
//! constant folding leaves a COPY of zero at the same instruction.
//!
//! Before the output fill-in, [`drop_zero_fill`] retires an active trial in the
//! upper doubleword of such an entry when its value at every RETURN is a
//! marked COPY, directly or through MULTIEQUALs. Beside at least one such path,
//! another may hand on the result of a call, `if (!a) return 0; return exp(a);`:
//! nothing says what the call left above `d0`, so one path must make a `double`
//! ([`makes_double`]): a load or a move that clears the upper half also starts a
//! 16-byte vector. A callee known to return more than 8 bytes refuses.
//!
//! The low lane is then the return value: `double scale(int)`, and a complex double or an
//! AAPCS64 aggregate of two doubles whose `d1` the function computes joins `d0` and
//! `d1` instead of returning `q0` with a zero upper half. A `float` in `s0`,
//! which the trim already narrows, is left alone. A 128-bit vector whose upper
//! half a 64-bit write zeroes (`fmov d0,d0`, `fmov d0,x0`, `ldr d0`) has the
//! same p-code as a returned `double` and returns as one. A declared output is
//! never touched.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class;
use crate::fspec::{ParamActive, ParamEntry};
use crate::funcdata::Funcdata;
use crate::kuna_ptrfromuse::is_float_op;
use crate::op::pcodeop_addlflags::kuna_zerofill;
use crate::op::PcodeOp;

/// The low bytes a narrow write keeps; above them a lane is zero fill.
const LOW_LANE: i32 = 8;

/// How many defining ops one RETURN input may be traced through.
const MAX_STEPS: usize = 32;

/// The floating output entries wider than [`LOW_LANE`] of `fd`'s model, or of
/// the default model before the function has one.
fn wide_entries(fd: &Funcdata) -> Vec<ParamEntry> {
    let proto = fd.get_func_proto();
    let model = if proto.has_model() { Some(proto.model()) } else { fd.get_arch().defaultfp.as_ref() };
    let Some(out) = model.and_then(|m| m.output_list()) else {
        return Vec::new();
    };
    out.get_entry()
        .iter()
        .filter(|e| e.get_type() == type_class::TYPECLASS_FLOAT && e.get_size() > LOW_LANE)
        .cloned()
        .collect()
}

/// Mark the COPYs of zero a narrow write leaves above its lane of a returnable
/// vector register. Runs on the freshly lifted p-code.
pub fn seed(fd: &mut Funcdata) {
    if fd.get_func_proto().is_output_locked() {
        return;
    }
    let wide = wide_entries(fd);
    if wide.is_empty() {
        return;
    }
    let mut marks: Vec<OpId> = Vec::new();
    let mut decided: Vec<(Address, usize, Option<i32>)> = Vec::new();
    for id in fd.obank().iter_alive() {
        if !is_zero_copy(fd, id) {
            continue;
        }
        let Some(op) = fd.obank().get(id) else { continue };
        let Some(out) = op.get_out().and_then(|v| fd.vbank().get(v)) else { continue };
        let Some((e, _)) = wide
            .iter()
            .enumerate()
            .map(|(e, entry)| (e, entry.justified_contain(out.get_addr(), out.get_size())))
            .find(|&(_, off)| off >= LOW_LANE)
        else {
            continue;
        };
        let at = op.get_addr();
        let fill = match decided.iter().find(|(a, k, _)| a == at && *k == e) {
            Some(&(_, _, known)) => known,
            None => {
                let known = fill_start(fd, at, &wide[e]);
                decided.push((at.clone(), e, known));
                known
            }
        };
        if fill.is_some() {
            marks.push(id);
        }
    }
    for id in marks {
        if let Some(op) = fd.obank_mut().get_mut(id) {
            op.set_additional_flag(kuna_zerofill);
        }
    }
}

/// Is `id` a COPY of the constant zero into a register?
fn is_zero_copy(fd: &Funcdata, id: OpId) -> bool {
    let Some(op) = fd.obank().get(id).filter(|o| o.code() == OpCode::CPUI_COPY) else { return false };
    let reg = op
        .get_out()
        .and_then(|v| fd.vbank().get(v))
        .is_some_and(|v| v.get_space().get_type() == spacetype::IPTR_PROCESSOR);
    reg && op
        .get_in(0)
        .and_then(|c| fd.vbank().get(c))
        .is_some_and(|c| c.is_constant() && c.get_offset() == 0)
}

/// Where the zero fill starts in `entry`'s register, when the instruction at
/// `at` writes its low lane, at most [`LOW_LANE`] bytes from the least
/// significant byte up, and only zero above it. The lane is the write at the
/// low end and the writes that continue it without a gap, other than COPYs of
/// zero; nothing may straddle its end or reach outside the entry.
fn fill_start(fd: &Funcdata, at: &Address, entry: &ParamEntry) -> Option<i32> {
    let mut writes: Vec<(i32, i32, bool)> = Vec::new();
    for (_, id) in fd.obank().iter_at(at) {
        let Some(op) = fd.obank().get(id) else { continue };
        let Some(out) = op.get_out().and_then(|v| fd.vbank().get(v)) else { continue };
        let (addr, size) = (out.get_addr(), out.get_size());
        if out.get_space().get_type() != spacetype::IPTR_PROCESSOR || !entry.intersects(addr, size) {
            continue;
        }
        let off = entry.justified_contain(addr, size);
        if off < 0 {
            return None;
        }
        writes.push((off, size, is_zero_copy(fd, id)));
    }
    lane_end(&writes)
}

/// The end of the low lane among one instruction's writes to an entry, given
/// as `(justified offset, size, is a COPY of zero)`, when it ends within
/// [`LOW_LANE`] bytes, only zeros follow it in the low doubleword, and the
/// upper doubleword is one 8-byte COPY of zero (on each path through a
/// conditional instruction such as `fcsel`): the shape of SLEIGH's
/// `zext_zd`/`zext_zs` fill. `movi v0.4s,#0` writes the upper doubleword as
/// two 4-byte lanes of a 128-bit value and is no fill.
fn lane_end(writes: &[(i32, i32, bool)]) -> Option<i32> {
    let mut end = writes.iter().filter(|w| w.0 == 0).map(|w| w.1).max()?;
    while let Some(lane) = writes.iter().find(|w| w.0 == end && !w.2) {
        end += lane.1;
    }
    let low = writes
        .iter()
        .filter(|w| w.0 < LOW_LANE)
        .all(|&(off, size, zero)| if off < end { off + size <= end } else { zero && off + size <= LOW_LANE });
    let mut high = writes.iter().filter(|w| w.0 >= LOW_LANE).peekable();
    let fill = high.peek().is_some() && high.all(|w| *w == (LOW_LANE, LOW_LANE, true));
    (end <= LOW_LANE && low && fill).then_some(end)
}

/// Retire the active output trials that only hold the zero fill of a narrow
/// write in the upper doubleword of a floating register entry. An active fill
/// fails every output rule, so the fill-in falls back to the best single
/// register, and retiring it lets the rules join what else is active. So
/// nothing is retired while a trial outside the floating entries is active
/// (`x0` and a leftover `x1` would join as a pair), or unless every register
/// with an active low lane returns a whole doubleword there: `s0` and its
/// fill are left to the trim, and the homogeneous-aggregate rule would join
/// one member per register whatever its width (`s0` beside a 64-bit `d1`).
/// Nor is anything retired when a later register's low lane is not
/// [`returned_alone`]: retiring only `q0`'s fill would return the first member
/// of what may be a pair, so every fill stays and the return is `q0` as before.
pub fn drop_zero_fill(data: &Funcdata, active: &mut ParamActive, returns: &[OpId]) {
    if data.get_func_proto().is_output_locked() {
        return;
    }
    let wide = wide_entries(data);
    if wide.is_empty() {
        return;
    }
    let live: Vec<OpId> = returns
        .iter()
        .copied()
        .filter(|&id| data.obank().get(id).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0))
        .collect();
    if live.is_empty() {
        return;
    }
    let mut fills: Vec<i32> = Vec::new();
    for i in 0..active.get_num_trials() {
        let trial = active.get_trial(i);
        if !trial.is_active() {
            continue;
        }
        let upper = |e: &&ParamEntry| e.justified_contain(trial.get_address(), trial.get_size()) >= LOW_LANE;
        let Some(entry) = wide.iter().find(upper) else { continue };
        let slot = trial.get_slot();
        let low = (0..active.get_num_trials())
            .map(|k| active.get_trial(k))
            .find(|t| t.is_active() && entry.justified_contain(t.get_address(), t.get_size()) == 0)
            .map(|t| t.get_slot());
        let paths: Option<Vec<Paths>> = live
            .iter()
            .map(|&id| {
                let op = data.obank().get(id)?;
                let (mut seen, mut steps) = (Vec::new(), MAX_STEPS);
                zero_fill(data, low.and_then(|k| op.get_in(k)), op.get_in(slot)?, &mut seen, &mut steps)
            })
            .collect();
        if paths.is_some_and(|paths| paths.into_iter().fold(Paths::default(), Paths::or).eight_bytes()) {
            fills.push(i);
        }
    }
    let elsewhere = (0..active.get_num_trials()).map(|i| active.get_trial(i)).any(|t| {
        t.is_active() && !wide.iter().any(|e| e.justified_contain(t.get_address(), t.get_size()) >= 0)
    });
    if fills.is_empty() || elsewhere {
        return;
    }
    let lanes: Vec<Option<(i32, i32)>> = wide
        .iter()
        .map(|e| {
            (0..active.get_num_trials())
                .map(|i| active.get_trial(i))
                .filter(|t| t.is_active() && e.justified_contain(t.get_address(), t.get_size()) == 0)
                .map(|t| (t.get_size(), t.get_slot()))
                .max()
        })
        .collect();
    if !lanes.iter().any(Option::is_some) || lanes.iter().flatten().any(|l| l.0 != LOW_LANE) {
        return;
    }
    let pairs = wide.iter().zip(&lanes).all(|(e, lane)| {
        lane.is_none_or(|(_, slot)| {
            e.is_first_in_class()
                || live.iter().all(|&id| {
                    let mut steps = MAX_STEPS;
                    data.obank()
                        .get(id)
                        .and_then(|o| o.get_in(slot))
                        .is_some_and(|vn| returned_alone(data, vn, e, &mut steps))
                })
        })
    });
    if !pairs {
        return;
    }
    for i in fills {
        active.get_trial_mut(i).mark_inactive();
    }
}

/// Is `vn` written on every path by an op whose result only goes on to the
/// RETURN, from a value the function produced? A second member of a returned
/// aggregate is; what a function only leaves in the next register is not:
/// glibc's `math_force_eval` keeps a `fmul d1,d0,d0` no op reads, on one path,
/// beside a `fabs d1,d0` the next compare reads. Nor is what a call left there
/// or the function's own incoming `d1` ([`produced_here`]): a forwarder of a
/// complex result copies back the `d1` its callee returned, which kuna sees as
/// the incoming one, and `CMPLX(a * 2, b)` cannot be told apart from it.
fn returned_alone(data: &Funcdata, vn: VarnodeId, entry: &ParamEntry, steps: &mut usize) -> bool {
    if *steps == 0 {
        return false;
    }
    *steps -= 1;
    let Some(value) = data.vbank().get(vn).filter(|v| v.num_descend() == 1) else { return false };
    let Some(op) = value.get_def().and_then(|d| data.obank().get(d)) else { return false };
    match op.code() {
        OpCode::CPUI_MULTIEQUAL => {
            op.num_input() > 0
                && (0..op.num_input()).all(|k| op.get_in(k).is_some_and(|v| returned_alone(data, v, entry, steps)))
        }
        OpCode::CPUI_INDIRECT | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => false,
        OpCode::CPUI_COPY => op.get_in(0).is_some_and(|v| produced_here(data, v, entry, steps)),
        OpCode::CPUI_LOAD => reloads_produced(data, op, entry, steps),
        _ => true,
    }
}

/// Followed through copies, phis and frame reloads, is `vn` something the
/// function computed, rather than the incoming value of the register `entry`
/// names or what a call left there? An incoming value of another register is
/// the function's own: `CMPLX(a * 2, a)` returns its `d0` argument in `d1`.
fn produced_here(data: &Funcdata, vn: VarnodeId, entry: &ParamEntry, steps: &mut usize) -> bool {
    if *steps == 0 {
        return false;
    }
    *steps -= 1;
    let Some(value) = data.vbank().get(vn) else { return false };
    if value.is_constant() {
        return true;
    }
    if value.is_input() {
        return !entry.intersects(value.get_addr(), value.get_size());
    }
    let Some(op) = value.get_def().and_then(|d| data.obank().get(d)) else { return false };
    match op.code() {
        OpCode::CPUI_COPY => op.get_in(0).is_some_and(|v| produced_here(data, v, entry, steps)),
        OpCode::CPUI_MULTIEQUAL => {
            op.num_input() > 0
                && (0..op.num_input()).all(|k| op.get_in(k).is_some_and(|v| produced_here(data, v, entry, steps)))
        }
        OpCode::CPUI_INDIRECT | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => false,
        OpCode::CPUI_LOAD => reloads_produced(data, op, entry, steps),
        _ => true,
    }
}

/// Does the load `op` read back a frame slot every store to which writes
/// something [`produced_here`]? Return recovery runs before the stack is
/// renamed, so `-O0`'s spill and reload of a value (`str d0,[sp,#8]` ..
/// `ldr d1,[sp,#8]`) is matched by hand: same incoming base register, same
/// constant offset, same width. A store that overlaps the slot any other way,
/// or none at all, refuses, and so does a store through an address that is
/// not an incoming register plus a constant: gcc `-O0` writes `*pr = get(p)`
/// through a pointer to the slot it reloads from the frame.
fn reloads_produced(data: &Funcdata, op: &crate::op::PcodeOp, entry: &ParamEntry, steps: &mut usize) -> bool {
    let Some(size) = op.get_out().and_then(|o| data.vbank().get(o)).map(|o| i64::from(o.get_size())) else {
        return false;
    };
    let Some((base, off)) = op.get_in(1).and_then(|a| frame_slot(data, a)) else { return false };
    let space_of = |o: &crate::op::PcodeOp| o.get_in(0).and_then(|c| data.vbank().get(c)).map(|c| c.get_offset());
    let space = space_of(op);
    let mut stored = false;
    for id in data.obank().iter_code(OpCode::CPUI_STORE) {
        let Some(store) = data.obank().get(id).filter(|s| !s.is_dead()) else { continue };
        let Some((b, o)) = store.get_in(1).and_then(|a| frame_slot(data, a)) else { return false };
        let Some(value) = store.get_in(2) else { return false };
        let width = data.vbank().get(value).map_or(0, |v| i64::from(v.get_size()));
        if b != base || o.wrapping_add(width) <= off || off.wrapping_add(size) <= o {
            continue;
        }
        if o != off || width != size || space_of(store) != space || !produced_here(data, value, entry, steps) {
            return false;
        }
        stored = true;
    }
    stored
}

/// The incoming register `vn` is computed from and the constant offset it
/// adds, through copies and constant additions and subtractions.
fn frame_slot(data: &Funcdata, mut vn: VarnodeId) -> Option<(Address, i64)> {
    let mut off: i64 = 0;
    for _ in 0..MAX_STEPS {
        let v = data.vbank().get(vn)?;
        if v.is_input() {
            return Some((v.get_addr().clone(), off));
        }
        let op = data.obank().get(v.get_def()?)?;
        match op.code() {
            OpCode::CPUI_COPY => vn = op.get_in(0)?,
            OpCode::CPUI_INT_ADD => {
                off = off.wrapping_add(constant(data, op.get_in(1)?)?);
                vn = op.get_in(0)?;
            }
            OpCode::CPUI_INT_SUB => {
                off = off.wrapping_sub(constant(data, op.get_in(1)?)?);
                vn = op.get_in(0)?;
            }
            _ => return None,
        }
    }
    None
}

/// The signed value of `vn`, a constant or a copy of one.
fn constant(data: &Funcdata, mut vn: VarnodeId) -> Option<i64> {
    for _ in 0..4 {
        let v = data.vbank().get(vn)?;
        if v.is_constant() {
            return Some(kuna_base::address::sign_extend(v.get_offset() as i64, v.get_size() * 8 - 1));
        }
        let op = data.obank().get(v.get_def()?)?;
        if op.code() != OpCode::CPUI_COPY {
            return None;
        }
        vn = op.get_in(0)?;
    }
    None
}

/// What the paths into the upper doubleword of a returned register hold, besides zero fills.
#[derive(Clone, Copy, Default)]
struct Paths {
    /// What a call left there.
    call: bool,
    /// A fill whose instruction makes a `double` ([`makes_double`]).
    double: bool,
}

impl Paths {
    fn or(self, other: Paths) -> Paths {
        Paths { call: self.call || other.call, double: self.double || other.double }
    }

    /// Is the low doubleword the whole value? Beside a call only where a path makes a `double`.
    fn eight_bytes(self) -> bool {
        self.double || !self.call
    }
}

/// Is `low`, below the zero `fill`, a constant or the result of a floating-point operation of
/// the same instruction? A load or a move with a fill (`ldr d0`, `fmov d0,x0`) also starts a
/// 16-byte vector whose upper half is zero. For such a vector the compilers load a constant as
/// `q0`, and put `fmov d0,d0` behind the operation.
fn makes_double(data: &Funcdata, low: Option<VarnodeId>, fill: &PcodeOp) -> bool {
    let Some(low) = low else { return false };
    let made = data.vbank().get(low).and_then(|v| data.obank().get(v.get_def()?));
    constant(data, low).is_some()
        || made.is_some_and(|op| {
            op.get_addr() == fill.get_addr() && is_float_op(op.code()) && op.code() != OpCode::CPUI_FLOAT_TRUNC
        })
}

/// Is `high`, the upper doubleword of a returned register whose low one is `low`, nothing but
/// a marked zero fill or what a call left above its own result, on every path into it? A callee
/// that returns 16 bytes cannot be told from one that returns a `double`, so [`Paths`] says
/// what else the paths hold.
fn zero_fill(
    data: &Funcdata,
    low: Option<VarnodeId>,
    high: VarnodeId,
    seen: &mut Vec<(OpId, Option<VarnodeId>)>,
    steps: &mut usize,
) -> Option<Paths> {
    *steps = steps.checked_sub(1)?;
    let def = data.vbank().get(high)?.get_def()?;
    let op = data.obank().get(def)?;
    match op.code() {
        OpCode::CPUI_COPY => {
            let zero = data.vbank().get(op.get_in(0)?).is_some_and(|c| c.is_constant() && c.get_offset() == 0);
            (zero && op.get_addlflags() & kuna_zerofill != 0)
                .then(|| Paths { call: false, double: makes_double(data, low, op) })
        }
        OpCode::CPUI_INDIRECT => {
            let call = creating_call(data, def)?;
            let made = data.vbank().get(low?)?.get_def()?;
            ((made == call || creating_call(data, made) == Some(call)) && !returns_wide(data, call))
                .then_some(Paths { call: true, double: false })
        }
        OpCode::CPUI_MULTIEQUAL if op.num_input() > 0 => {
            if seen.contains(&(def, low)) {
                return Some(Paths::default());
            }
            seen.push((def, low));
            let lows = low
                .and_then(|v| data.vbank().get(v)?.get_def())
                .and_then(|d| data.obank().get(d))
                .filter(|o| o.code() == OpCode::CPUI_MULTIEQUAL && o.get_parent() == op.get_parent());
            let mut paths = Paths::default();
            for k in 0..op.num_input() {
                let below = lows.map_or(low, |o| o.get_in(k));
                paths = paths.or(zero_fill(data, below, op.get_in(k)?, seen, steps)?);
            }
            Some(paths)
        }
        _ => None,
    }
}

/// The call that the INDIRECT `id` creates a value for: one that the call leaves in a register.
fn creating_call(data: &Funcdata, id: OpId) -> Option<OpId> {
    let op = data.obank().get(id).filter(|o| o.code() == OpCode::CPUI_INDIRECT && o.is_indirect_creation())?;
    Some(crate::funcdata_varnode::op_iop_decode(data.vbank().get(op.get_in(1)?)?.get_offset()))
}

/// Does the callee of `call` state, or its own decompile show, a result wider than [`LOW_LANE`]?
fn returns_wide(data: &Funcdata, call: OpId) -> bool {
    let Some(index) = data.get_call_specs_index(call) else { return true };
    let spec = data.get_call_specs(index);
    let entry = spec.get_entry_address();
    let stated = Some(spec.proto()).filter(|p| p.has_store()).and_then(|p| p.get_output_type()).map(|ty| ty.get_size());
    let output = data.kuna_stated_output(entry).map(|output| output.1);
    let result = data.kuna_protoorder_types(entry).and_then(|r| r.result.as_ref()).map(|result| result.1);
    stated.max(output).max(result).is_some_and(|size| size > LOW_LANE)
}

#[cfg(test)]
mod tests;
