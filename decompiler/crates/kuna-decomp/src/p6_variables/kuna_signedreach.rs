use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use kuna_base::address::sign_extend;
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, intb, uintb};
use kuna_num::opcodes::OpCode;

use super::kuna_storereach::{comes_from, hint_end};
use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::varmap::{MapState, RangeHint, RangeType};

const MAX_OFFSET: intb = 1 << 31;
const MAX_INDEX: intb = 1 << 12;
const MAX_STEPS: u32 = 512;
const MAX_DEPTH: u32 = 16;
const MAX_REACH: intb = 0x100;
const MAX_OBJECT: intb = 0x400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Interval {
    fixed: intb,
    lo: intb,
    hi: intb,
}

impl Interval {
    fn new(fixed: intb, lo: intb, hi: intb) -> Option<Self> {
        let within = |v: intb, most: intb| (-most..=most).contains(&v);
        (within(fixed, MAX_OFFSET) && within(lo, MAX_INDEX) && within(hi, MAX_INDEX) && lo <= hi)
            .then_some(Interval { fixed, lo, hi })
    }

    fn point(value: intb) -> Option<Self> {
        Interval::new(value, 0, 0)
    }

    fn up_to(most: intb) -> Option<Self> {
        Interval::new(0, 0, most)
    }

    fn as_point(self) -> Option<intb> {
        (self.lo == self.hi).then_some(self.fixed + self.lo)
    }

    fn plus(self, other: Self) -> Option<Self> {
        Interval::new(
            self.fixed + other.fixed,
            self.lo + other.lo,
            self.hi + other.hi,
        )
    }

    fn times(self, factor: intb) -> Option<Self> {
        let (a, b) = (self.lo.checked_mul(factor)?, self.hi.checked_mul(factor)?);
        Interval::new(self.fixed.checked_mul(factor)?, a.min(b), a.max(b))
    }

    fn fits_signed(self, bytes: int4) -> bool {
        let limit = 1i64
            .checked_shl(bytes as u32 * 8 - 1)
            .filter(|&l| l > 0)
            .unwrap_or(intb::MAX);
        -limit <= self.fixed + self.lo && self.fixed + self.hi < limit
    }

    fn fits_unsigned(self, bytes: int4) -> bool {
        self.fixed + self.lo >= 0 && (bytes >= 8 || self.fixed + self.hi < 1i64 << (bytes * 8))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    lo: intb,
    constant: intb,
    hi: intb,
    two_way: bool,
}

struct Walk<'a> {
    fd: &'a Funcdata,
    base: VarnodeId,
    steps: Cell<u32>,
    sources: RefCell<BTreeSet<VarnodeId>>,
    wide: Cell<bool>,
}

fn rounds_down(mask: intb) -> bool {
    mask & 1 == 0 && mask.count_ones() > 1
}

