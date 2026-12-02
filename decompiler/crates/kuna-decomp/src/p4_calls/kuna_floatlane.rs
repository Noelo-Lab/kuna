//! (kuna) An x86-64 function that returns a `float` returns the low lane of
//! `xmm0`, not the 8-byte half of the register around it.
//!
//! The System V and Windows x64 conventions return a `float` in `xmm0[0:4]`
//! and a `double` in `xmm0[0:8]`; the compiler spec's one float output entry
//! is the 8-byte `XMM0_Qa`. Heritage sizes the return trial to it as soon as
//! the function writes `xmm0` wider than a lane, and gives each 4-byte lane a
//! trial of its own when the function writes them one by one. A scalar
//! single-precision instruction (`cvtsd2ss`, `cvtsi2ss`, `addss`, `movss
//! xmm0,xmm1`) writes only the low lane and leaves the bytes above it as they
//! were: the high half of the `double` it converted in place, the zero of
//! gcc's dependency-breaking `pxor xmm0,xmm0`, a 16-byte copy or logical op,
//! or the caller's bits. Return recovery took both halves, so `float
//! narrow(double *d) { return (float)*d; }` printed as `unsigned long
//! narrow(double *a0) { return CONCAT44((int)(..*a0.. >> 0x20),(float)*a0);
//! }` and gcc's build of it as a `char v1[16]` assembled with
//! `SUB1612`/`SUB168`, an integer the caller reads in `rax` where the binary
//! returns a float in `xmm0`.
//!
//! [`narrow_returns`] runs before the output fill-in. Where, at every live
//! RETURN and on every path into the returned value, the bytes above the low
//! lane are zero or left over, and on at least one path they are left over
//! above a low lane written apart from them, it narrows an active 8-byte
//! trial at the float output entry to the entry's low 4 bytes, or retires the
//! active trial of the lane above an active low-lane trial. The bytes are
//! traced back, without leaving their lane position, through copies, slices
//! and concatenations to the value that holds them. They are left over when
//! that value is older than the low lane: the register's unwritten input,
//! what a call left there, a merge of earlier values, or a value an earlier
//! instruction wrote (the `double` `cvtsd2ss xmm0,xmm0` converted, the
//! 16-byte result of an `xorps` an `addss` then overwrote in its low lane).
//! Bytes another instruction moved there from another lane (`unpcklps`,
//! `shufps`) are not left over, nor are bytes the instruction that wrote the
//! low lane wrote with it (`xorps`, `addps`, `cvtpd2ps`). So a `double`, an
//! 8-byte load, a packed result and a two-float aggregate the function
//! assembles keep their trial, and so does a value only zero-extended, which
//! the nonzero-bit trim already narrows. A path that hands back a register
//! input untouched, or a callee's result, says nothing either way, except the
//! float a callee the run recovered or states returning in the low lane,
//! which is a lane like any other ([`float_result`]). Each
//! RETURN then reads the low lane, and the function returns `float` in
//! `xmm0`.
//!
//! x86 negates a float, takes its magnitude and copies its sign only with a
//! mask (`xorps`, `andps`, `orps` with a constant the sign or magnitude bits
//! fill, which `kuna_signmask` folds), so a logical operation is read lane
//! by lane ([`Walk::logical`]): a sign or magnitude mask writes the low lane
//! and, in an operation SLEIGH splits into float lanes, leaves the bytes above
//! it what they were, or the sign bit alone where they were zero (a whole
//! 16-byte `pand` or `pxor` works on integer lanes). clang's `float
//! neg(float *p) { return -*p; }` (`movss`, then `xorps` with the sign bit in
//! every lane) returns its low lane. Bytes a call leaves above the float its
//! callee returns, or where it states it returns nothing, are undefined
//! ([`clobbered`]), and so is anything a logical operation combines with
//! them, while a zero extension leaves zero.

use kuna_base::address::Address;
use kuna_base::space::spacetype;
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_class;
use crate::fspec::ParamActive;
use crate::funcdata::Funcdata;

/// The width of the float lane.
const LANE: i32 = 4;

/// The width of the float output entry.
const HALF: i32 = 8;

/// The width of a vector register, whose lanes the bytes keep.
const VECTOR: u64 = 16;

/// How many varnodes one trial's walk may visit.
const BUDGET: usize = 512;

