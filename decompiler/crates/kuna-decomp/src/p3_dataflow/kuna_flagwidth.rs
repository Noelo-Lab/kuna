//! (kuna `flagwidth`) A register flag the program only ever handles as a
//! four-byte value keeps that width.
//!
//! `RuleSubvarCompZero` rebuilds a value whose only possibly-set bit is tested
//! against zero as that one bit, and the web of a flag (`int first = 1; ...
//! if (first) ...; first = 0;`) joined by MULTIEQUALs becomes a one-byte
//! `bool` declared in whatever storage the rebuilt bit landed in (`zf`, a
//! temporary). The instructions say how wide the flag is: an `int` is tested
//! with `test %eax,%eax`, a `_Bool` with `test %al,%al` or `test $1,%sil` and
//! written a byte at a time. [`capture`] reads those tests from the raw p-code,
//! before simplification folds the masks and bytes away, and [`keeps_int`]
//! declines the flow for a web whose every test is a full-width one, with no
//! byte member, kept in one register whose low byte the language names (x86,
//! m68k). Where no register has a byte of its own (ARM, AArch64) an `int` flag
//! and a `_Bool` compile alike and upstream's flow is kept.

use std::collections::{BTreeMap, BTreeSet};

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

const WIDE: u8 = 1;
const NARROW: u8 = 2;

/// The zero tests of one function's instructions, read from their raw p-code.
#[derive(Debug, Clone, Default)]
pub struct FlagTests {
    /// Per instruction: [`WIDE`] when it compares an unmasked four-byte value
    /// with zero, [`NARROW`] when it compares anything else.
    at: BTreeMap<uintb, u8>,
    /// Registers narrower than four bytes some instruction tests.
    bytes: BTreeSet<(int4, uintb)>,
    /// MULTIEQUALs of the webs a flow was declined for.
    pub(crate) kept: BTreeSet<VarnodeId>,
}

fn constant_input(data: &Funcdata, op: crate::context::OpId) -> Option<uintb> {
    let o = data.obank().get(op)?;
    (0..o.num_input()).filter_map(|k| o.get_in(k)).filter_map(|x| data.vbank().get(x)).find(|v| v.is_constant()).map(|v| v.get_offset())
}

/// The op of `reader`'s instruction that last writes `vn`'s storage before
/// `reader` does: raw p-code links no reads to writes yet.
fn raw_def(data: &Funcdata, reader: crate::context::OpId, vn: VarnodeId) -> Option<crate::context::OpId> {
    let v = data.vbank().get(vn)?;
    if let Some(d) = v.get_def() {
        return Some(d);
    }
    let r = data.obank().get(reader)?;
    let (addr, size) = (v.get_addr().clone(), v.get_size());
    let mut found = None;
    for (_, op) in data.obank().iter_at(r.get_addr()) {
        if op == reader {
            break;
        }
        let writes = data.obank().get(op).and_then(|o| o.get_out()).and_then(|w| data.vbank().get(w)).is_some_and(|w| *w.get_addr() == addr && w.get_size() == size);
        if writes {
            found = Some(op);
        }
    }
    found
}

/// Is the masked value `and` computes a parity count (x86's `PF`), which
/// tests no value of the program?
fn parity(data: &Funcdata, and: Option<crate::context::OpId>) -> bool {
    let Some(and) = and else { return false };
    let Some(o) = data.obank().get(and) else { return false };
    (0..o.num_input()).filter_map(|k| o.get_in(k)).any(|x| {
        raw_def(data, and, x).and_then(|d| data.obank().get(d)).is_some_and(|d| d.code() == OpCode::CPUI_POPCOUNT)
    })
}

/// Record what every instruction compares with zero, before simplification
/// folds the mask of `test $1,%sil` or the byte of `test %al,%al` away.
pub fn capture(data: &mut Funcdata) {
    let mut tests = FlagTests::default();
    if data.get_arch().flag_width {
        for op in data.obank().iter_alive() {
            let Some(o) = data.obank().get(op) else { continue };
            if !matches!(o.code(), OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL) || o.num_input() != 2 {
                continue;
            }
            let zero = |k: int4| o.get_in(k).and_then(|x| data.vbank().get(x)).is_some_and(|v| v.is_constant() && v.get_offset() == 0);
            let Some(x) = (if zero(1) { o.get_in(0) } else if zero(0) { o.get_in(1) } else { None }) else { continue };
            let Some(xv) = data.vbank().get(x) else { continue };
            let def = raw_def(data, op, x);
            let code = def.and_then(|d| data.obank().get(d)).map(|d| d.code());
            let masked = code == Some(OpCode::CPUI_INT_AND) && def.and_then(|d| constant_input(data, d)).is_some();
            if masked && parity(data, def) {
                continue;
            }
            let kind = if xv.get_size() == 4 && !masked { WIDE } else { NARROW };
            *tests.at.entry(o.get_addr().get_offset()).or_default() |= kind;
            let operands: Vec<VarnodeId> = match (code, def.and_then(|d| data.obank().get(d))) {
                (Some(OpCode::CPUI_INT_AND | OpCode::CPUI_INT_SUB | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR), Some(d)) => {
                    (0..d.num_input()).filter_map(|k| d.get_in(k)).collect()
                }
                _ => vec![x],
            };
            for r in operands {
                let Some(rv) = data.vbank().get(r) else { continue };
                let a = rv.get_addr();
                if rv.get_size() < 4 && a.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_PROCESSOR) {
                    tests.bytes.insert((a.get_space().map(|s| s.get_index()).unwrap_or(-1), a.get_offset()));
                }
            }
        }
    }
    *data.kuna_flag_tests = tests;
}

