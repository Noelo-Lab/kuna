//! (kuna) A float sign or magnitude mask a logical operation reads from
//! read-only memory is the constant in the image.
//!
//! x86 has no instruction that negates a float, takes its magnitude or copies
//! its sign: the compiler masks the register with a constant instead.
//! `float neg(float *p) { return -*p; }` is `movss (%rdi),%xmm0; xorps
//! .LC0(%rip),%xmm0`, where `.LC0` holds the sign bit in each 4-byte lane
//! (clang) or in the low lane only (gcc), and `fabsf`, `copysignf` and their
//! `double` forms are `andps`/`andpd`/`orps` with the magnitude and sign masks.
//! kuna folds a read of a non-executable read-only section only under the
//! program-wide `readonly` option, so the mask stayed a global: `neg` printed
//! `return CONCAT44(dat_400064,*a0 ^ dat_400060);`, no rule could see the sign
//! flip, and the lane the binary returns the float in carried the mask's other
//! lanes.
//!
//! [`folds`] and [`fold_slices`] fold such a read without the option. The
//! bytes must be masks of a float's bits: each 4-byte lane of the read, or of
//! the aligned 16-byte block that holds it, is the sign bit, the magnitude
//! bits, zero or all ones, and at least one lane is a sign or magnitude mask.
//! And every value read from it must reach only logical operations (`&`, `|`,
//! `^`, `~`), through copies, slices, joins, merges and spills. A read of the
//! whole 16-byte constant (`orps xmm0, m128`) is too wide for a constant, so
//! [`fold_slices`] folds each slice of it an operation reads instead. The
//! sign rules then print `-*a0`, `ABS(a0)` or the float bits they mask. A
//! range marked volatile is never folded.

use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;

/// The widest read the masks are checked across: one vector register.
const BLOCK: u64 = 16;

/// How many varnodes the walk over the readers may visit.
const BUDGET: usize = 64;

/// Is the read-only `vn`, at most eight bytes, a float mask every reader
/// combines by a logical operation (see the module header)?
pub(crate) fn folds(data: &Funcdata, vn: VarnodeId) -> bool {
    let Some(node) = data.vbank().get(vn) else { return false };
    matches!(node.get_size(), 4 | 8)
        && node.get_offset() % 4 == 0
        && !node.is_input()
        && masks(data, vn)
        && only_masked(data, vn)
}

/// Fold each slice an operation reads out of the read-only 16-byte float
/// mask `vn`; true when one was folded.
pub(crate) fn fold_slices(data: &mut Funcdata, vn: VarnodeId) -> bool {
    let Some(node) = data.vbank().get(vn) else { return false };
    if node.get_size() as u64 != BLOCK || node.get_offset() % 4 != 0 || node.is_written() || node.is_input() {
        return false;
    }
    let Some(image) = bytes(data, vn) else { return false };
    let order = big_endian(data, vn);
    if !lanes(&image, order) || !only_masked(data, vn) {
        return false;
    }
    let mut slices = Vec::new();
    let mut work = vec![vn];
    while let Some(v) = work.pop() {
        for read in readers(data, v) {
            let Some(o) = data.obank().get(read.op) else { continue };
            let whole = read.at == 0 && read.size as u64 == BLOCK;
            match o.code() {
                OpCode::CPUI_COPY if whole => work.extend(o.get_out()),
                OpCode::CPUI_SUBPIECE if whole && read.slot == 0 => {
                    let at = o.get_in(1).and_then(|c| data.vbank().get(c)).map(|c| c.get_offset() as i32);
                    let size = o.get_out().and_then(|w| data.vbank().get(w)).map(|w| w.get_size());
                    if let (Some(at), Some(size)) = (at, size) {
                        slices.push((read.op, None, at, size));
                    }
                }
                _ if !whole => slices.push((read.op, Some(read.slot), read.at, read.size)),
                _ => {}
            }
        }
    }
    let mut folded = false;
    for (op, slot, at, size) in slices {
        let (at, size) = (at as usize, size as usize);
        if size > 8 || at + size > image.len() {
            continue;
        }
        let c = data.new_constant(size as i32, value(&image[at..at + size], order));
        match slot {
            Some(slot) => {
                folded |= data.op_set_input(op, c, slot).is_ok();
            }
            None => {
                data.op_remove_input(op, 1);
                crate::ruleaction_8::rule_set_opcode(data, op, OpCode::CPUI_COPY);
                folded |= data.op_set_input(op, c, 0).is_ok();
            }
        }
    }
    folded
}