/// Where four bytes of a returned value come from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Bytes {
    /// A constant zero.
    Zero,
    /// Bytes `off..` of the value `vn`, in their lane; `at` is the
    /// instruction that wrote `vn`, `None` when it is the function's input,
    /// a call's leftover or a merge of earlier values; `zero` when the
    /// instruction cleared it (`pxor xmm0,xmm0`); `signed` when a mask has
    /// flipped, cleared or set their sign bit since.
    Held { vn: VarnodeId, off: i32, at: Option<u64>, input: bool, zero: bool, signed: bool },
    /// The low lane a call left: the callee's result, which says nothing of
    /// the type the function returns unless a mask has `signed` it since.
    Callee { signed: bool },
    /// Undefined: what a call stated to return nothing there left above
    /// the lane, merged or combined by a logical operation with anything.
    Junk,
    /// The sign bit alone, which a mask that flips or sets the sign of every
    /// lane leaves in a zero lane above the one it negates.
    Signbit,
    /// Moved from another lane, or not traceable.
    Other,
}

/// Narrow the float return to its low lane where every RETURN hands back a
/// lane over leftover bytes (see the module header).
pub fn narrow_returns(data: &mut Funcdata, active: &mut ParamActive, returns: &[OpId]) {
    if !data.get_arch().x64_float_lane || data.get_func_proto().is_output_locked() {
        return;
    }
    let proto = data.get_func_proto();
    if !proto.has_model() {
        return;
    }
    let Some(base) = proto
        .model()
        .output()
        .get_entry()
        .iter()
        .find(|e| e.get_type() == type_class::TYPECLASS_FLOAT && e.get_size() == HALF)
        .map(|e| Address::new(e.get_space().clone(), e.get_base()))
    else {
        return;
    };
    let live: Vec<OpId> = returns
        .iter()
        .copied()
        .filter(|&id| data.obank().get(id).is_some_and(|o| !o.is_dead() && o.get_halt_type() == 0))
        .collect();
    if live.is_empty() {
        return;
    }
    let upper = &base + LANE as i64;
    let trial = |active: &ParamActive, at: &Address, size: i32| {
        (0..active.get_num_trials()).find(|&i| {
            let t = active.get_trial(i);
            t.is_active() && t.get_size() == size && t.get_address() == at
        })
    };
    let input = |data: &Funcdata, id: OpId, slot: i32| data.obank().get(id).and_then(|o| o.get_in(slot));
    if let Some(i) = trial(active, &base, HALF) {
        let slot = active.get_trial(i).get_slot();
        let mut walk = Walk::new(&base);
        let fits = live.iter().all(|&id| input(data, id, slot).is_some_and(|vn| walk.paths(data, vn, 0)));
        if fits && walk.lane {
            for &id in &live {
                let (Some(at), Some(vn)) = (data.obank().get(id).map(|o| o.get_addr().clone()), input(data, id, slot))
                else {
                    continue;
                };
                let sub = data.new_op(2, at);
                data.op_set_opcode_code(sub, OpCode::CPUI_SUBPIECE);
                let zero = data.new_constant(4, 0);
                let _ = data.op_set_input(sub, vn, 0);
                let _ = data.op_set_input(sub, zero, 1);
                let Ok(out) = data.new_varnode_out(LANE, &base, sub) else { continue };
                if let Some(v) = data.vbank_mut().get_mut(out) {
                    v.set_write_mask();
                }
                data.op_insert_before(sub, id);
                let _ = data.op_set_input(id, out, slot);
            }
            active.shrink(i, base.clone(), LANE);
        }
    } else if let (Some(lo), Some(hi)) = (trial(active, &base, LANE), trial(active, &upper, LANE)) {
        let (lo_slot, hi_slot) = (active.get_trial(lo).get_slot(), active.get_trial(hi).get_slot());
        let mut walk = Walk::new(&base);
        let fits = live.iter().all(|&id| match (input(data, id, hi_slot), input(data, id, lo_slot)) {
            (Some(h), Some(l)) => walk.pair(data, h, 0, l, 0),
            _ => false,
        });
        if fits && walk.lane {
            active.get_trial_mut(hi).mark_inactive();
        }
    }
}

/// One trial's walk over the values its RETURNs read.
struct Walk {
    /// The register the trial reads: the float output entry.
    base: Address,
    budget: usize,
    /// The MULTIEQUALs already entered, with the window they were entered at.
    seen: Vec<(VarnodeId, VarnodeId, i32)>,
    /// A path returned a lane over leftover bytes.
    lane: bool,
}

