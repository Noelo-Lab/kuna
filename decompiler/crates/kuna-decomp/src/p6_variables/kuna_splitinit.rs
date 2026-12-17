//! (kuna `arraysize`) A buffer its initializer writes in several steps is one
//! object.
//!
//! `char s[260] = "text";` compiles to a copy of the literal and a fill of the
//! bytes behind it, and `char s[260] = "";` to a store of the first byte, a fill
//! by words and a store of the bytes left over. The fill takes an address of its
//! own, so the frame layout ends the buffer there and starts another variable:
//!
//! ```text
//!   builtin_memcpy(v5,"text",5);      // v5 [5]
//!   builtin_memset(v6,0,0xff);        // v6 [255], read by nothing
//! ```
//!
//! [`coalesce`] joins the steps when nothing but the fill uses the fill's
//! address, or no object could start there and the function only subtracts it,
//! nothing reads or writes the filled bytes in place, constants written just
//! before it end exactly where it starts, the function uses the address they
//! start at, and that address points to bytes or the constants are text. A
//! second object that happens to follow the first has a use of its own, also
//! when that is a call the argument recovery took it away from
//! ([`note_dropped`]). Zeros stored right behind the fill and read by nothing are
//! its last bytes.

use std::rc::Rc;

use kuna_base::address::{sign_extend, Address};
use kuna_base::space::AddrSpace;
use kuna_base::types::{int4, intb, uintb};
use kuna_num::opcodes::OpCode;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::varmap::{MapState, RangeHint, RangeType};

/// Constant writes followed below a fill.
const MAX_WRITES: usize = 16;
/// Blocks followed above and below a fill.
const MAX_BLOCKS: usize = 8;
/// Bytes in front of a fill read as text.
const MAX_PREFIX: usize = 4096;
/// Compilers align an array of this many bytes.
const MIN_ALIGNED: intb = 16;
/// A fill by words leaves fewer bytes than this to single stores.
const MAX_TAIL: intb = 8;

/// Frame bytes `[lo, hi)` one op writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Written {
    op: OpId,
    lo: intb,
    hi: intb,
}

/// An address of the frame the function forms, and what it is used for.
struct Base {
    offset: intb,
    vn: VarnodeId,
    indexed: bool,
}

fn constant(fd: &Funcdata, vn: Option<VarnodeId>) -> Option<uintb> {
    let v = fd.vbank().get(vn?)?;
    v.is_constant().then(|| v.get_offset())
}

/// The live ops that read `vn`.
fn uses(fd: &Funcdata, vn: VarnodeId) -> impl Iterator<Item = OpId> + '_ {
    fd.vbank()
        .get(vn)
        .into_iter()
        .flat_map(|v| v.descend_iter())
        .filter(|&op| fd.obank().get(op).is_some_and(|o| !o.is_dead()))
}

/// The zero fills of the frame: a `memset` call or a placed fill builtin.
fn fills(fd: &Funcdata, bases: &[Base], signed: &dyn Fn(uintb) -> intb) -> Vec<Written> {
    let mut found = Vec::new();
    for i in 0..fd.num_calls() {
        let fc = fd.get_call_specs(i);
        let Some(op) = fd.obank().get(fc.get_op()) else { continue };
        if fc.get_name() != "memset" || op.code() != OpCode::CPUI_CALL || op.is_dead() {
            continue;
        }
        let Some(base) = bases.iter().find(|b| !b.indexed && op.get_in(1) == Some(b.vn)) else { continue };
        let (Some(0), Some(bytes)) = (constant(fd, op.get_in(2)), constant(fd, op.get_in(3))) else { continue };
        found.push(Written { op: fc.get_op(), lo: base.offset, hi: base.offset.saturating_add(bytes as intb) });
    }
    for op in crate::kuna_repstring::frame_builtins(fd) {
        if crate::kuna_repstring::is_fill(fd, op)
            && fd.obank().get(op).is_some_and(|o| constant(fd, o.get_in(2)) == Some(0))
        {
            found.extend(frame_range(fd, op, signed));
        }
    }
    found.retain(|w| w.lo < 0 && w.lo < w.hi && w.hi <= 0);
    found
}

