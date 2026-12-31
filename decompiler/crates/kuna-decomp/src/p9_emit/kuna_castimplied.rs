//! (kuna `castimplied`) Leave out a cast that C's own conversion rules already
//! perform on exactly those types.
//!
//! `CastStrategyC::isExtensionCastImplied` (cast.cc:249) hides an extension only
//! when the op reading it is integer arithmetic or a comparison against an
//! explicit operand of the same metatype.  Every other reader keeps the cast, so
//! kuna prints `memchr(v10,(int)v4,n)` where `memchr` takes an `int`,
//! `v2 = (long)v1;` into a `long`, `return (unsigned long)v1;` from a function
//! declared `unsigned long`, and `(long)(int)(unsigned int)(unsigned char)c` for
//! one byte widened to 64 bits.  C performs each of those conversions itself:
//!
//! - an argument is converted to its parameter's type when a prototype is in
//!   scope (C11 6.5.2.2p7),
//! - the right operand of `=` is converted to the type of the left (6.5.16.1p2),
//! - `return e;` converts `e` as if by assignment to the return type (6.8.6.4p3),
//! - and a conversion between integer types depends only on the VALUE converted
//!   (6.3.1.3), so a conversion that preserves the value can be left out from
//!   under another conversion that fixes the result type.
//!
//! This module decides, at print time, which of the casts `ActionSetCasts` put in
//! the IR can be left out on those grounds.  The IR is not changed.
//!
//! # The rule
//!
//! Only integer conversions are considered: a `CPUI_CAST` between integer types,
//! or an `INT_SEXT`/`INT_ZEXT` the printer renders as a cast.  A float
//! conversion, a pointer conversion, a conversion to `bool`, an enum, and a
//! truncation (`SUBPIECE`) always keep their cast.
//!
//! Consecutive conversions form a chain whose TOP is the first one read by
//! something that is not a conversion.  The top fixes the type of the whole
//! chain, so a conversion BELOW the top may be left out when it preserves the
//! value of its operand: the operand's printed C type has a range inside the
//! conversion's target range.  That is what makes
//! `(long)(int)(unsigned int)(unsigned char)c` print `(long)(unsigned char)c`:
//! a `unsigned char` value survives the trip through `unsigned int` and `int`
//! unchanged, and `(long)` then converts the same value.  A sign change or a
//! narrowing below the top keeps its cast, because it changes the value.
//!
//! The top itself may be left out when
//!
//! - it converts to the type its operand already has in C (an identity), or
//! - it is a value-preserving widening, and the value flows straight into
//!   * a call argument whose parameter type is trusted and spelled exactly the
//!     same (a declared or measured prototype, never a trial, never a varargs
//!     position, never a per-call-site override such as a resolved format
//!     string, never an argument `truncarg` narrowed on purpose),
//!   * the right side of a `lhs = e;` statement whose `lhs` is a local or a
//!     parameter declared with exactly that spelling (not an arm of `c ? a : b`,
//!     whose type is the two arms' common type), or
//!   * a `return` from a function declared to return exactly that spelling.
//!
//! "Spelled exactly the same" is judged on the text the printer writes for the
//! cast and for the declaration, so two types C treats as one conversion target
//! are the only ones matched.
//!
//! # What the operand's C type is
//!
//! The value-preservation test needs the C type of the printed operand, which is
//! not always the type the IR gives it: C promotes `a - b` over two
//! `unsigned char`s to `int`, and a byte loaded through a `char *` is a `char` in
//! C even when the IR types the loaded value `unsigned char`.  So the operand's
//! type is only taken as known when the printed text states it: a variable (its
//! declaration), a cast that stays (its target), a conversion this rule leaves
//! out (its own operand's type, which it preserves), a truncation printed as a
//! cast, a load `*(T *)p` through a pointer printed with that cast or
//! declared `T *`, and a subscript `((T *)p)[k]` whose base is printed with that
//! cast.  An implied `COPY` prints as its operand, so it is looked
//! through.  Anything else is unknown, and an unknown operand never lets a
//! conversion below the top go.  For the top, an unknown operand falls back to
//! the IR type to judge "widening", which is safe because the destination then
//! performs the very same conversion the cast did.
//!
//! Output languages without implicit integer conversions (Rust) get nothing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::kuna_castwiden::{narrow_operand, plain_int, store_pointee, CastWidenMode, Plan};

