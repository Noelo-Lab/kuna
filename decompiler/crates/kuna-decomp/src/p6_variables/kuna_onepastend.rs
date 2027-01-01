//! (kuna) `endptrbound`, second half: the end of an array that is only compared with.
//!
//! [`super::kuna_endptrbound`] names the end of a buffer after proving that every access
//! through the walking pointer stays inside it. Where the step is not known, as with a
//! circular buffer whose mode only the caller knows, no such proof exists, and the end
//! address stays the address of whatever local follows the array, or of none.
//!
//! An address nothing is read or written through is a number: which object names it does
//! not matter to the machine, only to the C. So the address `end` of the frame is written
//! as `&array[n]` when
//!
//! - an array of the frame ends exactly at `end`;
//! - the address, through copies, merges and additions, reaches nothing but comparisons:
//!   no access, call, store or return can use it as the object that follows;
//! - at least one comparison is with a pointer that can only come from that array, and
//!   every other one is with a number too narrow to be an address. A comparison with any
//!   other pointer leaves the address alone.
//!
//! The frame may form the address more than once. Each use is judged by itself, so that
//! one which does name the following object keeps doing so; a use that only meets narrow
//! numbers, such as a distance from the start of a circular buffer, follows a proven one.

use super::kuna_endptrbound::{constant, is_plumbing, strip};
use crate::context::{OpId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;
use kuna_base::address::{calc_mask, Address};
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, uintb};
use kuna_num::opcodes::OpCode;
use std::rc::Rc;

/// Values followed from one address, and values asked about for one comparison.
const BUDGET: usize = 64;

/// An array of the frame, in bytes from the stack pointer on entry.
#[derive(Clone, Copy)]
struct Array {
    start: i64,
    end: i64,
}

/// Where a value can point.
#[derive(Clone, Copy, PartialEq)]
enum Points {
    /// Computed from an address inside the array, and from no other.
    Inside,
    /// Nowhere the frame shows: a number, or a pointer of unknown origin.
    Unknown,
    /// At another part of the frame, or at more than one object.
    Elsewhere,
}

/// The bytes one unit of a frame address stands for.
fn unit(space: &AddrSpace) -> i64 {
    space.get_word_size() as i64
}

/// The constant offset, in bytes, of the frame address `op` forms.
fn frame_offset(fd: &Funcdata, op: OpId, sp: VarnodeId) -> Option<i64> {
    let o = fd.obank().get(op)?;
    if !matches!(o.code(), OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB) || strip(fd, o.get_in(0)?) != sp {
        return None;
    }
    constant(fd, o.get_in(1)?)?.checked_mul(unit(fd.get_arch().manage().get_stack_space()?))
}

fn array_ending_at(fd: &Funcdata, space: &Rc<AddrSpace>, end: i64) -> Option<Array> {
    let last = Address::new(Rc::clone(space), space.wrap_offset(end.wrapping_sub(1) as uintb));
    let entry = fd.get_scope_local()?.query_container(&last, 1, &Address::new_invalid())?;
    let size = entry.size as i64;
    let start = end.checked_sub(size)?;
    (entry.sym_type.get_metatype() == type_metatype::TYPE_ARRAY
        && entry.sym_type.get_size() as i64 == size
        && entry.addr.get_offset() == space.wrap_offset(start as uintb))
    .then_some(Array { start, end })
}

struct Origin<'a> {
    fd: &'a Funcdata,
    sp: VarnodeId,
    array: Array,
    /// The answers so far; `None` while a value is being asked about.
    known: Vec<(VarnodeId, Option<Points>)>,
}

impl Origin<'_> {
    /// Where `vn` can point, or `None` when it only leads back to a value being asked
    /// about, so that a loop adds nothing to what enters it.
    fn of(&mut self, vn: VarnodeId) -> Option<Points> {
        let vn = strip(self.fd, vn);
        if let Some(&(_, points)) = self.known.iter().find(|(seen, _)| *seen == vn) {
            return points;
        }
        if self.known.len() >= BUDGET {
            return Some(Points::Elsewhere);
        }
        let index = self.known.len();
        self.known.push((vn, None));
        let points = self.derive(vn);
        self.known[index].1 = points;
        points
    }

    fn derive(&mut self, vn: VarnodeId) -> Option<Points> {
        let fd = self.fd;
        let def = fd.vbank().get(vn).and_then(|v| v.get_def());
        let offset = if vn == self.sp { Some(0) } else { def.and_then(|op| frame_offset(fd, op, self.sp)) };
        if let Some(offset) = offset {
            let inside = (self.array.start..self.array.end).contains(&offset);
            return Some(if inside { Points::Inside } else { Points::Elsewhere });
        }
        let Some(o) = def.and_then(|op| fd.obank().get(op)) else { return Some(Points::Unknown) };
        match o.code() {
            OpCode::CPUI_MULTIEQUAL => {
                let mut points = None;
                for slot in 0..o.num_input() {
                    let next = self.of(o.get_in(slot)?);
                    if next.is_some() && points.is_some() && next != points {
                        return Some(Points::Elsewhere);
                    }
                    points = next.or(points);
                }
                points
            }
            OpCode::CPUI_INT_ADD => match (self.of(o.get_in(0)?), self.of(o.get_in(1)?)) {
                (Some(Points::Unknown), other) | (other, Some(Points::Unknown)) => other,
                _ => Some(Points::Elsewhere),
            },
            OpCode::CPUI_PTRADD => self.of(o.get_in(0)?),
            _ => Some(Points::Unknown),
        }
    }
}