fn frame_range(fd: &Funcdata, op: OpId, signed: &dyn Fn(uintb) -> intb) -> Option<Written> {
    let (frame, _) = crate::kuna_repstring::frame_of(fd, op)?;
    let lo = signed(frame.lo);
    Some(Written { op, lo, hi: lo.checked_add(intb::try_from(frame.bytes).ok()?)? })
}

/// The ops that run before `fill` on the way to it without a branch, over the
/// blocks a replaced string loop leaves behind.
fn straight_line(fd: &Funcdata, fill: OpId) -> Vec<OpId> {
    let Some((mut block, order)) =
        fd.obank().get(fill).and_then(|o| Some((o.get_parent()?, o.get_seq_num().get_order())))
    else {
        return Vec::new();
    };
    let graph = fd.bblocks_ref();
    let mut ops: Vec<OpId> = fd.bb_ops(block);
    ops.retain(|&id| fd.obank().get(id).is_some_and(|o| o.get_seq_num().get_order() < order));
    for _ in 0..MAX_BLOCKS {
        let here = graph.block(block);
        if here.size_in() != 1 {
            break;
        }
        block = here.get_in(0);
        if graph.block(block).size_out() != 1 {
            break;
        }
        ops.extend(fd.bb_ops(block));
    }
    ops
}

/// The ops that run after `fill` without a branch, in order.
fn straight_line_after(fd: &Funcdata, fill: OpId) -> Vec<OpId> {
    let Some((mut block, order)) =
        fd.obank().get(fill).and_then(|o| Some((o.get_parent()?, o.get_seq_num().get_order())))
    else {
        return Vec::new();
    };
    let graph = fd.bblocks_ref();
    let mut ops: Vec<OpId> = fd.bb_ops(block);
    ops.retain(|&id| fd.obank().get(id).is_some_and(|o| o.get_seq_num().get_order() > order));
    for _ in 0..MAX_BLOCKS {
        let here = graph.block(block);
        if here.size_out() != 1 {
            break;
        }
        block = here.get_out(0);
        if graph.block(block).size_in() != 1 {
            break;
        }
        ops.extend(fd.bb_ops(block));
    }
    ops
}

/// Does an op other than the merges and call effects of its storage read `vn`?
fn is_read(fd: &Funcdata, vn: VarnodeId) -> bool {
    let mut values = vec![vn];
    let mut next = 0;
    while let Some(&value) = values.get(next) {
        next += 1;
        for id in uses(fd, value) {
            let Some(op) = fd.obank().get(id) else { continue };
            match (op.code(), op.get_out()) {
                (OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL, Some(out)) if values.len() < MAX_WRITES => {
                    if !values.contains(&out) {
                        values.push(out);
                    }
                }
                _ => return true,
            }
        }
    }
    false
}

/// Where the buffer `fill` clears ends: behind the zeros stored for the
/// bytes a fill by words leaves over, which nothing reads as a variable.
fn end_of_tail(fd: &Funcdata, space: &Rc<AddrSpace>, fill: Written, signed: &dyn Fn(uintb) -> intb) -> intb {
    let mut hi = fill.hi;
    for id in straight_line_after(fd, fill.op) {
        let Some(op) = fd.obank().get(id).filter(|op| !op.is_dead()) else { continue };
        if op.code() != OpCode::CPUI_COPY || constant(fd, op.get_in(0)) != Some(0) {
            continue;
        }
        let Some(out) = op.get_out() else { continue };
        let Some(slot) = fd.vbank().get(out).filter(|v| v.get_space().get_index() == space.get_index()) else { continue };
        let end = hi + slot.get_size() as intb;
        if signed(slot.get_offset()) == hi && end - fill.hi < MAX_TAIL && end <= 0 && !is_read(fd, out) {
            hi = end;
        }
    }
    hi
}