/// What the printer knows about how an op prints, which the IR alone does not say.
pub(crate) trait PrintedForms {
    /// The text the printer writes for `ty` in a cast or a declaration.
    fn spell(&self, ty: &Rc<Datatype>) -> String;
    /// Does this `INT_SEXT`/`INT_ZEXT` print as a cast (not as `SEXT14(x)`)?
    fn extension_is_cast(&self, op: OpId) -> bool;
    /// Does upstream's integer-promotion rule already hide this extension?
    fn extension_hidden(&self, op: OpId, read_op: Option<OpId>) -> bool;
    /// Has `signedness` already dropped this `CPUI_CAST`?
    fn sign_dropped(&self, op: OpId) -> bool;
    /// Does this `SUBPIECE` print as a cast to its output type?
    fn truncation_is_cast(&self, op: OpId) -> bool;
    /// The name the printer writes for `high`.
    fn high_name(&self, high: HighVariableId) -> Option<String>;
    /// A declared type some other pass chose for `high` (`signedness`).
    fn planned_decl_type(&self, high: HighVariableId) -> Option<Rc<Datatype>>;
    /// Is `op` being printed as the statement `lhs = <op>;` (not, say, as one arm
    /// of a `c ? a : b`, whose type is the arms' common type)?
    fn is_statement(&self, op: OpId) -> bool;
    /// The token an integer constant prints as where `op` reads it (`castternary`).
    fn literal_token(&self, vn: VarnodeId, op: OpId) -> Option<String>;
    /// The size of the target's `long` (`castternary`).
    fn long_size(&self) -> i32;
    /// The token the constant `vn` prints as where `op` reads it when it takes
    /// the integer path (an integer or undefined type), or with `castwiden`'s
    /// size suffix, `UL` when `Some(true)` (`castwiden`).
    fn integer_token(&self, vn: VarnodeId, op: OpId, suffix: Option<bool>) -> Option<String>;
    /// The type a header declares the unnamed global at `addr` as (`globalref`).
    fn global_declared_type(&self, _addr: u64) -> Option<Rc<Datatype>> {
        None
    }
}

/// What is known about the C type of a printed operand.
#[derive(Debug)]
pub(crate) enum CType {
    /// The printed text states this type.
    Known(Rc<Datatype>),
    /// Nothing states it; C's type is at most a promotion of the IR's.
    Unknown,
    /// The text states a type that is none of the IR's (a pointer declaration
    /// over an integer read): refuse.
    Opaque,
}

impl CType {
    fn known(&self) -> Option<&Rc<Datatype>> {
        match self {
            CType::Known(t) => Some(t),
            _ => None,
        }
    }
}

/// The per-function state: the declarations the printer wrote, by spelling.
#[derive(Debug, Default)]
pub(crate) struct ImpliedCasts {
    enabled: bool,
    resigned: bool,
    arms: bool,
    widen: CastWidenMode,
    narrow: bool,
    plans: RefCell<HashMap<OpId, Plan>>,
    arm_drops: Vec<OpId>,
    locals: HashMap<HighVariableId, String>,
    named: HashMap<String, Option<String>>,
    params: HashMap<String, String>,
    ret: Option<String>,
}

impl ImpliedCasts {
    /// Start a function: forget the previous one's declarations.  `arms` turns on
    /// `castternary` ([`crate::kuna_castternary`]), `widen` sets `castwiden`
    /// ([`crate::kuna_castwiden`]), `narrow` turns on `castnarrow`
    /// ([`crate::kuna_castnarrow`]).
    pub(crate) fn begin(&mut self, enabled: bool, resigned: bool, arms: bool, widen: CastWidenMode, narrow: bool) {
        self.enabled = enabled;
        self.resigned = enabled && resigned;
        self.arms = arms;
        self.widen = widen;
        self.narrow = narrow;
        self.plans.borrow_mut().clear();
        self.arm_drops.clear();
        self.locals.clear();
        self.named.clear();
        self.params.clear();
        self.ret = None;
    }

