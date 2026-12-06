//! (kuna `bytestorewidth`) Keep a constant integer write into a byte array at its
//! native width.
//!
//! Upstream `SplitDatatype` (`RuleSplitCopy`, `RuleSplitStore`) splits a constant
//! COPY or STORE into one write per component of its destination type. For a
//! character array that is the point: GCC's inlined `memcpy(buf, "abc", 4)` is one
//! `str w1,[x0]` that prints as `buf[0] = 'a'; ... buf[3] = '\0';`, and the
//! stack-string recovery joins such pieces into `builtin_strncpy`. A 4-byte
//! integer that lands in a byte array prints the same way, as four assignments of
//! its bytes (`v1[1].preceding[0] = 3; v1[1].preceding[1] = 0; ...`), and the one
//! native access and its width disappear. That happens through a record view whose
//! array covers the field, and on a stack record whose leading `char` array a
//! `strncpy` destination typed and whose extent then covers the integer fields
//! after it.
//!
//! With the option on, the default, a constant write of two, four or eight
//! bytes whose destination lies inside one array of one-byte integer or
//! character elements stays whole unless a recovery may need its bytes. The
//! decision reads the runs of abutting constant writes at its root in its block,
//! clipped to that array ([`runs`]): the write splits when its own bytes are
//! text followed only by NULs (an inlined `strcpy` of a literal, a padded
//! initializer) or two characters or more with NULs among them (UTF-16 text,
//! a table of short strings), and also while any run in the array holds what
//! the string recovery counts as four characters (the leading non-NUL bytes
//! and one NUL), four characters with NULs among them, or sixteen equal bytes
//! the fill recovery would take ([`stays_whole`]), since both give up on an
//! array with a wider write in it. A 4- or 8-byte integer
//! written alone (`0`, `3`, `100`, `0x8000`) or beside another whose high bytes
//! are zero keeps its width; a string in one write or several, escapes and
//! Latin-1 included, an integer whose leading non-NUL bytes and a NUL reach
//! four (`-1`, `1000000`), a 2-byte write of one character and a NUL (`100` as
//! a `short`, which is how an inlined `strcpy` of a one-character literal
//! writes), any write into an array that also holds a string or fill, a write
//! of three, five, six or seven bytes, which has no type to print at, a write
//! that covers a whole byte array held in a register, which would print as an
//! assignment to the array, and a write into distinct one-byte record fields,
//! which each have a name of their own, still split. The constant is the value
//! itself, or the `INT_ZEXT` of a
//! constant or `PIECE` of two constants that `SplitDatatype` also splits into
//! constant pieces, and its bytes are read in memory order.

use std::rc::Rc;

use kuna_base::address::calc_mask;
use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;

use super::kuna_constantbytes::pair;
use super::kuna_memoryguard::memory_space;
use crate::constseq::ArraySequence;
use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype};
use crate::funcdata::Funcdata;
use crate::kuna_memsetsequence::MemsetSequence;

/// Should the constant `vn` that `op` writes to a destination of type `dest` in
/// a space of the given byte order stay one write instead of being split?
pub(super) fn keeps_constant_whole(
    data: &Funcdata,
    op: OpId,
    vn: VarnodeId,
    dest: &Rc<Datatype>,
    big_endian: bool,
) -> bool {
    let Some((value, size)) = constant_value(data, vn) else { return false };
    let Some(own) = memory_bytes(value, size, big_endian).filter(|_| matches!(size, 2 | 4 | 8)) else { return false };
    if text_like(&own[..size as usize]) {
        return false;
    }
    let Some((offset, extent)) = byte_array_window(dest, size) else { return false };
    if offset == 0 && extent == size as i64 && dest.get_partial_base().is_none() && !writes_memory(data, op) {
        return false;
    }
    runs(data, op, big_endian, offset, extent).is_some_and(|runs| stays_whole(&runs, size as usize))
}