impl Walk {
    fn new(base: &Address) -> Walk {
        Walk { base: base.clone(), budget: BUDGET, seen: Vec::new(), lane: false }
    }

    fn spend(&mut self) -> bool {
        if self.budget == 0 {
            return false;
        }
        self.budget -= 1;
        true
    }

    /// Does every path into bytes `[off, off+8)` of `vn` hand back a lane
    /// over leftover or zero bytes, a value whose high half is zero, or a
    /// value the function did not compute?
    fn paths(&mut self, data: &Funcdata, vn: VarnodeId, off: i32) -> bool {
        if !self.spend() {
            return false;
        }
        let Some(v) = data.vbank().get(vn) else { return false };
        if v.get_size() < off + HALF {
            return false;
        }
        if v.is_constant() {
            return constant_bytes(v.get_offset(), v.get_size(), off + LANE) == Bytes::Zero;
        }
        let Some((def, op)) = v.get_def().and_then(|d| Some((d, data.obank().get(d)?))) else {
            return same_space(v.get_addr(), &self.base) && !v.is_persist();
        };
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => op.get_in(0).is_some_and(|i| self.paths(data, i, off)),
            OpCode::CPUI_INDIRECT | OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => true,
            OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB
                if crate::p4_calls::kuna_zeroidiomuse::op_discards_operand(data, def) =>
            {
                true
            }
            OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => {
                let upper = self.bytes(data, vn, off + LANE, LANE);
                let lower = self.bytes(data, vn, off, 0);
                self.judge(data, vn, vn, upper, lower)
            }
            OpCode::CPUI_INT_ZEXT => {
                off == 0 && op.get_in(0).and_then(|i| data.vbank().get(i)).is_some_and(|i| i.get_size() <= LANE)
            }
            OpCode::CPUI_SUBPIECE => {
                let Some(k) = op.get_in(1).and_then(|c| data.vbank().get(c)).map(|c| c.get_offset() as i32) else {
                    return false;
                };
                op.get_in(0).is_some_and(|i| self.paths(data, i, off + k))
            }
            OpCode::CPUI_MULTIEQUAL => {
                if self.seen.contains(&(vn, vn, off)) {
                    return true;
                }
                self.seen.push((vn, vn, off));
                let inputs: Vec<VarnodeId> = (0..op.num_input()).filter_map(|i| op.get_in(i)).collect();
                !inputs.is_empty() && inputs.into_iter().all(|i| self.paths(data, i, off))
            }
            OpCode::CPUI_PIECE => {
                let (Some(hi), Some(lo)) = (op.get_in(0), op.get_in(1)) else { return false };
                let Some(low) = data.vbank().get(lo).map(|l| l.get_size()) else { return false };
                if off + HALF <= low {
                    self.paths(data, lo, off)
                } else if off >= low {
                    self.paths(data, hi, off - low)
                } else {
                    off + LANE == low && self.pair(data, hi, 0, lo, off)
                }
            }
            _ => false,
        }
    }

    /// Is the high lane, bytes `[hoff, hoff+4)` of `hi`, zero or left over
    /// above the low lane, bytes `[loff, loff+4)` of `lo`, on every path?
    fn pair(&mut self, data: &Funcdata, hi: VarnodeId, hoff: i32, lo: VarnodeId, loff: i32) -> bool {
        if !self.spend() {
            return false;
        }
        let (hi, hoff) = self.settle(data, hi, hoff);
        let (lo, loff) = self.settle(data, lo, loff);
        if hi == lo && hoff == loff + LANE {
            return self.paths(data, hi, loff);
        }
        if let Some(inputs) = merged(data, hi, lo) {
            if self.seen.contains(&(hi, lo, hoff)) {
                return true;
            }
            self.seen.push((hi, lo, hoff));
            return inputs.into_iter().all(|(h, l)| self.pair(data, h, hoff, l, loff));
        }
        let def = |vn: VarnodeId| data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d));
        if let (Some(h), Some(l)) = (def(hi), def(lo)) {
            if h.code() == OpCode::CPUI_INDIRECT && l.code() == OpCode::CPUI_INDIRECT && h.get_addr() == l.get_addr() {
                self.lane |= float_result(data, hi, lo, &self.base);
                return true;
            }
        }
        let upper = self.bytes(data, hi, hoff, LANE);
        let lower = self.bytes(data, lo, loff, 0);
        self.judge(data, hi, lo, upper, lower)
    }

    /// Is the high lane `upper` zero or left over above the low lane `lower`?
    /// `hi` and `lo` hold them. A low lane a mask signed counts as written
    /// apart from whatever it signed.
    fn judge(&mut self, data: &Funcdata, hi: VarnodeId, lo: VarnodeId, upper: Bytes, lower: Bytes) -> bool {
        match (upper, lower) {
            (Bytes::Zero, _) => true,
            (Bytes::Signbit, Bytes::Held { signed: true, .. } | Bytes::Callee { signed: true }) => {
                self.lane = true;
                true
            }
            (Bytes::Other | Bytes::Signbit, _) | (Bytes::Callee { .. }, _) => false,
            (Bytes::Held { .. } | Bytes::Junk, Bytes::Callee { .. }) if float_result(data, hi, lo, &self.base) => {
                self.lane = true;
                true
            }
            (_, Bytes::Callee { signed }) => {
                self.lane |= signed;
                true
            }
            (Bytes::Held { vn: w, off: k, .. }, Bytes::Held { vn: x, off: j, signed, .. })
                if w == x && k == j + LANE =>
            {
                let fits = self.paths(data, w, j);
                self.lane |= fits && signed;
                fits
            }
            (Bytes::Held { input: true, .. }, Bytes::Held { input: true, signed, .. }) => {
                self.lane |= signed;
                true
            }
            (Bytes::Held { at: Some(a), zero: z, .. }, Bytes::Held { at: Some(b), zero: y, .. }) if a == b => z && y,
            (Bytes::Held { .. } | Bytes::Junk, _) => {
                self.lane = true;
                true
            }
        }
    }

    /// The register value that holds bytes `off..` of `vn` once copies
    /// between registers, slices and concatenations are seen through, with
    /// the bytes' offset in it.
    fn settle(&mut self, data: &Funcdata, vn: VarnodeId, off: i32) -> (VarnodeId, i32) {
        let (mut vn, mut off) = (vn, off);
        while self.spend() {
            let Some(op) = data.vbank().get(vn).and_then(|v| v.get_def()).and_then(|d| data.obank().get(d)) else {
                break;
            };
            let next = match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST => op
                    .get_in(0)
                    .filter(|&i| data.vbank().get(i).is_some_and(|i| same_space(i.get_addr(), &self.base)))
                    .map(|i| (i, off)),
                OpCode::CPUI_SUBPIECE => op.get_in(0).zip(
                    op.get_in(1).and_then(|c| data.vbank().get(c)).map(|c| off + c.get_offset() as i32),
                ),
                OpCode::CPUI_PIECE => {
                    let (Some(hi), Some(lo)) = (op.get_in(0), op.get_in(1)) else { break };
                    let Some(low) = data.vbank().get(lo).map(|l| l.get_size()) else { break };
                    if off + LANE <= low {
                        Some((lo, off))
                    } else if off >= low {
                        Some((hi, off - low))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some(step) = next else { break };
            (vn, off) = step;
        }
        (vn, off)
    }

    /// Where the four bytes `[off, off+4)` of `vn` come from, when they sit
    /// at byte `pos` of a vector register's lanes all the way back. Bytes
    /// above the low lane (`pos` 4) are held, and so left over, only where
    /// they are zero, the caller's, a callee's, or the high half of a
    /// `double`; any other value they come from may be the second member of
    /// an aggregate and is `Other`.
    fn bytes(&mut self, data: &Funcdata, vn: VarnodeId, off: i32, pos: i32) -> Bytes {
        if !self.spend() {
            return Bytes::Other;
        }
        let Some(v) = data.vbank().get(vn) else { return Bytes::Other };
        if v.get_size() < off + LANE {
            return Bytes::Other;
        }
        if v.is_constant() {
            let bytes = constant_bytes(v.get_offset(), v.get_size(), off);
            let sign = (0..8).contains(&off) && (v.get_offset() >> (8 * off as u32)) as u32 == SIGN;
            return if pos == LANE && bytes == Bytes::Other && sign { Bytes::Signbit } else { bytes };
        }
        let at = v.get_addr();
        let temporary = at.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL);
        if !temporary
            && (!same_space(at, &self.base) || at.get_offset().wrapping_add(off as u64) % VECTOR != pos as u64)
        {
            return Bytes::Other;
        }
        let upper = pos == LANE;
        let written = v
            .get_def()
            .and_then(|d| data.obank().get(d))
            .filter(|o| !matches!(o.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT))
            .map(|o| o.get_addr().get_offset());
        if upper && !temporary && off == LANE && v.get_size() == HALF && is_double(data, vn) {
            return Bytes::Held { vn, off, at: written, input: false, zero: false, signed: false };
        }
        let Some((def, op)) = v.get_def().and_then(|d| Some((d, data.obank().get(d)?))) else {
            return if temporary {
                Bytes::Other
            } else {
                Bytes::Held { vn, off, at: None, input: true, zero: false, signed: false }
            };
        };
        let computed = Bytes::Held { vn, off, at: written, input: false, zero: false, signed: false };
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => {
                let Some(i) = op.get_in(0) else { return Bytes::Other };
                let moved = data.vbank().get(i).is_some_and(|i| {
                    i.is_constant()
                        || same_space(i.get_addr(), &self.base)
                        || i.get_addr().get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_INTERNAL)
                });
                if moved {
                    self.bytes(data, i, off, pos)
                } else if upper {
                    Bytes::Other
                } else {
                    computed
                }
            }
            OpCode::CPUI_SUBPIECE => {
                let (Some(w), Some(k)) =
                    (op.get_in(0), op.get_in(1).and_then(|c| data.vbank().get(c)).map(|c| c.get_offset() as i32))
                else {
                    return Bytes::Other;
                };
                self.bytes(data, w, off + k, pos)
            }
            OpCode::CPUI_PIECE => {
                let (Some(hi), Some(lo)) = (op.get_in(0), op.get_in(1)) else { return Bytes::Other };
                let Some(low) = data.vbank().get(lo).map(|l| l.get_size()) else { return Bytes::Other };
                if off + LANE <= low {
                    self.bytes(data, lo, off, pos)
                } else if off >= low {
                    self.bytes(data, hi, off - low, pos)
                } else {
                    Bytes::Other
                }
            }
            OpCode::CPUI_INDIRECT if !upper => Bytes::Callee { signed: false },
            OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if !upper => Bytes::Callee { signed: false },
            OpCode::CPUI_INDIRECT if clobbered(data, vn, &self.base) => Bytes::Junk,
            OpCode::CPUI_INDIRECT => Bytes::Held { vn, off, at: None, input: false, zero: false, signed: false },
            OpCode::CPUI_MULTIEQUAL if upper => {
                if self.seen.contains(&(vn, vn, -1 - off)) {
                    return Bytes::Zero;
                }
                self.seen.push((vn, vn, -1 - off));
                let mut result = Bytes::Zero;
                for i in 0..op.num_input() {
                    let Some(input) = op.get_in(i) else { return Bytes::Other };
                    match (self.bytes(data, input, off, pos), result) {
                        (Bytes::Other | Bytes::Callee { .. }, _) => return Bytes::Other,
                        (Bytes::Junk, Bytes::Zero) => result = Bytes::Junk,
                        (Bytes::Held { .. } | Bytes::Signbit, _) | (Bytes::Junk, Bytes::Held { .. }) => {
                            result = Bytes::Held { vn, off, at: None, input: false, zero: false, signed: false }
                        }
                        _ => {}
                    }
                }
                result
            }
            OpCode::CPUI_MULTIEQUAL => Bytes::Held { vn, off, at: None, input: false, zero: false, signed: false },
            OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB
                if crate::p4_calls::kuna_zeroidiomuse::op_discards_operand(data, def) =>
            {
                Bytes::Held { vn, off, at: written, input: false, zero: true, signed: false }
            }
            OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR => {
                let (Some(a), Some(b)) = (op.get_in(0), op.get_in(1)) else { return Bytes::Other };
                self.logical(data, op.code(), (a, b), v.get_size() > HALF, off, pos, computed)
            }
            OpCode::CPUI_INT_ZEXT if upper => {
                match op.get_in(0).and_then(|i| data.vbank().get(i).map(|n| (i, n.get_size()))) {
                    Some((_, n)) if off >= n => Bytes::Zero,
                    Some((i, n)) if off + LANE <= n => self.bytes(data, i, off, pos),
                    _ => Bytes::Other,
                }
            }
            _ if upper => Bytes::Other,
            _ => computed,
        }
    }

    /// The four bytes `[off, off+4)` the logical operation `code` writes from
    /// its operands `a` and `b` at byte `pos` of the lanes, lane by lane. A
    /// constant lane of zero or all ones clears the bytes or leaves the other
    /// operand's; a sign or magnitude mask flips, clears or sets their sign
    /// bit and marks a low lane `signed`. Above the low lane it leaves the
    /// bytes what they were (the sign bit alone where they were zero), but
    /// only where the operation works in float lanes: SLEIGH splits `xorps`,
    /// `andps` and the `pd` forms into lanes, while a `whole` 16-byte
    /// operation is `pand`, `pxor` or `por` on integer lanes (or `orps`), and
    /// there the high lane is data. Where both operands are values the
    /// operation writes the bytes itself: a low lane is `computed`, and a
    /// high lane is left over only where one operand's is undefined or both
    /// are the function's inputs a mask signed (`copysignf`'s two `andps` and
    /// `orps`), and is data otherwise.
    #[allow(clippy::too_many_arguments)]
    fn logical(
        &mut self,
        data: &Funcdata,
        code: OpCode,
        (a, b): (VarnodeId, VarnodeId),
        whole: bool,
        off: i32,
        pos: i32,
        computed: Bytes,
    ) -> Bytes {
        let upper = pos == LANE;
        let (x, mask) = match (lane_constant(data, a, off), lane_constant(data, b, off)) {
            (None, Some(m)) => (a, Some(m)),
            (Some(m), None) => (b, Some(m)),
            (None, None) => (a, None),
            (Some(p), Some(q)) if upper => {
                return match apply(code, p, q) {
                    0 => Bytes::Zero,
                    SIGN if !whole => Bytes::Signbit,
                    _ => Bytes::Other,
                };
            }
            (Some(_), Some(_)) => return computed,
        };
        let and = code == OpCode::CPUI_INT_AND;
        if let Some(m) = mask {
            return match m {
                0 if and => Bytes::Zero,
                u32::MAX if and => self.bytes(data, x, off, pos),
                0 => self.bytes(data, x, off, pos),
                SIGN | MAGNITUDE if and || m == SIGN => match self.bytes(data, x, off, pos) {
                    Bytes::Zero if and => Bytes::Zero,
                    _ if upper && whole => Bytes::Other,
                    Bytes::Zero if upper => Bytes::Signbit,
                    Bytes::Zero => signed(computed),
                    Bytes::Callee { .. } => Bytes::Callee { signed: true },
                    held => signed(held),
                },
                _ if upper => Bytes::Other,
                _ => computed,
            };
        }
        let (p, q) = (self.bytes(data, a, off, pos), self.bytes(data, b, off, pos));
        match (p, q) {
            (Bytes::Zero, _) | (_, Bytes::Zero) if and => Bytes::Zero,
            (Bytes::Zero, h) | (h, Bytes::Zero) => h,
            _ if !upper => computed,
            (h @ Bytes::Held { input: true, signed: true, .. }, Bytes::Held { input: true, signed: true, .. }) => h,
            (Bytes::Junk, _) | (_, Bytes::Junk) => Bytes::Junk,
            _ => Bytes::Other,
        }
    }
}