    /// Is `castimplied` or `castnarrow` on, so a printed conversion may go?
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled || self.narrow
    }

    pub(crate) fn arms_enabled(&self) -> bool {
        self.arms
    }

    /// The conversions `castternary` leaves out of the conditional being printed.
    pub(crate) fn set_arm_drops(&mut self, ops: Vec<OpId>) {
        self.arm_drops = ops;
    }

    /// Does `castternary` leave out the conversion `op` prints?
    pub(crate) fn arm_dropped(&self, op: OpId) -> bool {
        self.arm_drops.contains(&op)
    }

    fn tracking(&self) -> bool {
        self.enabled || self.arms || self.narrow || self.widen != CastWidenMode::Off
    }

    /// Is `castnarrow` on?
    pub(crate) fn narrow_on(&self) -> bool {
        self.narrow
    }

    /// Is `castwiden` on?
    pub(crate) fn widen_on(&self) -> bool {
        self.widen != CastWidenMode::Off
    }

    /// Is `castwiden` set to `literal`?
    pub(crate) fn widen_literal(&self) -> bool {
        self.widen == CastWidenMode::Literal
    }

    /// What the arithmetic op `r` prints differently under `castwiden`.
    pub(crate) fn widen_plan(&self, p: &dyn PrintedForms, fd: &Funcdata, r: OpId, depth: u32) -> Plan {
        if !self.widen_on() {
            return Plan::default();
        }
        if let Some(pl) = self.plans.borrow().get(&r) {
            return *pl;
        }
        let pl = crate::kuna_castwiden::plan(self, p, fd, r, depth);
        self.plans.borrow_mut().insert(r, pl);
        pl
    }

    /// Does `castwiden` leave out the widening `op` prints where the arithmetic
    /// `read_op` reads it?
    pub(crate) fn widen_drops(&self, p: &dyn PrintedForms, fd: &Funcdata, op: OpId, read_op: Option<OpId>) -> bool {
        read_op.is_some_and(|r| self.widen_on() && self.widen_plan(p, fd, r, 0).drop == Some(op))
    }

    /// The suffix `castwiden` prints on the constant `vn` read by `op`: `Some(true)`
    /// for `UL`, `Some(false)` for `L`.
    pub(crate) fn widen_suffix(&self, p: &dyn PrintedForms, fd: &Funcdata, vn: VarnodeId, op: OpId) -> Option<bool> {
        if !self.widen_literal() {
            return None;
        }
        match self.widen_plan(p, fd, op, 0).suffix {
            Some((c, unsigned)) if c == vn => Some(unsigned),
            _ => None,
        }
    }

    /// The printer declared local `high`, named `name`, as `spelling`.
    pub(crate) fn record_local(&mut self, high: HighVariableId, name: &str, spelling: String) {
        if self.tracking() {
            let seen = self.named.entry(name.to_string()).or_insert_with(|| Some(spelling.clone()));
            if seen.as_deref() != Some(spelling.as_str()) {
                *seen = None;
            }
            self.locals.insert(high, spelling);
        }
    }

    /// The spelling the local or parameter the printer names `name` is declared
    /// with, when one declaration carries that name.
    pub(crate) fn declared_named(&self, name: &str) -> Option<&str> {
        match self.named.get(name) {
            Some(seen) => seen.as_deref(),
            None => self.params.get(name).map(String::as_str),
        }
    }

    /// The printer declared parameter `name` as `spelling`.
    pub(crate) fn record_param(&mut self, name: &str, spelling: String) {
        if self.tracking() {
            self.params.insert(name.to_string(), spelling);
        }
    }

    /// The printer declared the function's return type as `spelling`.
    pub(crate) fn record_return(&mut self, spelling: String) {
        if self.tracking() {
            self.ret = Some(spelling);
        }
    }

    /// Leave out the cast `op` prints, read by `read_op` (`None` at the top of a
    /// statement)?
    pub(crate) fn drops(
        &self,
        p: &dyn PrintedForms,
        fd: &Funcdata,
        op: OpId,
        read_op: Option<OpId>,
    ) -> bool {
        if self.enabled {
            let Some(out) = fd.obank().get(op).and_then(|o| o.get_out()) else { return false };
            let (reader, _) = through_copies(fd, read_op, out);
            let below = reader.is_some_and(|r| fixes_type(p, fd, r));
            if self.decide(p, fd, op, read_op, below) {
                return true;
            }
        }
        self.narrow && crate::kuna_castnarrow::drops(self, p, fd, op, read_op)
    }

    /// The spelling the printer declared the function's return type with.
    pub(crate) fn return_spelling(&self) -> Option<&str> {
        self.ret.as_deref()
    }

    fn decide(
        &self,
        p: &dyn PrintedForms,
        fd: &Funcdata,
        op: OpId,
        read_op: Option<OpId>,
        below: bool,
    ) -> bool {
        let Some(o) = fd.obank().get(op) else { return false };
        let code = o.code();
        let (Some(invn), Some(outvn)) = (o.get_in(0), o.get_out()) else { return false };
        let Some(outv) = fd.vbank().get(outvn) else { return false };
        let target = outv.get_type_def_facing().clone();
        if !is_int_target(&target) {
            return false;
        }
        let Some(inv) = fd.vbank().get(invn) else { return false };
        let ir_src = inv.get_type_read_facing(op).clone();
        match code {
            OpCode::CPUI_CAST => {
                if p.sign_dropped(op) || int_range(&ir_src).is_none() {
                    return false;
                }
            }
            OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT => {
                if !p.extension_is_cast(op) || p.extension_hidden(op, read_op) {
                    return false;
                }
            }
            _ => return false,
        }
        let src = self.operand_type(p, fd, invn, op);
        if below {
            return src.known().is_some_and(|s| preserves(s, &target));
        }
        let want = p.spell(&target);
        if code == OpCode::CPUI_CAST
            && src.known().is_some_and(|s| int_range(s).is_some() && p.spell(s) == want)
        {
            return true;
        }
        let from = match &src {
            CType::Known(s) => s,
            CType::Unknown => &ir_src,
            CType::Opaque => return false,
        };
        let keeps = preserves(from, &target);
        // (kuna) In the C of a target's own compiler `v = (int)u;` is `v = u;`: the
        // assignment converts at the same width as the cast.
        let resigns = code == OpCode::CPUI_CAST
            && fd.get_arch().signedness_floor < 4
            && from.get_size() == target.get_size()
            && plain_int(from)
            && plain_int(&target);
        let exact = keeps || resigns || self.converts_exactly(code, &src, &target);
        if !exact {
            return false;
        }
        let plain = self.widen_on() && narrow_operand(self, p, fd, op);
        let dest = Dest { want: &want, target: &target, keeps, exact, plain };
        let (reader, value) = through_copies(fd, read_op, outvn);
        match reader {
            None => p.is_statement(op) && self.assigns_to(p, fd, outvn, &dest),
            Some(r) => {
                let Some(ro) = fd.obank().get(r) else { return false };
                match ro.code() {
                    OpCode::CPUI_CALL => trusted_param(fd, r, value)
                        .is_some_and(|t| self.fits_dest(p, &t, &dest)),
                    OpCode::CPUI_RETURN => {
                        ro.get_slot(value) == 1 && self.ret.as_deref() == Some(want.as_str())
                    }
                    OpCode::CPUI_COPY => p.is_statement(r) && ro.get_out().is_some_and(|lhs| {
                        fd.vbank().get(lhs).is_some_and(|v| v.is_explicit())
                            && self.assigns_to(p, fd, lhs, &dest)
                    }),
                    OpCode::CPUI_STORE => self.widen_on()
                        && target.get_size() == 8
                        && dest.plain
                        && ro.get_slot(value) == 2
                        && store_pointee(self, p, fd, r).is_some_and(|t| self.fits_dest(p, &t, &dest)),
                    _ => false,
                }
            }
        }
    }

    /// (`castwiden`) Is the widening `code` from the printed operand type `src`
    /// to the eight-byte `target` the conversion C performs on `src` to `target`, so a
    /// destination of exactly `target` performs it without the cast even when it
    /// does not keep the value?  The operand's type must be a known integer
    /// narrower than `target`, and an extension the one C performs on it: a
    /// sign-extension of a signed type, a zero-extension of an unsigned one.  A
    /// `CPUI_CAST` qualifies only over a narrower printed operand, which is an
    /// extension this module left out below it because it kept the value.
    fn converts_exactly(&self, code: OpCode, src: &CType, target: &Datatype) -> bool {
        let CType::Known(s) = src else { return false };
        let sext = match code {
            OpCode::CPUI_INT_SEXT => Some(true),
            OpCode::CPUI_INT_ZEXT => Some(false),
            OpCode::CPUI_CAST => None,
            _ => return false,
        };
        self.widen_on()
            && plain_int(s)
            && plain_int(target)
            && target.get_size() == 8
            && s.get_size() < target.get_size()
            && int_range(s).is_some_and(|(lo, _)| sext.is_none_or(|x| (lo < 0) == x))
    }

    /// May a conversion go into a destination declared `d`?  A declaration of
    /// exactly the cast's spelling performs the cast's conversion; under
    /// `castwiden` an eight-byte integer performs a value-keeping widening to
    /// eight bytes of a known C integer.
    fn fits_dest(&self, p: &dyn PrintedForms, d: &Rc<Datatype>, dest: &Dest) -> bool {
        if p.spell(d) == dest.want {
            return dest.exact;
        }
        self.widen_on() && dest.keeps && dest.plain && dest.target.get_size() == 8 && plain_int(d) && d.get_size() == 8
    }

    /// The C type of `vn` as printed where `reader` reads it.
    pub(crate) fn operand_type(&self, p: &dyn PrintedForms, fd: &Funcdata, vn: VarnodeId, reader: OpId) -> CType {
        let Some(v) = fd.vbank().get(vn) else { return CType::Opaque };
        if v.is_annotation() {
            return CType::Opaque;
        }
        if v.is_constant() {
            return CType::Unknown;
        }
        if v.is_explicit() {
            return self.explicit_type(p, fd, vn, reader);
        }
        let Some(def) = v.get_def() else { return CType::Unknown };
        let t = v.get_type_def_facing().clone();
        self.def_type(p, fd, def, t, Some(reader))
    }

    /// The C type of the expression the op `def` prints, whose output has the IR
    /// type `t`, where `reader` (if any) reads it.
    pub(crate) fn def_type(
        &self,
        p: &dyn PrintedForms,
        fd: &Funcdata,
        def: OpId,
        t: Rc<Datatype>,
        reader: Option<OpId>,
    ) -> CType {
        let Some(d) = fd.obank().get(def) else { return CType::Unknown };
        let int = int_range(&t).is_some();
        let dropped_below =
            |r: Option<OpId>| self.enabled && r.is_some() && self.decide(p, fd, def, r, true);
        match d.code() {
            OpCode::CPUI_CAST if int => {
                if p.sign_dropped(def) || !dropped_below(reader) {
                    return CType::Known(t);
                }
                d.get_in(0).map_or(CType::Unknown, |i| self.operand_type(p, fd, i, def))
            }
            OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT if int => {
                if !p.extension_is_cast(def) || p.extension_hidden(def, reader) {
                    return CType::Unknown;
                }
                if !dropped_below(reader) {
                    return CType::Known(t);
                }
                d.get_in(0).map_or(CType::Unknown, |i| self.operand_type(p, fd, i, def))
            }
            OpCode::CPUI_SUBPIECE if int && p.truncation_is_cast(def) => CType::Known(t),
            OpCode::CPUI_COPY => {
                d.get_in(0).map_or(CType::Unknown, |i| self.operand_type(p, fd, i, def))
            }
            OpCode::CPUI_LOAD if int => {
                let Some(ptr) = d.get_in(1) else { return CType::Unknown };
                let Some(pv) = fd.vbank().get(ptr) else { return CType::Unknown };
                let ptr_ty = if pv.is_explicit() {
                    match self.explicit_type(p, fd, ptr, def) {
                        CType::Known(pt) => pt,
                        _ => return CType::Unknown,
                    }
                } else if let Some(c) = pv.get_def().and_then(|c| fd.obank().get(c)) {
                    match c.code() {
                        OpCode::CPUI_CAST => pv.get_type_def_facing().clone(),
                        OpCode::CPUI_PTRADD => match c
                            .get_in(0)
                            .and_then(|b| fd.vbank().get(b))
                            .filter(|b| !b.is_explicit())
                            .filter(|b| {
                                b.get_def()
                                    .and_then(|d| fd.obank().get(d))
                                    .is_some_and(|d| d.code() == OpCode::CPUI_CAST)
                            }) {
                            Some(b) => b.get_type_def_facing().clone(),
                            // (kuna `elemptr`) A subscript of a variable declared
                            // `T *` -- the base `elemptr` typed -- reads a `T`.
                            None => match self.subscript_base_type(p, fd, c.get_in(0), pv.get_def()) {
                                Some(t) => t,
                                None => return CType::Unknown,
                            },
                        },
                        _ => return CType::Unknown,
                    }
                } else {
                    return CType::Unknown;
                };
                if ptr_ty.get_metatype() != type_metatype::TYPE_PTR {
                    return CType::Unknown;
                }
                match ptr_ty.get_ptr_to() {
                    Some(pointee) if p.spell(&pointee) == p.spell(&t) => CType::Known(t),
                    _ => CType::Unknown,
                }
            }
            _ => CType::Unknown,
        }
    }

    /// (kuna `elemptr`) The pointer type C gives the base of a subscript
    /// `base[k]` whose base is a variable the text declares, a global no symbol
    /// names (`dat_5068[k]`, declared in the header at the one type the function
    /// reads it at), or a constant address printed as an array name or behind
    /// its own cast: its declaration or its type is what C indexes. `None`
    /// without `elemptr`, which is what produces such subscripts.
    fn subscript_base_type(
        &self,
        p: &dyn PrintedForms,
        fd: &Funcdata,
        base: Option<VarnodeId>,
        ptradd: Option<OpId>,
    ) -> Option<Rc<Datatype>> {
        if !fd.get_arch().elem_ptr {
            return None;
        }
        let (base, ptradd) = (base?, ptradd?);
        let b = fd.vbank().get(base)?;
        if b.is_explicit() {
            if let CType::Known(t) = self.explicit_type(p, fd, base, ptradd) {
                return (t.get_metatype() == type_metatype::TYPE_PTR).then_some(t);
            }
            if !b.is_persist() {
                return None;
            }
            let t = p.global_declared_type(b.get_offset())?;
            let read = b.get_type_read_facing(ptradd);
            return (t.get_metatype() == type_metatype::TYPE_PTR
                && t.get_size() == b.get_size()
                && p.spell(&t) == p.spell(read))
            .then_some(t);
        }
        if b.is_constant() {
            let t = b.get_type_read_facing(ptradd).clone();
            return (t.get_metatype() == type_metatype::TYPE_PTR).then_some(t);
        }
        None
    }

    /// The C type of an explicit `vn`: the type its declaration line (or the
    /// signature) spells, else, for a global, its symbol's type.  A declaration that
    /// spells none of the types kuna holds for `vn` -- a merged variable declared
    /// `int *` whose member here reads as a `long` -- is `Opaque`: the text C
    /// sees is not the IR's type, so nothing can be concluded from the IR.
    pub(crate) fn explicit_type(&self, p: &dyn PrintedForms, fd: &Funcdata, vn: VarnodeId, reader: OpId) -> CType {
        let Some(v) = fd.vbank().get(vn) else { return CType::Opaque };
        let Some(high) = v.get_high() else { return CType::Opaque };
        if let Some(spelling) = self.declared_spelling(p, fd, vn) {
            let planned = p.planned_decl_type(high);
            return [
                planned,
                Some(v.get_type_read_facing(reader).clone()),
                Some(v.get_type().clone()),
            ]
            .into_iter()
            .flatten()
            .find(|t| p.spell(t) == spelling)
            .map_or(CType::Opaque, CType::Known);
        }
        let Some(h) = fd.high_bank().get(high) else { return CType::Opaque };
        let global = h.kuna_global()
            || (0..h.num_instances())
                .any(|i| fd.vbank().get(h.get_instance(i)).is_some_and(|m| m.is_persist()));
        if !global {
            return CType::Opaque;
        }
        match h.kuna_symbol_type().cloned() {
            Some(st) if st.get_size() == v.get_size() && int_range(&st).is_some() => CType::Known(st),
            _ => CType::Opaque,
        }
    }

    /// May `lhs = (want)e;` print as `lhs = e;`?  When `lhs` is declared `want`,
    /// always (the caller has already checked the conversion preserves `e`).  With
    /// `castsign` on and `lhs`'s declaration re-signed by `signedness`, also when
    /// the declared type is as wide as the cast's: a conversion to an N-bit integer
    /// depends only on the value modulo 2^N (C11 6.3.1.3, and gcc and clang define
    /// the signed case that way), so converting `e` straight to the declaration
    /// yields the bits the cast followed by the assignment's conversion would.
    fn assigns_to(&self, p: &dyn PrintedForms, fd: &Funcdata, lhs: VarnodeId, dest: &Dest) -> bool {
        if self.declared_spelling(p, fd, lhs).as_deref() == Some(dest.want) {
            return dest.exact;
        }
        if !dest.keeps {
            return false;
        }
        if self.resigned_type(p, fd, lhs).is_some_and(|d| d.get_size() == dest.target.get_size()) {
            return true;
        }
        if !self.widen_on() || self.declared_spelling(p, fd, lhs).is_none() {
            return false;
        }
        let Some(high) = fd.vbank().get(lhs).and_then(|v| v.get_high()) else { return false };
        let declared = match fd.vbank().get(lhs) {
            Some(v) => [p.planned_decl_type(high), Some(v.get_type().clone())]
                .into_iter()
                .flatten()
                .find(|t| self.declared_spelling(p, fd, lhs).as_deref() == Some(p.spell(t).as_str())),
            None => None,
        };
        declared.is_some_and(|d| self.fits_dest(p, &d, dest))
    }

    /// The type `signedness` re-declared `vn`'s variable as, when `castsign` is on
    /// and that is the declaration the printer wrote.
    fn resigned_type(&self, p: &dyn PrintedForms, fd: &Funcdata, vn: VarnodeId) -> Option<Rc<Datatype>> {
        if !self.resigned {
            return None;
        }
        let spelled = self.declared_spelling(p, fd, vn)?;
        let high = fd.vbank().get(vn)?.get_high()?;
        let d = p.planned_decl_type(high)?;
        (is_int_target(&d) && p.spell(&d) == spelled).then_some(d)
    }

    /// The spelling of the declaration an explicit `vn` prints as, when that
    /// declaration is exactly `vn`'s own storage.
    pub(crate) fn declared_spelling(&self, p: &dyn PrintedForms, fd: &Funcdata, vn: VarnodeId) -> Option<String> {
        let v = fd.vbank().get(vn)?;
        if !v.is_explicit() || v.is_constant() || v.is_annotation() {
            return None;
        }
        let high = v.get_high()?;
        let h = fd.high_bank().get(high)?;
        if h.kuna_symbol_type().is_some_and(|st| st.get_size() != v.get_size()) {
            return None;
        }
        if let Some(s) = self.locals.get(&high) {
            return Some(s.clone());
        }
        let name = p.high_name(high)?;
        self.params.get(&name).cloned()
    }

}