/// The value and size of `vn` when it is a constant, or an `INT_ZEXT` of a
/// constant or a `PIECE` of two constants no wider than eight bytes.
pub(super) fn constant_value(data: &Funcdata, vn: VarnodeId) -> Option<(u64, i32)> {
    let v = data.vbank().get(vn)?;
    let size = v.get_size();
    if v.is_constant() {
        return Some((v.get_offset(), size));
    }
    if !v.is_written() || size > 8 {
        return None;
    }
    let op = data.obank().get(v.get_def()?)?;
    let input = |slot| op.get_in(slot).and_then(|i| data.vbank().get(i)).filter(|i| i.is_constant());
    match op.code() {
        OpCode::CPUI_INT_ZEXT => input(0).map(|low| (low.get_offset() & calc_mask(low.get_size()), size)),
        OpCode::CPUI_PIECE => {
            let (high, low) = (input(0)?, input(1)?);
            Some((pair(high.get_offset(), low.get_offset(), low.get_size(), 0, size), size))
        }
        _ => None,
    }
}

/// Does `op` write memory: a STORE, or a COPY into a stack or the default data
/// space? A write that covers a whole byte array held in a register would
/// print as an assignment to the array itself (`v20 = 0;` for an
/// `unsigned char v20 [4]`), so it splits.
fn writes_memory(data: &Funcdata, op: OpId) -> bool {
    let Some(o) = data.obank().get(op) else { return false };
    match o.code() {
        OpCode::CPUI_STORE => true,
        OpCode::CPUI_COPY => {
            o.get_out().and_then(|out| data.vbank().get(out)).is_some_and(|v| memory_space(data, &v.get_addr()))
        }
        _ => false,
    }
}

/// Where a constant write lands: an address space, for a COPY's output and for
/// a STORE through a constant pointer alike, or the varnode a STORE's pointer is
/// a constant offset from, with the start and size of the bytes written.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Root {
    Space(usize),
    Pointer(VarnodeId),
}

fn destination(data: &Funcdata, op: OpId) -> Option<(Root, i64, i64, VarnodeId)> {
    let o = data.obank().get(op)?;
    match o.code() {
        OpCode::CPUI_COPY => {
            let out = data.vbank().get(o.get_out()?)?;
            let space = out.get_space().get_index() as usize;
            Some((Root::Space(space), out.get_offset() as i64, out.get_size() as i64, o.get_in(0)?))
        }
        OpCode::CPUI_STORE => {
            let value = o.get_in(2)?;
            let size = data.vbank().get(value)?.get_size() as i64;
            let index = data.vbank().get(o.get_in(0)?)?.get_offset();
            let space = data.get_arch().manage().get_space(i32::try_from(index).ok()?)?;
            let (addr_size, word_size) = (space.get_addr_size(), space.get_word_size());
            match pointer_root(data, o.get_in(1)?) {
                (Some(base), units) => {
                    Some((Root::Pointer(base), AddrSpace::address_to_byte_int(units, word_size), size, value))
                }
                (None, units) => {
                    let offset = space_byte_offset(units, addr_size, word_size);
                    Some((Root::Space(index as usize), offset, size, value))
                }
            }
        }
        _ => None,
    }
}

/// The byte offset in its space of an address `units` in a space of the given
/// address and word sizes, as a COPY's output offset reads it: unsigned and
/// masked to the address size.
fn space_byte_offset(units: i64, addr_size: u32, word_size: u32) -> i64 {
    let address = (units as u64 & calc_mask(addr_size as i32)) as i64;
    AddrSpace::address_to_byte_int(address, word_size)
}

