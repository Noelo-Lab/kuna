//! (kuna `signedness`) A function that returns a negative number returns a signed one.
//!
//! The type of a result comes from the operations on the returned value. Most
//! results have none: `if (!p) return -1; return 0;` moves two constants, and an
//! undecided value prints as `unsigned int`. The function then returns `0xffffffff`,
//! and each caller that tests the sign casts the call. `signedness` decides locals
//! ([`crate::kuna_typeround`]); this module decides the result, before the casts are
//! set and before callers take the type ([`crate::kuna_callrettype`]).
//!
//! # Evidence
//!
//! The values looked at are those that the RETURNs hand back, through copies and
//! merges ([`Returned::of`]). One of these makes the result signed:
//!
//! * a constant from -4096 to -2, such as an error number;
//! * -1 where another path returns 0. A lone -1 is often the largest unsigned value
//!   (`uid_t`, an index that means "none"): against debug info of 32-bit ARM compiled
//!   code, three in four such results are signed, and with a 0 beside it 24 in 25;
//! * a signed comparison of a returned value.
//!
//! Any unsigned use refuses: an unsigned comparison, division, right shift or
//! extension, and a constant with the top bit set that is no small negative number.
//! `0x8000000e` is a status code of UEFI, whose type is unsigned.
//!
//! # Limits
//!
//! Only an integer that inference left unsigned or unknown changes, and only its
//! sign, never its width, and only at four bytes. C promotes a narrower result, so its
//! sign would change what a caller computes ([`crate::kuna_typeround`] has the same
//! limit). An x86-64 function that sets `eax` to -1 while its result is read as eight
//! bytes returns 0xffffffff, which is no negative `long`, and of the eight-byte results
//! with a real -1 one in four is unsigned. A result with a stated type, a `bool`, `char`,
//! enum or typedef stays.

use std::rc::Rc;

use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;

/// The most values one result is followed through.
const MAX_VALUES: usize = 200;

/// The lowest constant taken for a negative number: Linux negates error numbers up to
/// this one.
const LOWEST: i64 = -4096;

/// What the returned values say about the sign.
#[derive(Debug, Default)]
struct Returned {
    zero: bool,
    minus_one: bool,
    /// A negative number below -1, or a signed comparison.
    signed: bool,
    unsigned: bool,
    /// The values an `int` result states better than their own type: constants from
    /// [`LOWEST`] to -1, and narrower values extended with zeros for the return alone.
    follow: Vec<VarnodeId>,
}

impl Returned {
    fn of(data: &Funcdata) -> Returned {
        let mut seen = Returned::default();
        let mut values = crate::kuna_structsynth::returned_values(data);
        let mut next = 0;
        while let Some(&vn) = values.get(next) {
            next += 1;
            let Some(v) = data.vbank().get(vn) else { continue };
            if v.is_constant() {
                if seen.constant(v.get_offset(), v.get_size()) {
                    seen.follow.push(vn);
                }
                continue;
            }
            for reader in v.descend_iter() {
                seen.reader(data, reader, vn);
            }
            let Some(def) = v.get_def().and_then(|op| data.obank().get(op)) else { continue };
            match def.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_MULTIEQUAL => {
                    for input in (0..def.num_input()).filter_map(|slot| def.get_in(slot)) {
                        if !values.contains(&input) {
                            values.push(input);
                        }
                    }
                }
                OpCode::CPUI_INT_RIGHT | OpCode::CPUI_INT_DIV | OpCode::CPUI_INT_REM => seen.unsigned = true,
                OpCode::CPUI_INT_ZEXT if alone(data, vn) => seen.follow.push(vn),
                _ => {}
            }
            if values.len() > MAX_VALUES {
                seen.unsigned = true;
                break;
            }
        }
        seen
    }

    /// Note a returned constant. Is it a small negative number?
    fn constant(&mut self, bits: u64, size: i32) -> bool {
        let unused = 64 - 8 * size.clamp(1, 8);
        let value = ((bits << unused) as i64) >> unused;
        match value {
            0 => self.zero = true,
            -1 => self.minus_one = true,
            LOWEST..=-2 => self.signed = true,
            i64::MIN..0 => self.unsigned = true,
            _ => {}
        }
        (LOWEST..0).contains(&value)
    }

    fn reader(&mut self, data: &Funcdata, reader: OpId, vn: VarnodeId) {
        let Some(op) = data.obank().get(reader) else { return };
        match op.code() {
            OpCode::CPUI_INT_SLESS | OpCode::CPUI_INT_SLESSEQUAL => self.signed = true,
            OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL
            | OpCode::CPUI_INT_ZEXT
            | OpCode::CPUI_INT_DIV
            | OpCode::CPUI_INT_REM => self.unsigned = true,
            OpCode::CPUI_INT_RIGHT if op.get_in(0) == Some(vn) => self.unsigned = true,
            _ => {}
        }
    }

    fn is_signed(&self) -> bool {
        !self.unsigned && (self.signed || self.minus_one && self.zero)
    }
}

/// Is `vn` the only value of its variable?
fn alone(data: &Funcdata, vn: VarnodeId) -> bool {
    let high = data.vbank().get(vn).and_then(|v| v.get_high());
    high.and_then(|h| data.high_bank().get(h)).is_some_and(|h| h.num_instances() == 1)
}

/// The type of the function's result, given `ty`, the one inference found: a signed
/// integer where that leaves the sign open or unsigned and the returned values say
/// otherwise. What the function returns then follows: -1 prints as -1, and `return x == 3;`
/// needs no cast.
pub(crate) fn result_type(data: &mut Funcdata, ty: Rc<Datatype>) -> Rc<Datatype> {
    data.kuna_set_signed_result(false);
    let open = crate::kuna_typeround::is_undecided_integer(&ty);
    if !data.get_arch().signedness.is_active()
        || !(data.get_arch().signedness_floor..=4).contains(&ty.get_size())
        || !(open || crate::kuna_typeround::is_plain_integer(&ty))
    {
        return ty;
    }
    let returned = Returned::of(data);
    let word_default = ty.get_size() < 4 && crate::kuna_wordsign::default(data) == Some(true);
    let signed = if open {
        let int = data.get_arch().types().and_then(|t| t.get_base(ty.get_size(), type_metatype::TYPE_INT).ok());
        let Some(int) = int.filter(|_| returned.is_signed() || !returned.unsigned && word_default) else { return ty };
        data.kuna_set_signed_result(true);
        int
    } else {
        ty
    };
    for vn in returned.follow {
        let open = data.vbank().get(vn).is_some_and(|v| {
            v.get_size() == signed.get_size() && crate::kuna_typeround::is_undecided_integer(v.get_type_def_facing())
        });
        if open {
            data.vn_update_type(vn, Rc::clone(&signed));
        }
    }
    signed
}

#[cfg(test)]
#[path = "kuna_resultsign/tests.rs"]
mod tests;