/// The destination a conversion at the top of a chain flows into.
struct Dest<'a> {
    /// The cast's spelling.
    want: &'a str,
    target: &'a Datatype,
    /// Does the conversion keep its operand's value?
    keeps: bool,
    /// Does a destination of exactly the cast's type perform the conversion?
    exact: bool,
    /// Does the operand print as a C integer narrower than the cast's type, which
    /// C extends as the cast does (`castwiden` widens only those destinations)?
    plain: bool,
}

/// The op that reads the value `vn` carries once `read_op` is known, looking
/// through implied `COPY`s (which print as their operand), with the varnode that
/// op reads it as.
pub(crate) fn through_copies(fd: &Funcdata, read_op: Option<OpId>, vn: VarnodeId) -> (Option<OpId>, VarnodeId) {
    let (mut reader, mut value) = (read_op, vn);
    for _ in 0..8 {
        let Some(r) = reader else { break };
        let Some(ro) = fd.obank().get(r) else { break };
        if ro.code() != OpCode::CPUI_COPY {
            break;
        }
        let Some(out) = ro.get_out() else { break };
        let Some(ov) = fd.vbank().get(out) else { break };
        if ov.is_explicit() {
            break;
        }
        let mut it = ov.descend_iter();
        match (it.next(), it.next()) {
            (Some(only), None) => {
                reader = Some(only);
                value = out;
            }
            _ => break,
        }
    }
    (reader, value)
}