/// `bytes` with their sign bit masked since they were written.
fn signed(bytes: Bytes) -> Bytes {
    match bytes {
        Bytes::Held { vn, off, at, input, zero, .. } => Bytes::Held { vn, off, at, input, zero, signed: true },
        other => other,
    }
}

/// The lane `p code q` of a logical operation.
fn apply(code: OpCode, p: u32, q: u32) -> u32 {
    match code {
        OpCode::CPUI_INT_AND => p & q,
        OpCode::CPUI_INT_OR => p | q,
        _ => p ^ q,
    }
}

/// The sign bit of a float lane.
const SIGN: u32 = 0x8000_0000;

/// The magnitude bits of a float lane.
const MAGNITUDE: u32 = 0x7fff_ffff;

/// The four bytes `[off, off+4)` of `vn` when they are a constant: a
/// constant, a copy, slice or join of one, or a read of read-only memory
/// ([`crate::p3_dataflow::kuna_signmask::image_lane`]).
fn lane_constant(data: &Funcdata, vn: VarnodeId, off: i32) -> Option<u32> {
    let (mut vn, mut off) = (vn, off);
    for _ in 0..16 {
        let v = data.vbank().get(vn)?;
        if off < 0 || off + LANE > v.get_size() {
            return None;
        }
        if v.is_constant() {
            return (off + LANE <= 8).then(|| (v.get_offset() >> (8 * off as u32)) as u32);
        }
        let Some(def) = v.get_def() else {
            return crate::p3_dataflow::kuna_signmask::image_lane(data, vn, off);
        };
        let op = data.obank().get(def)?;
        (vn, off) = match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => (op.get_in(0)?, off),
            OpCode::CPUI_MULTIEQUAL => {
                let mut lanes = (0..op.num_input()).map(|i| op.get_in(i).and_then(|i| merged_lane(data, i, off)));
                let first = lanes.next()??;
                return lanes.all(|l| l == Some(first)).then_some(first);
            }
            OpCode::CPUI_SUBPIECE => {
                let k = data.vbank().get(op.get_in(1)?)?.get_offset() as i32;
                (op.get_in(0)?, off + k)
            }
            OpCode::CPUI_PIECE => {
                let (hi, lo) = (op.get_in(0)?, op.get_in(1)?);
                let low = data.vbank().get(lo)?.get_size();
                if off + LANE <= low {
                    (lo, off)
                } else if off >= low {
                    (hi, off - low)
                } else {
                    return None;
                }
            }
            _ => return None,
        };
    }
    None
}