/// The frame bytes the function writes from constants on its way to `fill`:
/// stores of a constant and copies of constant data.
fn constant_writes(fd: &Funcdata, space: &Rc<AddrSpace>, fill: OpId, signed: &dyn Fn(uintb) -> intb) -> Vec<Written> {
    let mut found = Vec::new();
    for id in straight_line(fd, fill) {
        let Some(op) = fd.obank().get(id).filter(|op| !op.is_dead()) else { continue };
        match op.code() {
            OpCode::CPUI_COPY if constant(fd, op.get_in(0)).is_some() => {
                let Some(out) = op.get_out().and_then(|o| fd.vbank().get(o)) else { continue };
                if out.get_space().get_index() == space.get_index() {
                    let lo = signed(out.get_offset());
                    found.push(Written { op: id, lo, hi: lo + out.get_size() as intb });
                }
            }
            OpCode::CPUI_CALLOTHER if crate::kuna_repstring::fixed_source(fd, id).is_some() => {
                found.extend(frame_range(fd, id, signed));
            }
            _ => {}
        }
    }
    found
}

/// Does `fill` start where no object of its size does?  An inlined fill at an
/// address that is not a multiple of four is past the start of its buffer when
/// the function only subtracts or compares that address otherwise.  `gcc -Os`
/// packs char arrays at any byte and clears one with `rep stosb`, so the address
/// of such an array that is passed or stored on starts an object.
fn starts_inside(fd: &Funcdata, bases: &[Base], fill: Written) -> bool {
    fill.lo % 4 != 0
        && fill.hi - fill.lo >= MIN_ALIGNED
        && crate::kuna_repstring::is_fill(fd, fill.op)
        && !handed_on(fd, bases, fill.lo, fill.op)
}

/// Does the function do more with the frame address `offset` than `fill` and
/// arithmetic, such as the subtraction of an inlined `strlen`?  A call, a
/// store, a pointer walk or an argument the call lost hands it on.
fn handed_on(fd: &Funcdata, bases: &[Base], offset: intb, fill: OpId) -> bool {
    let arithmetic = |id: OpId| {
        fd.obank().get(id).is_some_and(|op| match op.code() {
            OpCode::CPUI_INT_MULT => constant(fd, op.get_in(1)).is_some() || constant(fd, op.get_in(0)).is_some(),
            code => matches!(
                code,
                OpCode::CPUI_INT_SUB
                    | OpCode::CPUI_INT_2COMP
                    | OpCode::CPUI_INT_EQUAL
                    | OpCode::CPUI_INT_NOTEQUAL
                    | OpCode::CPUI_INT_LESS
                    | OpCode::CPUI_INT_LESSEQUAL
            ),
        })
    };
    fd.kuna_dropped_frame_args.contains(&offset)
        || bases
            .iter()
            .filter(|b| b.offset == offset)
            .any(|b| b.indexed || uses(fd, b.vn).any(|id| id != fill && !arithmetic(id)))
}

/// The start of the buffer `fill` finishes: constant writes run from it to the
/// fill, and the function takes that address for something else as well.
fn start_of(fd: &Funcdata, bases: &[Base], writes: &[Written], fill: Written) -> Option<(intb, Vec<OpId>)> {
    let mut cursor = fill.lo;
    let mut through = vec![fill.op];
    while through.len() <= MAX_WRITES {
        let write = writes.iter().filter(|w| w.hi == cursor && w.lo < cursor).min_by_key(|w| cursor - w.lo)?;
        cursor = write.lo;
        through.push(write.op);
        let taken = bases.iter().filter(|b| b.offset == cursor);
        if taken.into_iter().any(|b| b.indexed || uses(fd, b.vn).any(|op| !through.contains(&op))) {
            return Some((cursor, through));
        }
    }
    None
}