/// Does the conversion `r` fix the C type of whatever it reads, so a
/// value-preserving conversion under it can go?
fn fixes_type(p: &dyn PrintedForms, fd: &Funcdata, r: OpId) -> bool {
    let Some(ro) = fd.obank().get(r) else { return false };
    let target_is_int = ro
        .get_out()
        .and_then(|o| fd.vbank().get(o))
        .is_some_and(|v| is_int_target(v.get_type_def_facing()));
    if !target_is_int {
        return false;
    }
    match ro.code() {
        OpCode::CPUI_CAST => true,
        OpCode::CPUI_INT_SEXT | OpCode::CPUI_INT_ZEXT => {
            if !p.extension_is_cast(r) {
                return false;
            }
            let Some(out) = ro.get_out().and_then(|o| fd.vbank().get(o)) else { return false };
            let reader = if out.is_explicit() {
                None
            } else {
                let mut it = out.descend_iter();
                match (it.next(), it.next()) {
                    (Some(only), None) => Some(only),
                    _ => return false,
                }
            };
            !p.extension_hidden(r, reader)
        }
        _ => false,
    }
}

/// The declared type of the parameter `arg` fills at the direct call `call`,
/// when that declaration is one C sees at this call.
pub(crate) fn trusted_param(fd: &Funcdata, call: OpId, arg: VarnodeId) -> Option<Rc<Datatype>> {
    let o = fd.obank().get(call)?;
    if o.code() != OpCode::CPUI_CALL {
        return None;
    }
    let slot = o.get_slot(arg);
    if slot < 1 {
        return None;
    }
    let fc = fd.get_call_specs(fd.get_call_specs_index(call)?);
    if fc.format_arity().is_some() || fd.get_override().find_proto_override(o.get_addr()).is_some() {
        return None;
    }
    let size = fd.vbank().get(arg)?.get_size();
    if fc.is_zext_trimmed_input(slot, size, o.num_input()) {
        return None;
    }
    let param = fc.proto().get_param(slot - 1)?;
    if !param.is_type_locked() {
        return None;
    }
    param.get_type().cloned()
}