/// The varnode `vn` is a constant offset from, through copies and constant
/// additions, and that offset in address units; `None` for a constant pointer,
/// whose value, read unsigned, is then the offset.
fn pointer_root(data: &Funcdata, mut vn: VarnodeId) -> (Option<VarnodeId>, i64) {
    let mut offset: i64 = 0;
    for _ in 0..16 {
        let Some(v) = data.vbank().get(vn) else { break };
        if v.is_constant() {
            return (None, offset.wrapping_add(v.get_offset() as i64));
        }
        let Some(def) = v.get_def().and_then(|d| data.obank().get(d)) else { break };
        let constant = |slot| def.get_in(slot).and_then(|i| data.vbank().get(i)).filter(|i| i.is_constant());
        let step = match def.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => Some(0),
            OpCode::CPUI_INT_ADD | OpCode::CPUI_PTRSUB => constant(1).map(|c| signed(c.get_offset(), c.get_size())),
            OpCode::CPUI_INT_SUB => constant(1).map(|c| signed(c.get_offset(), c.get_size()).wrapping_neg()),
            OpCode::CPUI_PTRADD => constant(1)
                .zip(constant(2))
                .map(|(i, m)| signed(i.get_offset(), i.get_size()).wrapping_mul(m.get_offset() as i64)),
            _ => None,
        };
        let (Some(step), Some(base)) = (step, def.get_in(0)) else { break };
        offset = offset.wrapping_add(step);
        vn = base;
    }
    (Some(vn), offset)
}

fn signed(value: u64, size: i32) -> i64 {
    let bits = 64 - 8 * size.clamp(1, 8) as u32;
    ((value << bits) as i64) >> bits
}

/// A run's bytes in memory order and, in the written op's run, where its bytes start.
type Run = (Vec<u8>, Option<usize>);

/// A constant write at one root: where it starts, how many bytes it writes,
/// those bytes in memory order (`None` past eight bytes, which a constant
/// varnode's value does not hold), and whether it is the write being judged.
type Write = (i64, i64, Option<[u8; 8]>, bool);

/// The runs of constant writes in `op`'s block at its root inside the array
/// window around it, `offset` bytes into an array of `extent` bytes ([`group`]).
fn runs(data: &Funcdata, op: OpId, big_endian: bool, offset: i64, extent: i64) -> Option<Vec<Run>> {
    let block = data.obank().get(op)?.get_parent()?;
    let (root, own, _, _) = destination(data, op)?;
    let mut writes: Vec<Write> = Vec::new();
    for other in data.bb_ops(block) {
        let Some((r, start, len, value)) = destination(data, other) else { continue };
        let Some((value, size)) = constant_value(data, value).filter(|_| r == root) else { continue };
        writes.push((start, len, memory_bytes(value, size, big_endian), other == op));
    }
    let lo = own.wrapping_sub(offset);
    group(writes, lo, lo.wrapping_add(extent))
}

/// The bytes of a constant of `size` bytes in memory order, the first `size`
/// of the array; `None` past eight.
fn memory_bytes(value: u64, size: i32, big_endian: bool) -> Option<[u8; 8]> {
    if !(1..=8).contains(&size) {
        return None;
    }
    let mut bytes = [0u8; 8];
    for i in 0..size as usize {
        bytes[if big_endian { size as usize - 1 - i } else { i }] = (value >> (i * 8)) as u8;
    }
    Some(bytes)
}