fn end_of(h: &RangeHint) -> intb {
    let items = if h.range_type == RangeType::Open && h.highind >= 0 { h.highind as intb + 1 } else { 1 };
    h.sstart.saturating_add((h.size as intb).saturating_mul(items))
}

/// Can `h`, which overlaps the buffer `[start, hi)`, be a part of it?  A slot
/// the function reads or writes on its own inside the filled bytes, even a
/// single byte, is a sign of a second object the fill clears (unoptimized code
/// keeps such an array and reads it in place), and a range that leaves the
/// buffer is another variable.
fn is_part(h: &RangeHint, start: intb, fill: Written, hi: intb) -> bool {
    let is_fill = h.sstart == fill.lo && end_of(h) == fill.hi;
    let is_slot = h.range_type == RangeType::Fixed && !is_fill;
    !h.is_type_lock()
        && start <= h.sstart
        && end_of(h) <= hi
        && !(is_slot && h.sstart >= fill.lo && h.sstart < fill.hi)
}

/// The bytes the initializer step `write` leaves in the frame.
fn initial_bytes(fd: &Funcdata, write: &Written) -> Option<Vec<u8>> {
    let size = usize::try_from(write.hi - write.lo).ok().filter(|&n| n <= MAX_PREFIX)?;
    let op = fd.obank().get(write.op)?;
    if let Some(value) = constant(fd, op.get_in(0)).filter(|_| op.code() == OpCode::CPUI_COPY) {
        let space = fd.vbank().get(op.get_out()?)?.get_space();
        // A wider constant records 64 bits.
        let bytes = value.to_le_bytes();
        let mut bytes = if value == 0 { vec![0; size] } else { bytes.get(..size)?.to_vec() };
        if space.is_big_endian() {
            bytes.reverse();
        }
        return Some(bytes);
    }
    let source = crate::kuna_repstring::fixed_source(fd, write.op)?;
    let arch = fd.get_arch();
    let space = Rc::clone(arch.manage().get_default_data_space()?);
    let mut bytes = vec![0; size];
    arch.loader_fill(&mut bytes, &Address::new(space, source)).ok()?;
    Some(bytes)
}

/// Is `bytes` a text and the zeros behind it?
fn is_text(bytes: &[u8]) -> bool {
    let length = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let (text, rest) = bytes.split_at(length);
    length > 0 && text.iter().all(|b| matches!(b, b' '..=b'~' | b'\t' | b'\n' | b'\r')) && rest.iter().all(|&b| b == 0)
}

/// The byte type of the buffer at `start`: what the address the function takes
/// points to, or `char` when nothing types that address and `prefix`, the steps
/// in front of the fill in order, is text or the single byte that empties a
/// string.  A word in front of a zeroed array may as well be a variable or the
/// first field of a record.
fn element(fd: &Funcdata, bases: &[Base], start: intb, prefix: &[&Written]) -> Option<Rc<Datatype>> {
    let mut used: Option<Rc<Datatype>> = None;
    for element in bases.iter().filter(|b| b.offset == start).filter_map(|b| pointee(fd, b)) {
        if element.get_size() != 1 || !matches!(element.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT) {
            return None;
        }
        used.get_or_insert(element);
    }
    if used.is_some() {
        return used;
    }
    let steps: Option<Vec<Vec<u8>>> = prefix.iter().map(|write| initial_bytes(fd, write)).collect();
    let bytes = steps?.concat();
    if !is_text(&bytes) && bytes != [0] {
        return None;
    }
    fd.get_arch().types()?.get_type_char(1).ok()
}

/// The scalar the address of `base` points to.
fn pointee(fd: &Funcdata, base: &Base) -> Option<Rc<Datatype>> {
    let pointee = fd.vbank().get(base.vn)?.get_type().get_ptr_to()?;
    let element = pointee.get_array_base().unwrap_or(pointee);
    let untyped = matches!(
        element.get_metatype(),
        type_metatype::TYPE_UNKNOWN | type_metatype::TYPE_VOID | type_metatype::TYPE_CODE
    );
    (!untyped).then_some(element)
}