/// [`lane_constant`] of one input of a merge, which does not enter another
/// merge.
fn merged_lane(data: &Funcdata, vn: VarnodeId, off: i32) -> Option<u32> {
    let def = data.vbank().get(vn)?.get_def().and_then(|d| data.obank().get(d));
    if def.is_some_and(|o| o.code() == OpCode::CPUI_MULTIEQUAL) {
        return None;
    }
    lane_constant(data, vn, off)
}

/// Is `lo` the 4-byte float a call returns at `base`, and `hi` the bytes above
/// it the same call leaves undefined: a callee the run recovered or states
/// returning a `float` there ([`crate::p3_dataflow::kuna_calloverlap::callee_float_return`])?
fn float_result(data: &Funcdata, hi: VarnodeId, lo: VarnodeId, base: &Address) -> bool {
    let Some(call) = writing_call(data, lo) else { return false };
    let created = data
        .vbank()
        .get(hi)
        .and_then(|v| v.get_def())
        .and_then(|d| data.obank().get(d))
        .is_some_and(|o| o.code() == OpCode::CPUI_INDIRECT && o.is_indirect_creation());
    if !created || writing_call(data, hi) != Some(call) {
        return false;
    }
    if !data.vbank().get(lo).is_some_and(|v| v.get_size() == LANE && v.get_addr() == base) {
        return false;
    }
    let Some(fc) = data.get_call_specs_index(call).map(|i| data.get_call_specs(i)) else { return false };
    crate::p3_dataflow::kuna_calloverlap::callee_float_return(data, fc).is_some_and(|(at, n)| n == LANE && &at == base)
}