/// The writes that abut one another, as runs clipped to `[lo, hi)`, of those
/// that reach into it. `None`, so that the judged write splits, when another
/// write overlaps its run without abutting it or a write whose bytes are not
/// known reaches into the window.
fn group(mut writes: Vec<Write>, lo: i64, hi: i64) -> Option<Vec<Run>> {
    let reaches = |start: i64, stop: i64| start < hi && stop > lo;
    let end = |w: &Write| w.0.wrapping_add(w.1);
    if writes.iter().any(|w| w.2.is_none() && reaches(w.0, end(w))) {
        return None;
    }
    writes.retain(|w| w.2.is_some());
    writes.sort_by_key(|w| w.0);
    let mut out: Vec<Run> = Vec::new();
    let mut i = 0;
    while i < writes.len() {
        let first = i;
        while i + 1 < writes.len() && writes[i + 1].0 == end(&writes[i]) {
            i += 1;
        }
        let last = i;
        i += 1;
        let (start, stop) = (writes[first].0, end(&writes[last]));
        if !reaches(start, stop) {
            continue;
        }
        let mine = (first..=last).find(|&k| writes[k].3);
        let outside = |k: usize| k < first || k > last;
        if mine.is_some() && writes.iter().enumerate().any(|(k, w)| outside(k) && w.0 < stop && end(w) > start) {
            return None;
        }
        let (from, to) = (start.max(lo), stop.min(hi));
        let mut clipped = Vec::with_capacity((to - from) as usize);
        for w in &writes[first..=last] {
            let bytes = w.2.as_ref().map_or(&[][..], |b| &b[..w.1 as usize]);
            let skip = (from - w.0).clamp(0, w.1) as usize;
            let take = (to - w.0).clamp(0, w.1) as usize;
            clipped.extend_from_slice(&bytes[skip..take.max(skip)]);
        }
        out.push((clipped, mine.map(|k| (writes[k].0 - from) as usize)));
    }
    Some(out)
}

/// Does `op`'s write of `len` bytes stay whole beside the other runs of
/// constant writes in its array ([`runs`])? Not when its own bytes are text
/// ([`text_like`]), nor while any run in the array holds bytes a recovery takes
/// ([`recovered`]): both recoveries collect the array element by element and
/// give up on it at a wider write, so a write kept whole there can cost the
/// string or fill beside it, and the array splits as upstream.
fn stays_whole(runs: &[Run], len: usize) -> bool {
    let Some((bytes, at)) = runs.iter().find_map(|(b, at)| at.map(|at| (b, at))) else { return false };
    let minimum = ArraySequence::MINIMUM_SEQUENCE_LENGTH as usize;
    !text_like(&bytes[at..at + len]) && !runs.iter().any(|(b, _)| recovered(b) || spread_text(b, minimum))
}

/// Would a recovery take bytes of this run: characters the string recovery
/// counts to its minimum, the leading non-NUL bytes and one NUL after them
/// ([`ArraySequence::form_byte_array`]), any byte but NUL being a character
/// there, or equal bytes as many as a fill needs ([`MemsetSequence`])?
fn recovered(bytes: &[u8]) -> bool {
    let fill = MemsetSequence::MINIMUM_FILL_BYTES as usize;
    if bytes.chunk_by(|a, b| a == b).any(|same| same.len() >= fill) {
        return true;
    }
    let minimum = ArraySequence::MINIMUM_SEQUENCE_LENGTH as usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0 {
            i += 1;
            continue;
        }
        let first = i;
        while i < bytes.len() && bytes[i] != 0 {
            i += 1;
        }
        if (i + 1).min(bytes.len()) - first >= minimum {
            return true;
        }
    }
    false
}

/// Are these bytes text followed only by NULs: what an inlined `strcpy` or
/// `strcat` of a literal writes (`"/\0"`, `"abc\0"`), a chunk of a longer
/// string, or a short initializer padded with NULs (`"ok"` in a `char s[8]`)?
/// One character followed by more than one NUL reads as an integer stored
/// little-endian (`100` is `64 00 00 00`), and a leading NUL as a high zero.
/// Characters with NULs among them are text too ([`spread_text`]).
fn text_like(bytes: &[u8]) -> bool {
    let chars = bytes.iter().take_while(|&&b| b != 0).count();
    let padded = bytes[chars..].iter().all(|&b| b == 0);
    (chars > 0 && padded && (chars >= 2 || bytes.len() <= 2) && reads_as_text(&bytes[..chars]))
        || spread_text(bytes, 2)
}