impl Walk<'_> {
    fn spent(&self, depth: u32) -> bool {
        self.steps.set(self.steps.get() + 1);
        depth > MAX_DEPTH || self.steps.get() > MAX_STEPS
    }

    fn constant(&self, vn: VarnodeId) -> Option<intb> {
        let v = self.fd.vbank().get(vn).filter(|v| v.is_constant())?;
        Some(sign_extend(v.get_offset() as intb, v.get_size() * 8 - 1))
    }

    fn moves_stack(&self, vn: VarnodeId) -> bool {
        let bank = self.fd.vbank();
        let register = bank.get(self.base).map(|v| (v.get_addr(), v.get_size()));
        let is_register =
            |vn: VarnodeId| bank.get(vn).map(|v| (v.get_addr(), v.get_size())) == register;
        let copies = bank
            .get(vn)
            .into_iter()
            .flat_map(|v| v.descend_iter())
            .filter_map(|id| self.fd.obank().get(id));
        is_register(vn)
            || copies
                .filter(|op| op.code() == OpCode::CPUI_COPY)
                .filter_map(|op| op.get_out())
                .any(is_register)
    }

    fn independent(&self, vn: VarnodeId, depth: u32, two_way: bool) -> bool {
        if self
            .value(vn, depth)
            .is_some_and(|i| i.as_point().is_some())
        {
            return true;
        }
        if vn == self.base || self.spent(depth) {
            return false;
        }
        let node = self.fd.vbank().get(vn);
        let def = node
            .and_then(|v| v.get_def())
            .and_then(|d| self.fd.obank().get(d));
        let two_way = two_way
            || def.is_some_and(|op| op.is_bool_output())
            || node.is_some_and(|v| v.get_nz_mask().count_ones() == 1);
        let source = || {
            self.wide.set(self.wide.get() || !two_way);
            self.sources.borrow_mut().insert(vn)
        };
        let from = |slots: &[int4]| {
            def.is_some_and(|op| {
                slots.iter().all(|&slot| {
                    op.get_in(slot)
                        .is_some_and(|input| self.independent(input, depth + 1, two_way))
                })
            })
        };
        match def.map(|op| op.code()) {
            Some(
                OpCode::CPUI_COPY
                | OpCode::CPUI_CAST
                | OpCode::CPUI_INT_ZEXT
                | OpCode::CPUI_INT_SEXT
                | OpCode::CPUI_INT_2COMP
                | OpCode::CPUI_INT_NEGATE
                | OpCode::CPUI_SUBPIECE,
            ) => from(&[0]),
            Some(
                OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_INT_MULT
                | OpCode::CPUI_INT_LEFT
                | OpCode::CPUI_INT_RIGHT
                | OpCode::CPUI_PIECE,
            ) => from(&[0, 1]),
            Some(OpCode::CPUI_INT_AND) => {
                let mask = def
                    .and_then(|op| op.get_in(1))
                    .and_then(|m| self.constant(m));
                from(&[0, 1]) && !mask.is_some_and(rounds_down)
            }
            Some(_) if def.is_some_and(|op| op.is_bool_output()) => source(),
            _ => !comes_from(self.fd, vn, self.base) && source(),
        }
    }

    fn pointer(&self, vn: VarnodeId, depth: u32) -> Option<Interval> {
        if vn == self.base {
            return Interval::point(0);
        }
        if self.spent(depth) {
            return None;
        }
        let op = self.fd.obank().get(self.fd.vbank().get(vn)?.get_def()?)?;
        let next = depth + 1;
        let moved = |from: Interval, term: VarnodeId, factor: intb| {
            let part = self.value(term, next)?;
            if part.as_point().is_none()
                && (self.moves_stack(vn) || !self.independent(term, next, false))
            {
                return None;
            }
            from.plus(part.times(factor)?)
        };
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => self.pointer(op.get_in(0)?, next),
            OpCode::CPUI_PTRSUB => moved(self.pointer(op.get_in(0)?, next)?, op.get_in(1)?, 1),
            OpCode::CPUI_PTRADD => {
                let size = self.constant(op.get_in(2)?)?;
                moved(self.pointer(op.get_in(0)?, next)?, op.get_in(1)?, size)
            }
            OpCode::CPUI_INT_SUB => moved(self.pointer(op.get_in(0)?, next)?, op.get_in(1)?, -1),
            OpCode::CPUI_INT_ADD => match self.pointer(op.get_in(0)?, next) {
                Some(found) => moved(found, op.get_in(1)?, 1),
                None => moved(self.pointer(op.get_in(1)?, next)?, op.get_in(0)?, 1),
            },
            _ => None,
        }
    }

    fn value(&self, vn: VarnodeId, depth: u32) -> Option<Interval> {
        if let Some(c) = self.constant(vn) {
            return Interval::point(c);
        }
        let v = self.fd.vbank().get(vn)?;
        let by_bits = intb::try_from(v.get_nz_mask())
            .ok()
            .and_then(Interval::up_to);
        let by_op = if self.spent(depth) {
            None
        } else {
            self.result(v.get_def(), depth)
        };
        [by_op, by_bits]
            .into_iter()
            .flatten()
            .min_by_key(|i| i.hi - i.lo)
    }

    fn result(&self, def: Option<OpId>, depth: u32) -> Option<Interval> {
        let op = self.fd.obank().get(def?)?;
        if op.is_bool_output() {
            return Interval::up_to(1);
        }
        if matches!(op.code(), OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_SUB)
            && op.get_in(0) == op.get_in(1)
        {
            return Interval::point(0);
        }
        let next = depth + 1;
        let input = |slot: int4| self.value(op.get_in(slot)?, next);
        let point = |slot: int4| input(slot).and_then(Interval::as_point);
        let width = |slot: int4| Some(self.fd.vbank().get(op.get_in(slot)?)?.get_size());
        match op.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => input(0),
            OpCode::CPUI_INT_ZEXT => {
                input(0).filter(|i| width(0).is_some_and(|w| i.fits_unsigned(w)))
            }
            OpCode::CPUI_INT_SEXT => {
                input(0).filter(|i| width(0).is_some_and(|w| i.fits_signed(w)))
            }
            OpCode::CPUI_INT_ADD => input(0)?.plus(input(1)?),
            OpCode::CPUI_INT_SUB => input(0)?.plus(input(1)?.times(-1)?),
            OpCode::CPUI_INT_2COMP => input(0)?.times(-1),
            OpCode::CPUI_INT_NEGATE => input(0)?.times(-1)?.plus(Interval::point(-1)?),
            OpCode::CPUI_INT_AND => match (point(0), point(1)) {
                (Some(a), Some(b)) => Interval::point(a & b),
                (Some(mask), _) | (_, Some(mask)) => Interval::up_to(mask),
                _ => None,
            },
            OpCode::CPUI_INT_MULT => match point(1) {
                Some(factor) => input(0)?.times(factor),
                None => input(1)?.times(point(0)?),
            },
            OpCode::CPUI_INT_LEFT => {
                let shift = u32::try_from(point(1)?).ok().filter(|&s| s < 20)?;
                input(0)?.times(1 << shift)
            }
            OpCode::CPUI_SUBPIECE if self.constant(op.get_in(1)?) == Some(0) => input(0),
            OpCode::CPUI_PIECE if point(0) == Some(0) => {
                input(1).filter(|i| width(1).is_some_and(|w| i.fits_unsigned(w)))
            }
            _ => None,
        }
    }
}