/// Is `vn` what a call left in `base`'s register above the low lane where
/// its callee returns at most a `float` there: an INDIRECT the call creates
/// for a callee stated returning nothing, a value outside the register, or a
/// 4-byte float at `base`? A callee that may return a `double` there leaves
/// its high half, and so does one only recovered returning nothing: a thunk
/// to an import nothing declares is `void` until its callers vote.
fn clobbered(data: &Funcdata, vn: VarnodeId, base: &Address) -> bool {
    let created = data
        .vbank()
        .get(vn)
        .and_then(|v| v.get_def())
        .and_then(|d| data.obank().get(d))
        .is_some_and(|o| o.code() == OpCode::CPUI_INDIRECT && o.is_indirect_creation());
    let Some(call) = writing_call(data, vn).filter(|_| created) else { return false };
    let Some(fc) = data.get_call_specs_index(call).map(|i| data.get_call_specs(i)) else { return false };
    let proto = fc.proto();
    if proto.is_output_locked() {
        let output = proto.get_output();
        let at = output.get_address();
        return output.get_size() == 0 || outside(&at, base) || (at == *base && output.get_size() == LANE);
    }
    if let Some((at, size)) = crate::p3_dataflow::kuna_calloverlap::callee_float_return(data, fc) {
        return at == *base && size == LANE;
    }
    let entry = fc.get_entry_address();
    let Some(key) = entry.get_space().map(|s| (s.get_index(), entry.get_offset())) else { return false };
    data.kuna_callret_stated(key).is_some_and(|stated| outside(&stated.addr, base))
}