/// The four bytes `[off, off+4)` the read-only `vn` reads out of the image.
pub(crate) fn image_lane(data: &Funcdata, vn: VarnodeId, off: i32) -> Option<u32> {
    let node = data.vbank().get(vn)?;
    if !node.is_read_only()
        || node.is_volatile()
        || node.is_external_ref()
        || node.is_written()
        || off < 0
        || off + 4 > node.get_size()
    {
        return None;
    }
    let image = bytes(data, vn)?;
    let at = off as usize;
    Some(value(&image[at..at + 4], big_endian(data, vn)) as u32)
}

/// Are the image bytes of `vn`, or of the aligned 16-byte block around it,
/// float masks?
fn masks(data: &Funcdata, vn: VarnodeId) -> bool {
    let order = big_endian(data, vn);
    if bytes(data, vn).is_some_and(|own| lanes(&own, order)) {
        return true;
    }
    let Some(node) = data.vbank().get(vn) else { return false };
    let Some(start) = block_of(node.get_offset(), node.get_size() as u64) else { return false };
    let Some(space) = node.get_addr().get_space().cloned() else { return false };
    let mut block = [0u8; BLOCK as usize];
    let at = kuna_base::address::Address::new(space, start);
    data.get_arch().loader_fill(&mut block, &at).is_ok() && lanes(&block, order)
}

/// The image bytes `vn` reads.
fn bytes(data: &Funcdata, vn: VarnodeId) -> Option<Vec<u8>> {
    let node = data.vbank().get(vn)?;
    let mut buf = vec![0u8; node.get_size() as usize];
    data.get_arch().loader_fill(&mut buf, node.get_addr()).ok()?;
    Some(buf)
}

fn big_endian(data: &Funcdata, vn: VarnodeId) -> bool {
    data.vbank().get(vn).is_some_and(|n| n.get_space().is_big_endian())
}

/// The value of `bytes` in the space's byte order.
fn value(bytes: &[u8], big_endian: bool) -> u64 {
    let ordered: Vec<u8> = if big_endian { bytes.to_vec() } else { bytes.iter().rev().copied().collect() };
    ordered.into_iter().fold(0u64, |acc, b| (acc << 8) | b as u64)
}

/// Is every 4-byte lane of `bytes` the sign bit, the magnitude bits, zero or
/// all ones, and one of them a sign or magnitude mask? A `double`'s masks
/// are such lanes too.
fn lanes(bytes: &[u8], big_endian: bool) -> bool {
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return false;
    }
    let mut mask = false;
    for lane in bytes.chunks_exact(4) {
        match value(lane, big_endian) {
            0 | 0xffff_ffff => {}
            0x8000_0000 | 0x7fff_ffff => mask = true,
            _ => return false,
        }
    }
    mask
}

/// Does every value read out of `vn` reach, through copies, slices, joins,
/// merges and spills, only logical operations, at least one of them? A call
/// or a RETURN that reads it says nothing: until prototype recovery each
/// reads every register an argument or a return value may be in.
fn only_masked(data: &Funcdata, vn: VarnodeId) -> bool {
    let mut seen = vec![vn];
    let mut work = vec![vn];
    let mut masked = false;
    while let Some(v) = work.pop() {
        for read in readers(data, v) {
            let Some(o) = data.obank().get(read.op) else { return false };
            match o.code() {
                OpCode::CPUI_INT_AND | OpCode::CPUI_INT_OR | OpCode::CPUI_INT_XOR | OpCode::CPUI_INT_NEGATE => {
                    masked = true;
                    continue;
                }
                OpCode::CPUI_STORE if read.slot == 2 => continue,
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_RETURN if read.slot > 0 => continue,
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_PIECE | OpCode::CPUI_MULTIEQUAL => {}
                OpCode::CPUI_SUBPIECE | OpCode::CPUI_INDIRECT if read.slot == 0 => {}
                _ => return false,
            }
            let Some(out) = o.get_out() else { return false };
            if !seen.contains(&out) {
                if seen.len() >= BUDGET {
                    return false;
                }
                seen.push(out);
                work.push(out);
            }
        }
    }
    masked
}

/// One read of a value: the op, its input slot, and the bytes `[at,
/// at+size)` of the value it reads.
struct Read {
    op: crate::context::OpId,
    slot: i32,
    at: i32,
    size: i32,
}