/// Is `t` an integer type a conversion here may target?  `bool` is not: a
/// conversion to `bool` tests the operand against zero.
fn is_int_target(t: &Datatype) -> bool {
    matches!(t.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT)
        && int_range(t).is_some()
}

/// The values an integer type holds, or `None` for anything else.
pub(crate) fn int_range(t: &Datatype) -> Option<(i128, i128)> {
    if t.is_enum_type() {
        return None;
    }
    let size = t.get_size();
    if !(1..=8).contains(&size) {
        return None;
    }
    let bits = 8 * size as u32;
    match t.get_metatype() {
        type_metatype::TYPE_INT => Some((-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)),
        type_metatype::TYPE_UINT => Some((0, (1i128 << bits) - 1)),
        type_metatype::TYPE_BOOL if size == 1 => Some((0, 1)),
        _ => None,
    }
}

/// Does converting any value of `src` to `dst` leave it unchanged?
pub(crate) fn preserves(src: &Datatype, dst: &Datatype) -> bool {
    if !is_int_target(dst) {
        return false;
    }
    match (int_range(src), int_range(dst)) {
        (Some((slo, shi)), Some((dlo, dhi))) => dlo <= slo && shi <= dhi,
        _ => false,
    }
}

#[cfg(test)]
#[path = "kuna_castimplied/tests.rs"]
mod tests;