/// Is `at` outside the vector register `base` starts?
fn outside(at: &Address, base: &Address) -> bool {
    !same_space(at, base) || at.get_offset().abs_diff(base.get_offset()) >= VECTOR
}

/// The call that writes `vn`: its output, or an INDIRECT creation guarding it.
fn writing_call(data: &Funcdata, vn: VarnodeId) -> Option<OpId> {
    let def = data.vbank().get(vn)?.get_def()?;
    let op = data.obank().get(def)?;
    match op.code() {
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => Some(def),
        OpCode::CPUI_INDIRECT if op.is_indirect_creation() => {
            let iop = data.vbank().get(op.get_in(1)?)?;
            let call = OpId::from(slotmap::KeyData::from_ffi(iop.get_offset()));
            data.obank().get(call).is_some().then_some(call)
        }
        _ => None,
    }
}

/// Is the 8-byte `vn` a `double`: written by a floating-point operation, or
/// read whole by one (directly or through a copy)?
fn is_double(data: &Funcdata, vn: VarnodeId) -> bool {
    let float = |code: OpCode| {
        matches!(
            code,
            OpCode::CPUI_FLOAT_ADD
                | OpCode::CPUI_FLOAT_SUB
                | OpCode::CPUI_FLOAT_MULT
                | OpCode::CPUI_FLOAT_DIV
                | OpCode::CPUI_FLOAT_NEG
                | OpCode::CPUI_FLOAT_ABS
                | OpCode::CPUI_FLOAT_SQRT
                | OpCode::CPUI_FLOAT_INT2FLOAT
                | OpCode::CPUI_FLOAT_FLOAT2FLOAT
                | OpCode::CPUI_FLOAT_TRUNC
                | OpCode::CPUI_FLOAT_CEIL
                | OpCode::CPUI_FLOAT_FLOOR
                | OpCode::CPUI_FLOAT_ROUND
                | OpCode::CPUI_FLOAT_EQUAL
                | OpCode::CPUI_FLOAT_NOTEQUAL
                | OpCode::CPUI_FLOAT_LESS
                | OpCode::CPUI_FLOAT_LESSEQUAL
                | OpCode::CPUI_FLOAT_NAN
        )
    };
    let Some(v) = data.vbank().get(vn) else { return false };
    if v.get_def().and_then(|d| data.obank().get(d)).is_some_and(|o| float(o.code())) {
        return true;
    }
    v.descend_iter().any(|r| {
        data.obank().get(r).is_some_and(|o| {
            float(o.code())
                || (o.code() == OpCode::CPUI_COPY
                    && o.get_out().and_then(|c| data.vbank().get(c)).is_some_and(|c| {
                        c.descend_iter().any(|r| data.obank().get(r).is_some_and(|o| float(o.code())))
                    }))
        })
    })
}