fn bounded_span(fd: &Funcdata, space: &Rc<AddrSpace>, vn: VarnodeId) -> Option<Span> {
    let base = fd.find_spacebase_input(space)?;
    let walk = Walk {
        fd,
        base,
        steps: Cell::new(0),
        sources: RefCell::default(),
        wide: Cell::new(false),
    };
    let found = walk.pointer(vn, 0).filter(|found| found.lo < 0)?;
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let start = sign_extend(
        space.wrap_offset((found.fixed + found.lo) as uintb) as intb,
        bits,
    );
    let constant = start - found.lo;
    Some(Span {
        lo: start,
        constant,
        hi: constant + found.hi,
        two_way: !walk.wide.get(),
    })
}

pub(crate) fn span(fd: &Funcdata, space: &Rc<AddrSpace>, vn: VarnodeId) -> Option<Span> {
    bounded_span(fd, space, vn).filter(|span| span.two_way && span.hi - span.lo < MAX_REACH)
}

pub(crate) fn separate_slots(fd: &Funcdata, space: &Rc<AddrSpace>, vn: VarnodeId) -> Option<uintb> {
    let apart = bounded_span(fd, space, vn).filter(|_| span(fd, space, vn).is_none())?;
    Some(space.wrap_offset(apart.constant as uintb))
}

pub(crate) fn access_window(
    fd: &Funcdata,
    space: &Rc<AddrSpace>,
    op: OpId,
) -> Option<(uintb, uintb)> {
    let start = access_start(fd, space, op)?;
    let op = fd
        .obank()
        .get(op)
        .filter(|op| op.code() == OpCode::CPUI_STORE)?;
    let span = bounded_span(fd, space, op.get_in(1)?)?;
    let width = fd.vbank().get(op.get_in(2)?)?.get_size() as intb;
    let last = span.hi + width - 1;
    ((span.lo < 0) == (last < 0)).then(|| (start, space.wrap_offset(last as uintb)))
}