/// The reads of `v`. Before heritage a temporary's readers are not linked to
/// it yet: they are the later ops of the instruction that wrote it that read
/// its storage, whole or a slice of it (`m[32,32]` of a SLEIGH local).
fn readers(data: &Funcdata, v: VarnodeId) -> Vec<Read> {
    let Some(node) = data.vbank().get(v) else { return Vec::new() };
    let (space, offset, size) = (node.get_space().get_index(), node.get_offset(), node.get_size());
    let linked: Vec<Read> = node
        .descend_iter()
        .filter_map(|r| data.obank().get(r).map(|o| Read { op: r, slot: o.get_slot(v), at: 0, size }))
        .collect();
    let internal = node.get_space().get_type() == kuna_base::space::spacetype::IPTR_INTERNAL;
    let (Some(def), true, true) = (node.get_def(), linked.is_empty(), internal) else { return linked };
    let Some(at) = data.obank().get(def).map(|o| o.get_addr().clone()) else { return linked };
    let mut reads = Vec::new();
    let mut after = false;
    for (_, id) in data.obank().iter_at(&at) {
        if id == def {
            after = true;
            continue;
        }
        let Some(o) = data.obank().get(id).filter(|_| after) else { continue };
        for k in 0..o.num_input() {
            let Some(i) = o.get_in(k).and_then(|i| data.vbank().get(i)) else { continue };
            if i.is_written() || i.get_space().get_index() != space {
                continue;
            }
            if let Some(at) = slice_at(i.get_space(), offset, size, i.get_offset(), i.get_size()) {
                reads.push(Read { op: id, slot: k, at, size: i.get_size() });
            }
        }
    }
    reads
}

/// The start of the aligned [`BLOCK`]-byte block that holds all `size` bytes
/// from `offset`, if one does. The bytes are measured from the block's start,
/// so a varnode in the last block of a 64-bit space does not pass `u64::MAX`.
fn block_of(offset: u64, size: u64) -> Option<u64> {
    let start = offset & !(BLOCK - 1);
    ((offset - start) + size <= BLOCK).then_some(start)
}

/// Where the `inner_size` bytes from `inner` lie in the `size` bytes from
/// `offset` of `space`: the first one's place among them, when all lie inside.
/// The places are taken in the space's own arithmetic
/// (`AddrSpace::range_contains`): a constant, whose offset is a value, lies in
/// no storage, and a range at the top of a 64-bit space does not pass
/// `u64::MAX`.
fn slice_at(space: &AddrSpace, offset: u64, size: i32, inner: u64, inner_size: i32) -> Option<i32> {
    let (size, inner_size) = (u64::try_from(size).ok()?, u64::try_from(inner_size).ok()?);
    space
        .range_contains(offset, size, inner, inner_size)
        .then(|| space.byte_distance(offset, inner) as i32)
}

#[cfg(test)]
mod tests {
    use kuna_base::space::{spacetype, AddrSpace, ConstantSpace};

    use super::{block_of, slice_at};

    /// A constant's offset is its value: an 8-byte sign mask of -1 lies in no
    /// storage a read could slice, though its offset plus its size passes
    /// `u64::MAX` (a debug build overflowed there on an x86-32 installer).
    #[test]
    fn a_constant_lies_in_no_storage() {
        let constant = ConstantSpace::new();
        assert_eq!(slice_at(&constant, u64::MAX, 8, u64::MAX, 8), None);
        assert_eq!(slice_at(&constant, 0, 16, 0, 8), None);
    }

    /// In a 64-bit space a slice is placed in the space's own arithmetic, at
    /// the top as anywhere.
    #[test]
    fn a_slice_at_the_top_of_a_space_is_placed() {
        let ram = AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 3, 0, 0, 0);
        let top = 16u64.wrapping_neg();
        assert_eq!(slice_at(&ram, top, 16, top + 8, 8), Some(8));
        assert_eq!(slice_at(&ram, top, 16, top + 8, 16), None);
        assert_eq!(slice_at(&ram, 0x1000, 16, 0x1004, 4), Some(4));
        assert_eq!(slice_at(&ram, 0x1000, 16, 0xffc, 4), None);
    }

    /// A varnode's aligned block is measured from the block's start, so the
    /// last block of a 64-bit space is found without passing `u64::MAX`.
    #[test]
    fn the_last_block_of_a_space_is_found() {
        assert_eq!(block_of(8u64.wrapping_neg(), 8), Some(16u64.wrapping_neg()));
        assert_eq!(block_of(4u64.wrapping_neg(), 8), None);
        assert_eq!(block_of(0x1004, 4), Some(0x1000));
        assert_eq!(block_of(0x100c, 8), None);
    }
}