/// The inputs of two MULTIEQUALs of one block, side by side.
fn merged(data: &Funcdata, a: VarnodeId, b: VarnodeId) -> Option<Vec<(VarnodeId, VarnodeId)>> {
    let def = |vn: VarnodeId| {
        let op = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
        (op.code() == OpCode::CPUI_MULTIEQUAL).then_some(op)
    };
    let (x, y) = (def(a)?, def(b)?);
    if x.get_parent() != y.get_parent() || x.num_input() != y.num_input() || x.num_input() == 0 {
        return None;
    }
    (0..x.num_input()).map(|i| Some((x.get_in(i)?, y.get_in(i)?))).collect()
}

/// Are `a` and `b` in one address space?
fn same_space(a: &Address, b: &Address) -> bool {
    match (a.get_space(), b.get_space()) {
        (Some(x), Some(y)) => x.get_index() == y.get_index(),
        _ => false,
    }
}

/// The four bytes `[off, off+4)` of a constant of `size` bytes whose value is
/// `value`: zero, or anything else.
fn constant_bytes(value: u64, size: i32, off: i32) -> Bytes {
    if off < 0 || off + LANE > size {
        return Bytes::Other;
    }
    if off >= 8 {
        return Bytes::Zero;
    }
    if (value >> (8 * off as u32)) & 0xffff_ffff == 0 {
        Bytes::Zero
    } else {
        Bytes::Other
    }
}