/// Do at least `minimum` bytes other than NUL read as text with NULs among
/// them: UTF-16 text in a byte array (`"\\\0C\0"`) or a table of short
/// NUL-separated strings (`"/.\0vd\0Hr"`)?
fn spread_text(bytes: &[u8], minimum: usize) -> bool {
    bytes.iter().filter(|&&b| b != 0).count() >= minimum && reads_as_text(bytes)
}

/// Where `[0, size)` of `dest` falls inside a single array whose elements are
/// one-byte integers or characters: its offset in that array and the array's
/// size. A partial destination is read at its offset in the whole type.
fn byte_array_window(dest: &Rc<Datatype>, size: i32) -> Option<(i64, i64)> {
    let (mut cur, mut off) = match (dest.get_partial_base(), dest.get_partial_offset()) {
        (Some(base), Some(offset)) => (base, offset as i64),
        _ => (Rc::clone(dest), 0),
    };
    for _ in 0..16 {
        if cur.get_metatype() == type_metatype::TYPE_ARRAY {
            if let Some(element) = cur.get_array_base() {
                if element.get_size() == 1 {
                    let integer = matches!(element.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT);
                    let fits = off >= 0 && off + size as i64 <= cur.get_size() as i64;
                    return (integer && fits).then_some((off, cur.get_size() as i64));
                }
            }
        }
        match cur.get_sub_type(off) {
            Ok((Some(sub), next)) => {
                cur = sub;
                off = next;
            }
            _ => return None,
        }
    }
    None
}

