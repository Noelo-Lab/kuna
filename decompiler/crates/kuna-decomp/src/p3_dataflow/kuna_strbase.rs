//! (kuna `stringcalls`) May the two strings of a copy loop lie in one object?
//!
//! `while (*d++ = *s++);` moves a string down its own buffer when `d` is below
//! `s`, the way a program drops leading spaces or the first word of a line.
//! `strcpy` is not defined there, so such a loop must stay a loop. The loop says
//! nothing of where the two addresses come from; this walks back over what
//! computes them, through merges, sums and values stored in between, to the
//! values no arithmetic defines: parameters, loaded pointers, results of calls,
//! the frame and the image. Two strings may lie in one object when
//!
//! * they share such a value, unless it is an index into two arrays: no pointer
//!   by its type, while each side has a pointer of its own;
//! * one is the result of a call that was given a pointer into what the other
//!   is built on (`strchr(p, ' ')`);
//! * or the walk does not end, or finds no value for one of them.
//!
//! The frame and the image each count as one object here. Two strings a known
//! distance apart are `kuna_strloop`'s to judge.

use kuna_num::opcodes::OpCode::*;

use crate::context::{OpId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;
use crate::funcdata_varnode::op_iop_decode;
use crate::kuna_strloop::{constant, sum_of, Affine};
use crate::op::PcodeOp;

/// The most values looked at for one address.
const MAX_VALUES: usize = 128;

/// A value an address is built on.
#[derive(Clone, Copy, PartialEq)]
enum Base {
    /// A value no arithmetic defines.
    Value(VarnodeId),
    /// What a variable in memory holds: its space and offset.
    Variable(i32, u64),
    /// A constant that can be an address of the image.
    Image,
}

fn def(data: &Funcdata, v: VarnodeId) -> Option<&PcodeOp> {
    data.obank().get(data.vbank().get(v)?.get_def()?).filter(|o| !o.is_dead())
}

/// The call that may have left `v`: as its result, or on its way through.
fn result_of(data: &Funcdata, v: VarnodeId) -> Option<OpId> {
    let o = data.vbank().get(v)?.get_def()?;
    let d = data.obank().get(o)?;
    let by = match d.code() {
        CPUI_INDIRECT => op_iop_decode(data.vbank().get(d.get_in(1)?)?.get_offset()),
        _ => o,
    };
    let call = data.obank().get(by).filter(|p| !p.is_dead())?;
    matches!(call.code(), CPUI_CALL | CPUI_CALLIND | CPUI_CALLOTHER).then_some(by)
}

/// Can the constant `k` be an address?
fn in_image(data: &Funcdata, k: u64) -> bool {
    let space = data.get_arch().manage().get_default_data_space();
    space.is_some_and(|s| k != 0 && s.get_pointer_lower_bound() <= k && k <= s.get_pointer_upper_bound())
}

/// The values the address `sum` is built on; `None` when there are too many.
fn bases(data: &Funcdata, sum: &Affine) -> Option<Vec<Base>> {
    let mut walk = Walk { found: Vec::new(), seen: Vec::new(), numbers: Vec::new(), width: sum.width() };
    if in_image(data, sum.k) {
        walk.note(Base::Image);
    }
    walk.back(data, sum.terms.iter().filter(|t| t.1 == 1).map(|t| t.0).collect())?;
    // With no pointer in sight, one was cut to half its size and widened again.
    if walk.found.is_empty() {
        walk.width = 0;
        let numbers = std::mem::take(&mut walk.numbers);
        walk.back(data, numbers)?;
    }
    Some(walk.found)
}

struct Walk {
    found: Vec<Base>,
    seen: Vec<VarnodeId>,
    /// What was widened to a term.
    numbers: Vec<VarnodeId>,
    /// The size a pointer has; smaller values are numbers.
    width: i32,
}

impl Walk {
    fn note(&mut self, base: Base) {
        if !self.found.contains(&base) {
            self.found.push(base);
        }
    }

    fn back(&mut self, data: &Funcdata, mut work: Vec<VarnodeId>) -> Option<()> {
        while let Some(v) = work.pop() {
            if self.seen.contains(&v) {
                continue;
            }
            if self.seen.len() == MAX_VALUES {
                return None;
            }
            self.seen.push(v);
            let n = data.vbank().get(v)?;
            if n.is_constant() {
                if in_image(data, n.get_offset()) {
                    self.note(Base::Image);
                }
                continue;
            }
            if n.get_size() < self.width {
                continue;
            }
            if n.is_persist() {
                self.note(Base::Variable(n.get_space().get_index(), n.get_offset()));
            }
            let Some(d) = def(data, v) else {
                self.note(Base::Value(v));
                continue;
            };
            match d.code() {
                // A register or variable after a call holds what it did, or what
                // the call left there.
                CPUI_INDIRECT => {
                    if result_of(data, v).is_some() {
                        self.note(Base::Value(v));
                    }
                    work.extend(d.get_in(0));
                }
                CPUI_COPY | CPUI_CAST | CPUI_INT_SUB | CPUI_INT_AND | CPUI_PTRADD => work.extend(d.get_in(0)),
                CPUI_INT_ADD | CPUI_INT_OR | CPUI_PTRSUB | CPUI_MULTIEQUAL => {
                    work.extend((0..d.num_input()).filter_map(|i| d.get_in(i)));
                }
                CPUI_INT_ZEXT | CPUI_INT_SEXT if self.width > 0 => self.numbers.extend(d.get_in(0)),
                CPUI_INT_ZEXT | CPUI_INT_SEXT | CPUI_SUBPIECE if self.width == 0 => work.extend(d.get_in(0)),
                // A number: a scaled index, a length.
                CPUI_INT_MULT | CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT | CPUI_INT_2COMP | CPUI_INT_NEGATE => {}
                CPUI_CALLOTHER if d.get_in(0).and_then(|id| constant(data, id)).is_some_and(is_length) => {}
                _ => self.note(Base::Value(v)),
            }
        }
        Some(())
    }
}

/// Is `id` the builtin of a string's length?
fn is_length(id: u64) -> bool {
    id == crate::userop::BUILTIN_STRLEN as u64 || id == crate::userop::BUILTIN_WCSLEN as u64
}

/// Are `a` and `b` one value: the same one, or loads of one address?
fn same(data: &Funcdata, a: Base, b: Base) -> bool {
    if a == b {
        return true;
    }
    let loaded = |base: Base| {
        let Base::Value(v) = base else { return None };
        let d = def(data, v).filter(|d| d.code() == CPUI_LOAD)?;
        sum_of(data, d.get_in(1)?)
    };
    matches!((loaded(a), loaded(b)), (Some(x), Some(y)) if x == y)
}

/// Is `base` known to be a pointer?
fn points(data: &Funcdata, base: Base) -> bool {
    match base {
        Base::Image => true,
        Base::Variable(..) => false,
        Base::Value(v) => data.vbank().get(v).is_some_and(|n| {
            let passed = def(data, v).is_some_and(|d| d.code() == CPUI_INDIRECT);
            n.is_spacebase() || n.get_type().get_metatype() == type_metatype::TYPE_PTR && !passed
        }),
    }
}

/// Is one of `mine` the result of a call given a pointer into what `other`, whose
/// values are `theirs`, is built on? The frame and the image hold many objects,
/// so a pointer into one of those counts only when it is `other` itself.
fn returned(data: &Funcdata, mine: &[Base], other: &Affine, theirs: &[Base]) -> bool {
    let call = |base: &Base| match *base {
        Base::Value(v) => result_of(data, v),
        _ => None,
    };
    let wide = |b: Base| b == Base::Image || matches!(b, Base::Value(v) if data.vbank().get(v).is_some_and(|n| n.is_spacebase()));
    let given = |o: OpId| {
        let p = data.obank().get(o);
        let inputs = p.into_iter().flat_map(|p| (1..p.num_input()).filter_map(|i| p.get_in(i)));
        inputs.filter_map(|v| sum_of(data, v)).filter(|a| a.width() == other.width()).any(|a| {
            a == *other
                || bases(data, &a).is_none_or(|b| b.iter().any(|&x| !wide(x) && theirs.iter().any(|&y| same(data, x, y))))
        })
    };
    mine.iter().filter_map(call).any(given)
}

/// May strings at `dest` and `source`, each a sum over values no arithmetic
/// defines, lie in one object?
pub(crate) fn may_share(data: &Funcdata, dest: &Affine, source: &Affine) -> bool {
    let (Some(to), Some(from)) = (bases(data, dest), bases(data, source)) else { return true };
    if to.is_empty() || from.is_empty() {
        return true;
    }
    let common = |b: Base, side: &[Base]| side.iter().any(|&o| same(data, b, o));
    if to.iter().any(|&b| common(b, &from)) {
        let index = to.iter().filter(|&&b| common(b, &from)).all(|&b| !points(data, b));
        let own = |side: &[Base], other: &[Base]| side.iter().any(|&b| points(data, b) && !common(b, other));
        if !index || !own(&to, &from) || !own(&from, &to) {
            return true;
        }
    }
    returned(data, &to, source, &from) || returned(data, &from, dest, &to)
}
