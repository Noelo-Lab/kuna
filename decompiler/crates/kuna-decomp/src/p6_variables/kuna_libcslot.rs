//! (kuna `libctypes`) A frame slot takes a laid-out libc record only where what
//! else the slot holds sits on the record's members.
//!
//! `RangeHint::reconcile` (varmap.cc:62) lets two hints share bytes when the
//! smaller lands on a component of its own width. A fieldless shell has no
//! components and never passes; a record `libctypes glibc` lays out has one at
//! almost every word. A compiler that reuses one slot for a `struct stat` and an
//! array of `char *` then has every pointer line up with `st_ino` or
//! `st_nlink`, the record wins the slot, and the pointers print as subscripts of
//! integer members (`*buf[0].st_ino = '.'`, man2html `scan_request`).
//!
//! [`fits`] adds the kind to the width. Beside a laid-out record a hint must
//! start where a member starts. A pointer must land on a pointer member of its
//! width, a float on a float, and a record or other struct on a member of the
//! same name. An integer or an unknown may start on any member, because it is
//! the shape of a copy or a zeroing store that spans several, and an integer may
//! read part of an integer member (`st.st_ino >> 32`). Two different libc
//! records share a slot only where one is the other's member (`act.sa_mask`, a
//! `sigset_t`, handed to `sigemptyset`). A hint that fails does not reconcile, and the
//! merge goes on as it would for the fieldless shell; two fixed hints at one
//! offset concede an unknown type rather than let the record win on type order.
//! When the concession leaves an unknown, it holds for the rest of the merged
//! range: a later record hint inside that extent, typically the open hint the
//! record's own address leaves, concedes too rather than take an unknown that
//! proves nothing. A record that reaches past the extent still merges as before,
//! so no call is handed a slot smaller than what it fills. At `-O2` a `pollfd` and a
//! `double` whose address goes to a parser share one word, and the record's
//! open hint used to win the slot from the double.

use std::rc::Rc;

use crate::dtype::{type_metatype, Datatype};
use crate::kuna_libcfit::{laid_out, member_width_at};

/// `None` when neither hint is a laid-out libc record or both are the same one;
/// otherwise whether the two can share their bytes.
pub(crate) fn fits(a: &Rc<Datatype>, a_start: i64, b: &Rc<Datatype>, b_start: i64) -> Option<bool> {
    match (record(a), record(b)) {
        (None, None) => None,
        (Some(x), Some(y)) if x.get_name() == y.get_name() => None,
        (Some(r), _) if a_start <= b_start => Some(holds(a, &r, b_start - a_start, b)),
        (Some(r), None) => Some(holds(a, &r, b_start - a_start, b)),
        (_, Some(r)) => Some(holds(b, &r, a_start - b_start, a)),
    }
}

/// Is `t` a laid-out libc record, or an array of one?
pub(crate) fn is_record(t: &Rc<Datatype>) -> bool {
    record(t).is_some()
}

/// The laid-out libc record `t` is, or is an array of.
fn record(t: &Rc<Datatype>) -> Option<Rc<Datatype>> {
    let r = if t.get_metatype() == type_metatype::TYPE_ARRAY { t.get_array_base()? } else { Rc::clone(t) };
    laid_out(&r).then_some(r)
}

/// Can `other`, `rel` bytes into the hint typed `container` (the record `rec`
/// or an array of it), share the record's bytes?
fn holds(container: &Rc<Datatype>, rec: &Rc<Datatype>, rel: i64, other: &Rc<Datatype>) -> bool {
    let width = other.get_size() as i64;
    let size = rec.get_size() as i64;
    if rel < 0 {
        return contains(other, -rel, rec);
    }
    if container.get_metatype() != type_metatype::TYPE_ARRAY && rel + width > size {
        return false;
    }
    let at = rel.rem_euclid(size);
    if at + width > size {
        return false;
    }
    let lead = if other.get_metatype() == type_metatype::TYPE_ARRAY {
        match other.get_array_base() {
            Some(element) => element,
            None => return false,
        }
    } else {
        Rc::clone(other)
    };
    match lead.get_metatype() {
        type_metatype::TYPE_UNKNOWN => true,
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL => {
            member_width_at(rec, at).is_some() || within_integer_member(rec, at, width)
        }
        type_metatype::TYPE_PTR | type_metatype::TYPE_FLOAT => {
            member_at(rec, at, lead.get_size() as i64).is_some_and(|m| m.get_metatype() == lead.get_metatype())
        }
        type_metatype::TYPE_STRUCT => {
            member_at(rec, at, lead.get_size() as i64).is_some_and(|m| m.get_name() == lead.get_name())
        }
        _ => false,
    }
}

/// Do `width` bytes at `at` lie wholly inside one integer member of `record`, a
/// partial read of it (`st.st_ino >> 32` loads the high four bytes)?
fn within_integer_member(record: &Rc<Datatype>, mut at: i64, width: i64) -> bool {
    let mut cur = Rc::clone(record);
    loop {
        let meta = cur.get_metatype();
        if meta != type_metatype::TYPE_STRUCT && meta != type_metatype::TYPE_ARRAY {
            let integer = matches!(meta, type_metatype::TYPE_INT | type_metatype::TYPE_UINT);
            return integer && at >= 0 && at + width <= cur.get_size() as i64;
        }
        let Ok((Some(next), rest)) = cur.get_sub_type(at) else { return false };
        cur = next;
        at = rest;
    }
}

/// Does the aggregate `outer` hold `rec` as a member `at` bytes in?
fn contains(outer: &Rc<Datatype>, at: i64, rec: &Rc<Datatype>) -> bool {
    member_at(outer, at, rec.get_size() as i64).is_some_and(|m| m.get_name() == rec.get_name())
}

/// The member of `record` that starts exactly at `at` and is `width` bytes wide.
fn member_at(record: &Rc<Datatype>, mut at: i64, width: i64) -> Option<Rc<Datatype>> {
    let mut cur = Rc::clone(record);
    loop {
        if at == 0 && cur.get_size() as i64 == width {
            return Some(cur);
        }
        let meta = cur.get_metatype();
        if meta != type_metatype::TYPE_STRUCT && meta != type_metatype::TYPE_ARRAY {
            return None;
        }
        let (next, rest) = cur.get_sub_type(at).ok()?;
        cur = next?;
        at = rest;
    }
}

#[cfg(test)]
mod tests;