fn is_comparison(code: OpCode) -> bool {
    matches!(
        code,
        OpCode::CPUI_INT_EQUAL
            | OpCode::CPUI_INT_NOTEQUAL
            | OpCode::CPUI_INT_LESS
            | OpCode::CPUI_INT_LESSEQUAL
            | OpCode::CPUI_INT_SLESS
            | OpCode::CPUI_INT_SLESSEQUAL
    )
}

/// Whether `value`, the address of the end of `array`, is compared with a pointer into
/// `array`, or `None` when it is more than a number compared with such pointers and
/// narrow numbers. With `reader`, only that one use of `value` counts.
fn bounds(fd: &Funcdata, sp: VarnodeId, array: Array, value: VarnodeId, reader: Option<OpId>) -> Option<bool> {
    let mut proven = false;
    let mut values = vec![value];
    let mut next = 0;
    while let Some(&vn) = values.get(next) {
        let v = fd.vbank().get(vn)?;
        for op in v.descend_iter().filter(|&op| next > 0 || reader.is_none_or(|only| only == op)) {
            let o = fd.obank().get(op)?;
            let code = o.code();
            if is_comparison(code) {
                let other = o.get_in(int4::from(o.get_in(0) == Some(vn)))?;
                match (Origin { fd, sp, array, known: Vec::new() }).of(other) {
                    Some(Points::Inside) => proven = true,
                    Some(Points::Unknown)
                        if fd.vbank().get(other).is_some_and(|v| v.get_nz_mask() <= calc_mask(v.get_size()) >> 1) => {}
                    _ => return None,
                }
                continue;
            }
            let follows = is_plumbing(code)
                || matches!(code, OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INT_ADD)
                || (code == OpCode::CPUI_PTRADD && o.get_in(0) == Some(vn));
            let out = o.get_out().filter(|_| follows)?;
            if fd.vbank().get(out).is_none_or(|v| v.is_addr_force() || v.is_persist()) {
                return None;
            }
            if !values.contains(&out) {
                if values.len() >= BUDGET {
                    return None;
                }
                values.push(out);
            }
        }
        next += 1;
    }
    Some(proven)
}

/// Write the frame addresses proven to be the end of an array as `&array[n]`. Returns
/// the number of rewrites.
pub(super) fn rebind(fd: &mut Funcdata, space: &Rc<AddrSpace>) -> int4 {
    if !fd.get_arch().end_ptr_bound || !fd.has_type_recovery_started() {
        return 0;
    }
    let Some(sp) = fd.find_spacebase_input(space) else { return 0 };
    let Some(v) = fd.vbank().get(sp) else { return 0 };
    let size = v.get_size();
    let mut found = Vec::new();
    for op in v.descend_iter() {
        let Some(o) = fd.obank().get(op) else { continue };
        // The stack pointer read as it is has yet to be written as an address of offset 0.
        let formed = frame_offset(fd, op, sp);
        let Some(array) = array_ending_at(fd, space, formed.unwrap_or(0)) else { continue };
        let (value, reader) = if formed.is_some() { (o.get_out(), None) } else { (Some(sp), Some(op)) };
        if let Some(proven) = value.and_then(|value| bounds(fd, sp, array, value, reader)) {
            found.push((op, reader.is_some(), array, proven));
        }
    }
    let ends: Vec<i64> = found.iter().filter(|(.., proven)| *proven).map(|(_, _, array, _)| array.end).collect();
    found.retain(|(_, _, array, _)| ends.contains(&array.end));
    let mut count = 0;
    for (op, raw, array, _) in found {
        let units = |bytes: i64| (bytes / unit(space)) as uintb & calc_mask(size);
        let (start, span) = (units(array.start), units(array.end - array.start));
        let start = fd.new_constant(size, start);
        let span = fd.new_constant(size, span);
        if !raw {
            let base = fd.new_op_before(op, OpCode::CPUI_PTRSUB, sp, start, None);
            let Some(base) = fd.obank().get(base).and_then(|o| o.get_out()) else { continue };
            if let Some(o) = fd.obank_mut().get_mut(op) {
                o.clear_stop_type_propagation();
            }
            fd.op_set_opcode_code(op, OpCode::CPUI_INT_ADD);
            count += int4::from(fd.op_set_input(op, base, 0).is_ok() && fd.op_set_input(op, span, 1).is_ok());
            continue;
        }
        let Some(o) = fd.obank().get(op) else { continue };
        let (at, merges, block) = (o.get_addr().clone(), o.code() == OpCode::CPUI_MULTIEQUAL, o.get_parent());
        let slots: Vec<int4> = (0..o.num_input()).filter(|&slot| o.get_in(slot) == Some(sp)).collect();
        for slot in slots {
            // A merge reads its input at the end of the block that input comes from.
            let from = block.filter(|_| merges).map(|block| fd.bblocks_ref().block(block).get_in(slot));
            let mut end = sp;
            for (code, offset) in [(OpCode::CPUI_PTRSUB, start), (OpCode::CPUI_INT_ADD, span)] {
                let step = fd.new_op(2, at.clone());
                fd.op_set_opcode_code(step, code);
                let _ = fd.op_set_input(step, end, 0);
                let _ = fd.op_set_input(step, offset, 1);
                end = fd.new_unique_out(size, step).expect("onepastend: a new op has no output");
                match from {
                    Some(from) => fd.op_insert_end(step, from),
                    None => fd.op_insert_before(step, op),
                }
            }
            count += int4::from(fd.op_set_input(op, end, slot).is_ok());
        }
    }
    count
}