/// Is `vn` the operand of a possible full-width flag test: a value of at
/// least four bytes?
pub fn tested_at_full_width(data: &Funcdata, vn: VarnodeId) -> bool {
    data.get_arch().flag_width
        && data.vbank().get(vn).is_some_and(|v| v.get_size() >= 4 && !v.is_constant())
}

/// The address of the low byte of the register `vn` lives in.
fn low_byte(data: &Funcdata, vn: VarnodeId) -> Option<(int4, uintb)> {
    let v = data.vbank().get(vn)?;
    let addr = v.get_addr();
    let space = addr.get_space()?;
    if space.get_type() != spacetype::IPTR_PROCESSOR {
        return None;
    }
    Some((space.get_index(), low_offset(space, addr.get_offset(), v.get_size())))
}

/// The offset of the low byte of the `size` bytes from `offset` in `space`:
/// the first, or on a big-endian space the last, taken in the space's own
/// arithmetic, so a register whose last byte is the top of a 64-bit space
/// does not pass `u64::MAX`.
fn low_offset(space: &AddrSpace, offset: uintb, size: int4) -> uintb {
    if space.is_big_endian() && size > 0 {
        space.wrap_offset(offset.wrapping_add(size as u64 - 1))
    } else {
        offset
    }
}

/// Does the language name `low` as a one-byte register of its own (`%al`,
/// `%r12b`; m68k's `D0b`)?
fn names_byte(data: &Funcdata, vn: VarnodeId, low: (int4, uintb)) -> bool {
    let Some(space) = data.vbank().get(vn).and_then(|v| v.get_addr().get_space().cloned()) else { return false };
    data.get_arch()
        .manage()
        .register_lookup()
        .is_some_and(|lookup| !lookup.get_exact_register_name(&space, low.1, 1).is_empty())
}

/// Does stack varnode `v` share its slot with a value of another size?
fn shares_slot(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(v) = data.vbank().get(vn) else { return false };
    let addr = v.get_addr();
    let Some(space) = addr.get_space() else { return false };
    if space.get_type() != spacetype::IPTR_SPACEBASE {
        return false;
    }
    let (off, size) = (addr.get_offset(), v.get_size() as uintb);
    let start = Address::new(space.clone(), off.wrapping_sub(7) & space.get_highest());
    let end = Address::new(space.clone(), off.wrapping_add(size) & space.get_highest());
    data.vbank().iter_loc_addr_range(&start, &end).any(|w| {
        data.vbank().get(w).is_some_and(|o| {
            let (wo, ws) = (o.get_addr().get_offset(), o.get_size() as uintb);
            ws != size && wo < off.wrapping_add(size) && off < wo.wrapping_add(ws)
        })
    })
}

/// Does the one-bit flow over `traced` rebuild a register web the program only
/// ever handles as a four-byte value: tested whole against zero at least once,
/// never through a mask or a byte, never written a byte at a time, kept in one
/// register whose low byte the program could have tested on its own and does
/// not test anywhere else, and spilled to no slot that holds another value?
pub fn keeps_int(data: &Funcdata, traced: &[VarnodeId]) -> bool {
    let tests = &data.kuna_flag_tests;
    let mut wide = false;
    let mut web = false;
    let mut regs = BTreeSet::new();
    for &vn in traced {
        let Some(v) = data.vbank().get(vn) else { continue };
        if v.is_constant() {
            continue;
        }
        if v.get_size() < 4 {
            return false;
        }
        let low = low_byte(data, vn);
        if let Some(def) = v.get_def().and_then(|d| data.obank().get(d).map(|o| (d, o.code()))) {
            match def.1 {
                OpCode::CPUI_INT_AND if constant_input(data, def.0).is_some() => return false,
                OpCode::CPUI_MULTIEQUAL => {
                    if let Some(low) = low.filter(|&low| names_byte(data, vn, low)) {
                        if tests.bytes.contains(&low) {
                            return false;
                        }
                        web = true;
                    }
                }
                _ => {}
            }
        }
        if shares_slot(data, vn) {
            return false;
        }
        regs.extend(low);
        for op in v.descend_iter() {
            let Some(o) = data.obank().get(op) else { continue };
            match o.code() {
                OpCode::CPUI_INT_AND if constant_input(data, op).is_some() => return false,
                OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL if constant_input(data, op).is_some() => {
                    match tests.at.get(&o.get_addr().get_offset()) {
                        Some(&WIDE) => wide = true,
                        Some(_) => return false,
                        None => {}
                    }
                }
                _ => {}
            }
        }
    }
    wide && web && regs.len() == 1
}

/// Must a flow narrower than four bytes decline because it would rebuild part
/// of a web [`keeps_int`] kept?  A decline holds for the whole web.
pub fn holds(data: &Funcdata, mask: uintb, mut traced: impl Iterator<Item = VarnodeId>) -> bool {
    let kept = &data.kuna_flag_tests.kept;
    mask < 0xffff_ffff && !kept.is_empty() && traced.any(|vn| kept.contains(&vn))
}

#[cfg(test)]
mod tests {
    use kuna_base::space::{spacetype, AddrSpace};

    use super::low_offset;

    /// The low byte of a big-endian register is its last, taken in the space's
    /// arithmetic: at the top of a 64-bit space it is `u64::MAX`, which the
    /// offset plus the size would pass. A little-endian one's is its first.
    #[test]
    fn the_low_byte_at_the_top_of_a_space() {
        let big = AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", true, 8, 1, 3, 0, 0, 0);
        assert_eq!(low_offset(&big, 4u64.wrapping_neg(), 4), u64::MAX);
        assert_eq!(low_offset(&big, 0x100, 4), 0x103);
        let little = AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 3, 0, 0, 0);
        assert_eq!(low_offset(&little, 4u64.wrapping_neg(), 4), 4u64.wrapping_neg());
    }
}