pub(crate) fn lowest(fd: &Funcdata, space: &Rc<AddrSpace>, vn: VarnodeId) -> Option<uintb> {
    bounded_span(fd, space, vn).map(|s| space.wrap_offset(s.lo as uintb))
}

pub(crate) fn piece(fd: &Funcdata, sb: VarnodeId, vn: VarnodeId) -> Option<(uintb, intb)> {
    let space = fd
        .get_arch()
        .manage()
        .get_stack_space()
        .filter(|s| s.get_word_size() == 1)?;
    let def = fd.obank().get(fd.vbank().get(vn)?.get_def()?)?;
    let sums = matches!(
        def.code(),
        OpCode::CPUI_INT_ADD | OpCode::CPUI_INT_SUB | OpCode::CPUI_PTRADD
    );
    if !sums || fd.find_spacebase_input(space) != Some(sb) {
        return None;
    }
    let span = span(fd, space, vn)?;
    Some((space.wrap_offset(span.lo as uintb), span.hi - span.lo))
}

pub(crate) fn access_start(fd: &Funcdata, space: &Rc<AddrSpace>, op: OpId) -> Option<uintb> {
    if space.get_word_size() != 1 {
        return None;
    }
    let span = bounded_span(fd, space, fd.obank().get(op)?.get_in(1)?)?;
    ((span.lo < 0) == (span.hi < 0)).then(|| space.wrap_offset(span.lo as uintb))
}

#[derive(Clone, Copy)]
pub(crate) struct Reach {
    lo: intb,
    end: intb,
    width: int4,
}

impl Reach {
    pub(crate) fn of(fd: &Funcdata, vn: VarnodeId, span: Span, elem: int4) -> Self {
        let size = |vn: Option<VarnodeId>| {
            vn.and_then(|v| fd.vbank().get(v))
                .map_or(0, |v| v.get_size())
        };
        let uses = fd
            .vbank()
            .get(vn)
            .into_iter()
            .flat_map(|v| v.descend_iter());
        let accessed = uses
            .filter_map(|id| fd.obank().get(id))
            .map(|op| match op.code() {
                OpCode::CPUI_LOAD => size(op.get_out()),
                OpCode::CPUI_STORE if op.get_in(1) == Some(vn) => size(op.get_in(2)),
                _ => 0,
            });
        let width = accessed.max().filter(|&w| w > 0).unwrap_or(elem.max(1));
        Reach {
            lo: span.lo,
            end: span.hi + width as intb,
            width,
        }
    }

    pub(crate) fn last_item(&self, elem: int4) -> int4 {
        let elem = elem.max(1) as intb;
        ((self.end - self.lo + elem - 1) / elem - 1) as int4
    }
}

pub(crate) fn coalesce(
    state: &mut MapState,
    space: &Rc<AddrSpace>,
    types: &dyn TypeFactory,
    reaches: &[Reach],
) {
    for reach in reaches {
        for (hint_end, most) in [
            (hint_end as fn(&RangeHint) -> intb, MAX_REACH),
            (slot_end, MAX_OBJECT),
        ] {
            if let Some(array) = joined(state, space, types, reaches, reach, hint_end, most) {
                state.hints_mut().retain(|h| {
                    !shares(h, array.sstart, array.sstart + array.size as intb, hint_end)
                });
                state.hints_mut().push(array);
                break;
            }
        }
    }
}

fn slot_end(h: &RangeHint) -> intb {
    h.sstart + h.size as intb
}

fn shares(h: &RangeHint, lo: intb, end: intb, hint_end: fn(&RangeHint) -> intb) -> bool {
    h.range_type != RangeType::Endpoint && h.sstart < end && lo < hint_end(h)
}