/// Remember the frame address `vn` that a call held where an argument goes and
/// its argument list is about to drop.  The recovery drops an address that has a
/// second use, such as the fill of the buffer it points to, so `use(a, b)` prints
/// as `use(a)` and nothing but the fill still reads the address of `b`.
pub(crate) fn note_dropped(fd: &mut Funcdata, vn: VarnodeId) {
    if fd.get_arch().array_size == super::kuna_arraysize::LEVEL_OFF {
        return;
    }
    let mut value = vn;
    for _ in 0..MAX_BLOCKS {
        let before = fd
            .vbank()
            .get(value)
            .and_then(|v| v.get_def())
            .and_then(|op| fd.obank().get(op))
            .filter(|op| op.code() == OpCode::CPUI_INDIRECT)
            .and_then(|op| op.get_in(0));
        match before {
            Some(before) => value = before,
            None => break,
        }
    }
    let Some(address) = super::kuna_stackranges::frame_address(fd, value) else { return };
    if address.terms.is_empty() && !fd.kuna_dropped_frame_args.contains(&address.offset) {
        fd.kuna_dropped_frame_args.push(address.offset);
    }
}

/// Lay out each buffer a constant prefix and a fill initialize as one array.
pub(super) fn coalesce(fd: &Funcdata, state: &mut MapState, space: &Rc<AddrSpace>) {
    if fd.get_arch().array_size == super::kuna_arraysize::LEVEL_OFF || space.get_word_size() != 1 {
        return;
    }
    let Some(types) = fd.get_arch().types_rc() else { return };
    let bits = space.get_addr_size() as int4 * 8 - 1;
    let signed = |off: uintb| sign_extend(space.wrap_offset(off) as intb, bits);
    let bases: Vec<Base> = {
        let checker = state.checker_mut();
        let refs = checker.get_alias().iter().zip(checker.get_add_base());
        refs.map(|(&off, b)| Base { offset: signed(off), vn: b.base, indexed: b.index.is_some() }).collect()
    };
    let other_use = |b: &Base, known: &[OpId]| b.indexed || uses(fd, b.vn).any(|op| !known.contains(&op));
    for fill in fills(fd, &bases, &signed) {
        // An inlined `strlen` subtracts the address of the second byte.
        let inside = starts_inside(fd, &bases, fill);
        if !inside && bases.iter().any(|b| b.offset == fill.lo && other_use(b, &[fill.op])) {
            continue;
        }
        let writes = constant_writes(fd, space, fill.op, &signed);
        let Some((start, through)) = start_of(fd, &bases, &writes, fill) else { continue };
        let hi = end_of_tail(fd, space, fill, &signed);
        if fd.kuna_dropped_frame_args.iter().any(|&held| start < held && held < hi) {
            continue;
        }
        if bases.iter().any(|b| b.offset > start && b.offset < hi && b.offset != fill.lo && other_use(b, &through)) {
            continue;
        }
        let first = space.wrap_offset(start as uintb);
        let Ok(bytes) = int4::try_from(hi - start) else { continue };
        if !state.covers(first, bytes) {
            continue;
        }
        let overlaps = |h: &RangeHint| h.range_type != RangeType::Endpoint && h.sstart < hi && start < end_of(h);
        let hints = state.hints_mut();
        if hints.iter().any(|h| overlaps(h) && !is_part(h, start, fill, hi)) {
            continue;
        }
        let mut prefix: Vec<&Written> = writes.iter().filter(|w| w.lo >= start && through.contains(&w.op)).collect();
        prefix.sort_by_key(|w| w.lo);
        let Some(element) = element(fd, &bases, start, &prefix) else { continue };
        let Ok(array) = types.get_type_array(bytes, element) else { continue };
        hints.retain(|h| !overlaps(h));
        state.add_range_pub(first, Some(array), 0, RangeType::Fixed, -1);
    }
}

#[cfg(test)]
mod tests;