/// No byte is a control character other than NUL, tab, newline and carriage
/// return, and the bytes above 0x7f form UTF-8, allowing a character cut at
/// either end.
fn reads_as_text(bytes: &[u8]) -> bool {
    let continuation = |b: u8| (0x80..0xc0).contains(&b);
    let mut i = bytes.iter().take(3).take_while(|&&b| continuation(b)).count();
    while i < bytes.len() {
        let b = bytes[i];
        let follow = match b {
            0x20..=0x7e | 0 | b'\t' | b'\n' | b'\r' => 0,
            0xc2..=0xdf => 1,
            0xe0..=0xef => 2,
            0xf0..=0xf4 => 3,
            _ => return false,
        };
        let end = (i + 1 + follow).min(bytes.len());
        if !bytes[i + 1..end].iter().all(|&c| continuation(c)) {
            return false;
        }
        i = end;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dtype::{TypeFactory, TypeFactoryImpl};

    fn factory() -> TypeFactoryImpl {
        let types = TypeFactoryImpl::new();
        types.set_default_alignment_map();
        types.set_max_basetype_size(8);
        types.set_core_type("undefined", 1, type_metatype::TYPE_UNKNOWN, false).unwrap();
        types.cache_core_types().unwrap();
        types
    }

    #[test]
    fn text_has_no_control_bytes_but_nul_and_whitespace() {
        assert!(reads_as_text(b"abc\0"));
        assert!(reads_as_text(b"a\tb\n"));
        assert!(reads_as_text(b"rld\0goo"));
        assert!(reads_as_text(b"lid\xc2\xa3"));
        assert!(!reads_as_text(b"\x03\0\0\0"));
        assert!(!reads_as_text(b"\x01\x10\0\0"));
        assert!(!reads_as_text(b"ab\x7fc"));
        assert!(reads_as_text(b"\xa3ab\xe2\x82"));
        assert!(reads_as_text(b"\xc3\xa9\xc3\xa9"));
        assert!(!reads_as_text(b"\xff\0\0\0"));
        assert!(!reads_as_text(b"\0\x80\0\0"));
        assert!(!reads_as_text(b"\xfe\xff\xff\xff"));
        assert!(!reads_as_text(b"\xc3a\0\0"));
        assert!(!reads_as_text(b"caf\xe9 ok"));
        assert!(reads_as_text(b"\x80\0\0\0"));
    }

    #[test]
    fn only_a_range_inside_one_integer_byte_array_qualifies() {
        let types = factory();
        let byte = types.get_base(1, type_metatype::TYPE_UINT).unwrap();
        let bytes8 = types.get_type_array(8, byte).unwrap();
        assert_eq!(byte_array_window(&bytes8, 4), Some((0, 8)));
        assert_eq!(byte_array_window(&bytes8, 8), Some((0, 8)));
        let bytes4 = types.get_type_array(4, types.get_base(1, type_metatype::TYPE_UINT).unwrap()).unwrap();
        assert_eq!(byte_array_window(&bytes4, 8), None);
        let inner = types.get_type_partial_struct(bytes8.clone(), 2, 4).unwrap();
        assert_eq!(byte_array_window(&inner, 4), Some((2, 8)));
        let tail = types.get_type_partial_struct(bytes8.clone(), 6, 2).unwrap();
        assert_eq!(byte_array_window(&tail, 4), None);
        let flags = types.get_type_array(8, types.get_base(1, type_metatype::TYPE_BOOL).unwrap()).unwrap();
        assert_eq!(byte_array_window(&flags, 4), None);
        let word = types.get_base(4, type_metatype::TYPE_UINT).unwrap();
        assert_eq!(byte_array_window(&word, 4), None);
    }

    fn whole(own: &[u8], at: usize, len: usize, others: &[&[u8]]) -> bool {
        let mut runs = vec![(own.to_vec(), Some(at))];
        runs.extend(others.iter().map(|b| (b.to_vec(), None)));
        stays_whole(&runs, len)
    }

    #[test]
    fn a_write_alone_stays_whole_unless_it_is_a_string() {
        let alone = |bytes: &[u8]| whole(bytes, 0, bytes.len(), &[]);
        assert!(alone(&[3, 0, 0, 0]));
        assert!(alone(&[100, 0, 0, 0]));
        assert!(alone(&[0x20, 0, 0, 0]));
        assert!(!alone(b"/\0"));
        assert!(!alone(b"ab"));
        assert!(!alone(b"ab\0\0"));
        assert!(!alone(b"ok\0\0\0\0\0\0"));
        assert!(alone(&[100, 0, 0, 0, 0, 0, 0, 0]));
        assert!(alone(&[0, 0x80, 0, 0]));
        assert!(alone(&[1, 0x10, 0, 0]));
        assert!(!alone(&[0xfe, 0xff, 0xff, 0xff]));
        assert!(!alone(&[0x40, 0x42, 0x0f, 0]));
        assert!(!alone(b"\x1b[m\0"));
        assert!(!alone(b"caf\xe9"));
        assert!(alone(&[0, 0, 0, 0]));
        assert!(alone(&[0; 8]));
        assert!(!alone(&[0xff, 0xff, 0xff, 0xff]));
        assert!(!alone(&[1, 1, 1, 1]));
        assert!(!alone(b"abc\0"));
        assert!(!alone(b"DCBA"));
        assert!(!alone(b"\xc3\xa9t\xc3\xa9"));
        assert!(!alone(b"\\\0C\0"));
        assert!(!alone(b"/.\0vd\0Hr"));
        assert!(!alone(b"\0:\\\0"));
        assert!(alone(&[0, 0x20, 0, 0]));
    }

    #[test]
    fn a_write_beside_others_splits_where_the_array_holds_a_string_or_a_fill() {
        let run = [3, 0, 0, 0, 5, 0, 0, 0];
        assert!(whole(&run, 0, 4, &[]));
        assert!(whole(&run, 4, 4, &[]));
        let run = [100, 0, 0, 0, b'a', b'b', b'c', 0];
        assert!(!whole(&run, 0, 4, &[]));
        assert!(!whole(&run, 4, 4, &[]));
        let run = *b"caf\xe9 au lait\0";
        assert!(!whole(&run, 0, 4, &[]));
        assert!(!whole(&run, 8, 5, &[]));
        let run = *b"\x1b[31mERR\0";
        assert!(!whole(&run, 0, 8, &[]));
        let run = *b"abcd\0\x03\0\0";
        assert!(!whole(&run, 4, 4, &[]));
        assert!(!whole(&[3, 0, 0, 0], 0, 4, &[b"hello\0"]));
        assert!(!whole(&[3, 0, 0, 0], 0, 4, &[b"hell"]));
        assert!(!whole(&[3, 0, 0, 0], 0, 4, &[b"hel\0"]));
        assert!(whole(&[3, 0, 0, 0], 0, 4, &[b"he\0"]));
        assert!(whole(&[3, 0, 0, 0], 0, 4, &[&[5, 0, 0, 0], &[0; 8]]));
        assert!(!whole(&[3, 0, 0, 0], 0, 4, &[&[0; 16]]));
        let spaces: Vec<u8> = [3, 0, 0, 0].into_iter().chain([0x20; 16]).collect();
        assert!(!whole(&spaces, 0, 4, &[]));
        assert!(!whole(&[0x63, 0, 0, 0], 0, 4, &[b"1\0.\0d\0o\0"]));
        assert!(whole(&[3, 0, 0, 0], 0, 4, &[b"a\0b\0"]));
    }

    #[test]
    fn only_a_constant_of_at_most_eight_bytes_is_read() {
        assert_eq!(memory_bytes(0x64, 4, false).map(|b| b[..4].to_vec()), Some(vec![0x64, 0, 0, 0]));
        assert_eq!(memory_bytes(0x6400, 4, true).map(|b| b[..4].to_vec()), Some(vec![0, 0, 0x64, 0]));
        assert_eq!(memory_bytes(u64::MAX, 8, false), Some([0xff; 8]));
        assert_eq!(memory_bytes(1, 16, false), None);
    }

    fn write(start: i64, bytes: &[u8], mine: bool) -> Write {
        let mut b = [0u8; 8];
        b[..bytes.len()].copy_from_slice(bytes);
        (start, bytes.len() as i64, Some(b), mine)
    }

    #[test]
    fn runs_are_clipped_to_the_array_and_split_on_an_overlap_or_unknown_bytes() {
        let writes = vec![write(0, &[1, 0, 0, 0], false), write(4, &[3, 0, 0, 0], true), write(8, b"abcdefg\0", false)];
        let runs = group(writes, 0, 8).unwrap();
        assert_eq!(runs, vec![(vec![1, 0, 0, 0, 3, 0, 0, 0], Some(4))]);
        assert!(stays_whole(&runs, 4));
        let runs = group(vec![write(-4, b"abcd", false), write(0, &[3, 0, 0, 0], true)], 0, 8).unwrap();
        assert_eq!(runs, vec![(vec![3, 0, 0, 0], Some(0))]);
        let runs = group(vec![write(0, &[3, 0, 0, 0], true), write(12, b"hello\0", false)], 0, 20).unwrap();
        assert_eq!(runs.len(), 2);
        assert!(!stays_whole(&runs, 4));
        assert!(group(vec![write(0, &[3, 0, 0, 0], true), write(2, &[5, 0], false)], 0, 8).is_none());
        let wide = (8, 16, None, false);
        assert!(group(vec![write(0, &[3, 0, 0, 0], true), wide], 0, 20).is_none());
        assert!(group(vec![write(0, &[3, 0, 0, 0], true), wide], 0, 8).is_some());
    }

    #[test]
    fn a_constant_address_is_an_unsigned_offset_in_its_space() {
        assert_eq!(space_byte_offset(0x8000_1000, 4, 1), 0x8000_1000);
        assert_eq!(space_byte_offset(0x8000_1000_i64.wrapping_add(-4), 4, 1), 0x8000_0ffc);
        assert_eq!(space_byte_offset(0xffff_fffc + 8, 4, 1), 4);
        assert_eq!(space_byte_offset(0x100, 4, 4), 0x400);
    }
}