fn joined(
    state: &mut MapState,
    space: &Rc<AddrSpace>,
    types: &dyn TypeFactory,
    reaches: &[Reach],
    reach: &Reach,
    hint_end: fn(&RangeHint) -> intb,
    most: intb,
) -> Option<RangeHint> {
    let (mut lo, mut end) = (reach.lo, reach.end);
    loop {
        let hints = state
            .hints_mut()
            .iter()
            .filter(|h| shares(h, lo, end, hint_end))
            .map(|h| (h.sstart, hint_end(h)));
        let others = reaches
            .iter()
            .filter(|r| r.lo < end && lo < r.end)
            .map(|r| (r.lo, r.end));
        let wider = hints
            .chain(others)
            .fold((lo, end), |(l, e), (from, to)| (l.min(from), e.max(to)));
        if wider.1 - wider.0 > most {
            return None;
        }
        if wider == (lo, end) {
            break;
        }
        (lo, end) = wider;
    }
    let start = space.wrap_offset(lo as uintb);
    if !state.covers(start, (end - lo) as int4) {
        return None;
    }
    let inside: Vec<&RangeHint> = state
        .hints_mut()
        .iter()
        .filter(|h| shares(h, lo, end, hint_end))
        .collect();
    if inside
        .iter()
        .any(|h| h.is_type_lock() || is_record(&element(h)))
    {
        return None;
    }
    let width = element_width(&inside, lo, end, reach.width)?;
    let element = element_type(&inside, width, types)?;
    let count = ((end - lo) / width as intb) as int4;
    if count < 2 {
        return None;
    }
    let array = types.get_type_array(count, element).ok()?;
    Some(RangeHint::new(
        start,
        array.get_size(),
        lo,
        array,
        0,
        RangeType::Fixed,
        -1,
    ))
}

fn is_record(ty: &Datatype) -> bool {
    matches!(
        ty.get_metatype(),
        type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION
    )
}

fn element(hint: &RangeHint) -> Rc<Datatype> {
    let mut ty = Rc::clone(&hint.type_);
    while let Some(inner) = ty
        .get_array_base()
        .filter(|_| ty.get_metatype() == type_metatype::TYPE_ARRAY)
    {
        ty = inner;
    }
    ty
}

fn element_width(inside: &[&RangeHint], lo: intb, end: intb, wanted: int4) -> Option<int4> {
    [8, 4, 2, 1]
        .into_iter()
        .filter(|&w| w <= wanted.max(1))
        .find(|&w| {
            let w = w as intb;
            (end - lo) % w == 0
                && inside
                    .iter()
                    .filter(|h| h.range_type == RangeType::Fixed)
                    .all(|h| {
                        let (at, size, part) = (
                            (h.sstart - lo) % w,
                            h.size as intb,
                            element(h).get_size() as intb,
                        );
                        at + size <= w
                            || (at == 0 && size % w == 0 && (part % w == 0 || w % part == 0))
                    })
        })
}

fn element_type(
    inside: &[&RangeHint],
    width: int4,
    types: &dyn TypeFactory,
) -> Option<Rc<Datatype>> {
    let unknown = |ty: &Datatype| ty.get_metatype() == type_metatype::TYPE_UNKNOWN;
    let integer = |ty: &Datatype| {
        matches!(
            ty.get_metatype(),
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT
        )
    };
    let known: Vec<_> = inside
        .iter()
        .map(|h| element(h))
        .filter(|ty| !unknown(ty))
        .collect();
    let same = |ty: &Rc<Datatype>| known.iter().all(|other| Rc::ptr_eq(other, ty));
    if let Some(ty) = known
        .first()
        .filter(|ty| ty.get_size() == width && same(ty))
    {
        return Some(Rc::clone(ty));
    }
    let agreed = known
        .iter()
        .find(|ty| ty.get_size() == width)
        .filter(|_| known.iter().all(|ty| integer(ty)));
    match agreed {
        Some(ty) => Some(Rc::clone(ty)),
        None => types.get_base(width, type_metatype::TYPE_UNKNOWN).ok(),
    }
}

#[cfg(test)]
mod tests;
