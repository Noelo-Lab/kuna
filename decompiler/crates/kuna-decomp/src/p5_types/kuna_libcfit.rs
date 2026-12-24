//! (kuna `libctypes`) A libc aggregate is not the type of a pointer the caller
//! reaches past the end of.
//!
//! `libctypes` declares `void _obstack_newchunk(obstack *, size_t)`, and
//! `TypeOpCall::getInputLocal` (typeop.cc:689) turns that declaration into a vote
//! about the Varnode the call reads. The vote is right when the Varnode points at
//! an obstack and wrong when it points at an object whose FIRST member is one:
//! `&kwset->obstack` and `kwset` are the same address, so grep's
//! `kwsincr(kwset_t, char const *, idx_t)` was declared `obstack *a0`, and every
//! other member it touches rendered as an element of an obstack array
//! (`&v1[0x1b].field_0x38` for offset 0x980 of the 88-byte struct). A
//! `pthread_mutex_t` at the head of a larger record is the same shape.
//!
//! What the caller does through the pointer says which one it is. [`overruns`]
//! walks the Varnode the call reads, through its descendants, with the walker
//! `protoorder` holds its own recovered votes to
//! (`kuna_protoorder::accesses_through`), and looks for a
//! load, a store or a derived address outside the aggregate: at a constant
//! offset at or past its end or before its start, or stepped by a constant at
//! least as large as the aggregate but not equal to it (coreutils `wc` walks
//! `&fstatus[i].st`, a `stat` 8 bytes into a 152-byte record, and reads
//! `failed` at -8). One is enough. The vote then falls back to `void *`,
//! the width-stable spelling the shipped tables give the same slot. The declared
//! type is still what the call's cast is measured against
//! (`declared_input_type_local`), so a value that settles on another type
//! prints `_obstack_newchunk((obstack *)a0,n)`, and a `void *` needs no cast.
//!
//! Only what is proven is refused. A step smaller than the aggregate keeps the
//! vote (an unknown index, a word-at-a-time struct copy, a phi between two
//! fields), so does an array of the aggregate itself (sdiff's `struct sigaction`
//! table, stepped by exactly 152), and so does a walk that runs out of budget.
//!
//! The same question guards type PROPAGATION ([`refuses`]): the type is not
//! carried onto a Varnode whose own descendants reach past the end, whichever
//! call it came from. Walking descendants rather than the whole COPY family is
//! what keeps the answer per Varnode: at `-O0` a macro local holding a copy of
//! the pointer and the pointer itself are different Varnodes.
//! Three more questions use the same walk.
//!
//! A frame address cannot point at an aggregate the frame cannot hold
//! ([`outgrows_frame`]). `select(n, (fd_set *)&mask, ...)` with an
//! `unsigned long mask[1]` 0x18 bytes below the return address hands a 128-byte
//! `fd_set` the address of an 8-byte slot. Typed `fd_set *`, that address became
//! an open range hint running 0x68 bytes past the frame's top; it merged with the
//! slot and swallowed the terminating hint, so the restructure mapped no symbol
//! there and the argument printed as an undeclared `&Stackffffffffffffffe8`.
//! Where the aggregate would run past the function's local range the vote and the
//! propagation both decline, and the slot prints as `&mask`.
//!
//! Under propagation, a pointer that walks a laid-out record in steps smaller
//! than the record must meet one member of the access's width at every step
//! ([`steps_through_members`]). An inlined zeroing loop stepping a word at a
//! time from `&act` meets `sa_flags`, four bytes wide, at 0x88, so the loop's
//! pointer is not a `sigaction *` and does not print as
//! `v29 = (sigset_t *)&v29->sa_mask`. The vote keeps the permissive rule, so the
//! record itself is still named.
//!
//! A laid-out record held by value goes only onto a value that is not a scalar
//! ([`holds_a_scalar`]). Arithmetic, a comparison, a float operation or an
//! address computed from the value, anywhere among the values its copies, phis
//! and indirect effects join, makes it one: a record is copied whole and read
//! member by member. At `-O2` coreutils `tail` passes the same frame word to
//! `poll` as an inlined `struct pollfd` and to `xstrtod` and `xstrtoumax` as
//! `sleep_interval` and `n_units`. The spacebase reference typed every value in
//! that word `pollfd`, and the record rode the phis into fourteen locals, one of
//! them tested as a condition.
//!
//! And a ctype table pointer goes only where it is read as one
//! ([`reads_the_table_pointer`]). `__ctype_b_loc()` returns an
//! `unsigned short **` that is loaded, a pointer at offset 0, and never written
//! through. At `-O2` tar's `from_header` keeps that result in a register and a
//! spill slot it also uses for the `char *` it scans and the `uintmax_t` bound
//! it compares against, so phis join them, and the type would otherwise ride the
//! phis onto both parameters and the return value. Propagation carries the type
//! only onto a value with at least one such load and no other access, among the
//! values joined to an accessor's result through copies and phis
//! ([`shares_a_ctype_result`]); a program's own `int **` is not this rule's
//! business.
//!
//! An access from inside an array member spans one element
//! ([`reaches_across_elements`] for the vote and propagation, [`refuses_piece`]
//! for the spacebase reference). e2fsck's `ext2fs_get_device_size2` hands one
//! frame buffer to `uname` and to `ext2fs_fstat`, then reads `st_mode` four
//! bytes into `sysname` and returns the eight bytes at `sysname[0x30]`; typed
//! `utsname *`, the address made that word a `char` and the return a `char`.
//!
//! The rules apply to the names `libctypes` owns
//! ([`crate::kuna_libctypes::AGGREGATE_NAMES`]) and the pointer pairs it
//! declares, and only while that option is on, so `libctypes off` is untouched.
//! The two record rules ask more: the members must be the table's own
//! ([`laid_out`]). A `struct stat` or `struct addrinfo` the image's DWARF
//! defined reads exactly as it did before the table had layouts (ssh's
//! `connect_to_helper` keeps `v3->ai_flags`). The element rule also asks about
//! a record under a name the tables gained (`utsname`, `addrinfo`), whoever
//! defined it: no prototype typed a frame address with one before.
//!
//! A pointer can be a libc record on one path and a byte buffer on another.
//! mingw's `__pformat` keeps one `void *dest` that is a `FILE *` or a `char`
//! buffer, and `fputc` types it; an unknown byte index from the record's start
//! then descended into the first member, `((char *)&dest->_ptr)[i]`
//! ([`indexes_no_member`]). Its scanf helper reads a byte through such a
//! pointer and steps it by one, `*(unsigned char *)&stream->_ptr` and
//! `(long long)&stream->_ptr + 1` ([`splits_a_pointer`]). Both keep the byte
//! access on the pointer itself, for a record the table laid out or one under a
//! name it gained. Where the call's own argument is read that way, the vote
//! declines too ([`reads_bytes_of`]), and so it does where the argument also
//! goes to another call's declared string parameter ([`named_elsewhere`]).

use std::rc::Rc;

use kuna_base::address::Address;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use kuna_base::types::int4;

/// Is a table whose records these rules hold to their use in force: the libc
/// one, or the Windows API's?
pub(crate) fn in_force(data: &Funcdata) -> bool {
    data.get_arch().libctypes || data.get_arch().sdk_types
}

/// Is `t` a record under a name `libctypes` owns, or one the Windows API table
/// laid out?
pub(crate) fn tabled(t: &Datatype) -> bool {
    t.kuna_is_sdk_record() || crate::kuna_libctypes::AGGREGATE_NAMES.contains(&t.get_name())
}

/// Does the value call `op` reads in `slot` get used outside the libc
/// aggregate `ct` points at?
pub(crate) fn overruns(data: &Funcdata, op: OpId, slot: int4, ct: &Datatype) -> bool {
    if !in_force(data) {
        return false;
    }
    let Some(vn) = data.obank().get(op).and_then(|o| o.get_in(slot)) else { return false };
    if reads_bytes_of(data, vn, ct) || named_elsewhere(data, Some(op), vn, ct) {
        return true;
    }
    let Some(size) = libc_pointee_size(ct, data.get_arch().types()) else { return false };
    outgrows_frame(data, vn, size) || reached_outside(data, vn, size) || reaches_across_elements(data, vn, ct)
}

/// Does the caller read what `vn` points at as bytes where the record `ct`
/// points at has none: a byte of the pointer member at its start, or an
/// unknown byte index into a record that holds no array? mingw's scanf core
/// reads a string through the pointer it hands `getc`; on that path the
/// pointer is a byte buffer, and the vote declines to `void *`.
fn reads_bytes_of(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    let Some(record) = ct.get_ptr_to().filter(|r| r.get_metatype() == type_metatype::TYPE_STRUCT) else {
        return false;
    };
    if !member_record(data, &record) {
        return false;
    }
    let Some((accesses, _, _)) = crate::kuna_protoorder::accesses_through(data, &[vn]) else { return false };
    let size = record.get_size() as i64;
    accesses.iter().any(|a| match a.stride.abs() {
        0 => (0..size).contains(&a.at) && pointer_split(&record, a.at, Some(a.size)),
        1 => a.size == 1 && holds_no_array(&record),
        _ => false,
    })
}

/// Does the value call `op` hands a record slot also go, through copies, to
/// another call's declared string parameter? A file BIO's control call takes
/// one `void *` that is a stream for one command, the address to write the
/// stream to for another and a file name for a third (`_fileno(ptr)`,
/// `*(FILE **)ptr = fp`, `fopen(ptr, mode)`). Two declarations disagree about
/// the pointer, and the record's vote declines, for a record that holds no
/// array (as [`reads_bytes_of`] asks of an unknown byte index). [`refuses`]
/// asks it too, with no call of its own, of a record that would reach the
/// pointer through a store into a member that holds the stream.
fn named_elsewhere(data: &Funcdata, op: Option<OpId>, vn: VarnodeId, ct: &Datatype) -> bool {
    use kuna_num::opcodes::OpCode;
    let Some(record) = ct.get_ptr_to().filter(|r| r.get_metatype() == type_metatype::TYPE_STRUCT) else {
        return false;
    };
    if !member_record(data, &record) || !holds_no_array(&record) {
        return false;
    }
    let mut root = vn;
    for _ in 0..16 {
        let def = data.vbank().get(root).and_then(|n| n.get_def()).and_then(|d| data.obank().get(d));
        match def {
            Some(d) if matches!(d.code(), OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT) => match d.get_in(0) {
                Some(up) => root = up,
                None => break,
            },
            _ => break,
        }
    }
    let mut seen: crate::kuna_fasthash::FxHashSet<VarnodeId> = Default::default();
    let mut work = vec![root];
    while let Some(v) = work.pop() {
        if !seen.insert(v) || seen.len() > 64 {
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        for r in node.descend_iter() {
            let Some(d) = data.obank().get(r) else { continue };
            match d.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => work.extend(d.get_out()),
                OpCode::CPUI_INDIRECT if d.get_in(0) == Some(v) => work.extend(d.get_out()),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND if Some(r) != op => {
                    let Some(fc) = data.get_call_specs_index(r).map(|i| data.get_call_specs(i)) else { continue };
                    let named = (1..d.num_input()).filter(|&i| d.get_in(i) == Some(v)).any(|i| {
                        fc.proto().get_param(i - 1).is_some_and(|p| {
                            p.is_type_locked()
                                && p.get_type().is_some_and(|t| {
                                    t.get_metatype() == type_metatype::TYPE_PTR
                                        && t.get_ptr_to().is_some_and(|e| e.is_char_print())
                                })
                        })
                    });
                    if named {
                        return true;
                    }
                }
                _ => {}
            }
        }
    }
    false
}

/// Does a constant-offset access through `vn` start inside an array member of
/// the record `ct` points at and span more than one of its elements? Only a
/// record the table laid out or one under a name new to the tables is asked:
/// four bytes read at `sysname[0x18]` belong to another object sharing the
/// buffer (a `struct stat64` e2fsck's `ext2fs_get_device_size2` hands
/// `ext2fs_fstat` after `uname`), and typing the address `utsname *` reads the
/// other object's `st_size` as a `char`.
fn reaches_across_elements(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    let Some(record) = asked_record(ct, data.get_arch().types()) else { return false };
    let Some((accesses, _, _)) = crate::kuna_protoorder::accesses_through(data, &[vn]) else { return false };
    across_elements(&accesses, &record)
}

/// The record `ct` points at, when the element rule asks about it.
fn asked_record(ct: &Datatype, types: Option<&dyn TypeFactory>) -> Option<Rc<Datatype>> {
    if ct.get_metatype() != type_metatype::TYPE_PTR {
        return None;
    }
    ct.get_ptr_to().filter(|record| asked(record, types))
}

/// Is `record` a libc record with members that the table laid out, or one
/// under a name the tables gained with their layouts?
fn asked(record: &Datatype, types: Option<&dyn TypeFactory>) -> bool {
    record.get_metatype() == type_metatype::TYPE_STRUCT
        && record.num_depend() > 0
        && tabled(record)
        && (types.is_some_and(|t| laid_out(record, t))
            || !crate::kuna_libctypes::NAMED_BEFORE_LAYOUTS.contains(&record.get_name()))
}

/// Should the spacebase reference leave unpieced the `size` bytes `at` into
/// the frame object `record`, a pointer to which reaches the frame? The
/// element question [`reaches_across_elements`] asks of an access, asked of a
/// frame Varnode: an 8-byte word at `sysname[0x30]` is another object's.
pub(crate) fn refuses_piece(data: &Funcdata, record: &Rc<Datatype>, at: i64, size: i64) -> bool {
    in_force(data)
        && asked(record, data.get_arch().types())
        && (spans_elements(record, at, size) || (record.kuna_is_sdk_record() && is_a_word_of_bytes(record, at, size)))
}

/// Are the `size` bytes `at` into `record` one integer written over an array of
/// bytes? A port a `sockaddr_in` takes at `sa_data` is no string, and a value
/// typed as two characters is stored as two.
fn is_a_word_of_bytes(record: &Rc<Datatype>, mut at: i64, size: i64) -> bool {
    let mut cur = Rc::clone(record);
    while matches!(cur.get_metatype(), type_metatype::TYPE_STRUCT | type_metatype::TYPE_ARRAY) {
        let Ok((Some(next), rest)) = cur.get_sub_type(at) else { return false };
        if cur.get_metatype() == type_metatype::TYPE_ARRAY && next.get_size() == 1 {
            return matches!(size, 2 | 4 | 8);
        }
        (cur, at) = (next, rest);
    }
    false
}

fn across_elements(accesses: &[crate::kuna_protoorder::Access], record: &Rc<Datatype>) -> bool {
    let size = record.get_size() as i64;
    accesses.iter().any(|a| {
        let width = a.size as i64;
        a.stride == 0 && (0..size).contains(&a.at) && a.at + width <= size && spans_elements(record, a.at, width)
    })
}

/// Do `width` bytes at `at` start past the first byte of an array member of
/// `record` and run beyond the element they start in? A copy or a compare of
/// the array from its start, an element read whole, and bytes in padding or
/// across two scalar members (diffutils' `mktime_z` copies a `tm` through its
/// `tm_isdst` and the padding after it) are no such access.
fn spans_elements(record: &Rc<Datatype>, mut at: i64, width: i64) -> bool {
    let mut cur = Rc::clone(record);
    loop {
        let array = match cur.get_metatype() {
            type_metatype::TYPE_STRUCT => false,
            type_metatype::TYPE_ARRAY => true,
            _ => return false,
        };
        if array && at == 0 {
            return false;
        }
        let Ok((Some(next), rest)) = cur.get_sub_type(at) else { return false };
        if array && rest + width > next.get_size() as i64 {
            return true;
        }
        cur = next;
        at = rest;
    }
}

/// Does a member of `record` start at `at`, other than a later element of an
/// array member? An integer read at `sysname[0x18]` is no part of the string.
pub(crate) fn starts_a_field(record: &Rc<Datatype>, mut at: i64) -> bool {
    let mut cur = Rc::clone(record);
    while cur.get_metatype() == type_metatype::TYPE_STRUCT {
        let Ok((Some(next), rest)) = cur.get_sub_type(at) else { return false };
        cur = next;
        at = rest;
    }
    at == 0
}

/// Should type propagation refuse to carry `ct` onto `vn`? The same question
/// [`overruns`] asks at a call, asked of the Varnode the type would land on.
pub(crate) fn refuses(data: &Funcdata, vn: VarnodeId, ct: &Datatype) -> bool {
    if !in_force(data) {
        return false;
    }
    if is_pointer_pair(ct) {
        return shares_a_ctype_result(data, vn) && !reads_the_table_pointer(data, vn, ct.get_size());
    }
    let types = data.get_arch().types();
    if types.is_some_and(|t| record_value(ct, t)) {
        // A record a register holds whole (`FILETIME`) is one number where its
        // bits are worked on too.
        let whole = ct.kuna_is_sdk_record() && data.vbank().get(vn).is_some_and(|v| v.get_size() == ct.get_size());
        return holds_a_scalar(data, vn, whole);
    }
    let size = libc_pointee_size(ct, types);
    let asked = asked_record(ct, types);
    if size.is_none() && asked.is_none() {
        return false;
    }
    if asked.is_some() && named_elsewhere(data, None, vn, ct) {
        return true;
    }
    if size.is_some_and(|size| outgrows_frame(data, vn, size)) {
        return true;
    }
    let Some((accesses, places, _)) = crate::kuna_protoorder::accesses_through(data, &[vn]) else { return false };
    if size.is_some_and(|size| outside(&accesses, &places, size)) {
        return true;
    }
    if asked.is_some_and(|record| across_elements(&accesses, &record)) {
        return true;
    }
    match ct.get_ptr_to() {
        Some(record) if types.is_some_and(|t| laid_out(&record, t)) => !steps_through_members(&accesses, &record),
        _ => false,
    }
}

/// Is `ct` a laid-out libc record, or an array of them, held by value?
fn record_value(ct: &Datatype, types: &dyn TypeFactory) -> bool {
    match ct.get_array_base() {
        Some(base) => record_value(&base, types),
        None => laid_out(ct, types),
    }
}

/// Does `vn`'s value, followed through copies, phis and indirect effects in both
/// directions, come from or go into arithmetic, a comparison, a float operation
/// or an address? A record is copied whole and read member by member, so such a
/// value is a scalar that shares the record's frame slot. With `bits`, an
/// operation on its bits says so too. A walk that runs out of budget proves
/// nothing.
fn holds_a_scalar(data: &Funcdata, vn: VarnodeId, bits: bool) -> bool {
    use kuna_num::opcodes::OpCode;
    let scalar = |code| scalar(code) || (bits && bitwise(code));
    let mut seen: crate::kuna_fasthash::FxHashSet<VarnodeId> = Default::default();
    let mut work = vec![vn];
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > 256 {
            return false;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        if let Some(op) = node.get_def().and_then(|d| data.obank().get(d)) {
            match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => work.extend(op.get_in(0)),
                OpCode::CPUI_MULTIEQUAL => work.extend((0..op.num_input()).filter_map(|i| op.get_in(i))),
                code if scalar(code) => return true,
                _ => {}
            }
        }
        for r in node.descend_iter() {
            let Some(op) = data.obank().get(r) else { continue };
            match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => work.extend(op.get_out()),
                OpCode::CPUI_INDIRECT if op.get_in(0) == Some(v) => work.extend(op.get_out()),
                OpCode::CPUI_LOAD | OpCode::CPUI_STORE if op.get_in(1) == Some(v) => return true,
                code if scalar(code) => return true,
                _ => {}
            }
        }
    }
    false
}

fn bitwise(code: kuna_num::opcodes::OpCode) -> bool {
    use kuna_num::opcodes::OpCode::*;
    matches!(code, CPUI_INT_XOR | CPUI_INT_AND | CPUI_INT_OR | CPUI_INT_LEFT | CPUI_INT_RIGHT | CPUI_INT_SRIGHT)
}

/// The operations no record value takes part in whole.
fn scalar(code: kuna_num::opcodes::OpCode) -> bool {
    use kuna_num::opcodes::OpCode::*;
    matches!(
        code,
        CPUI_INT_EQUAL
            | CPUI_INT_NOTEQUAL
            | CPUI_INT_LESS
            | CPUI_INT_LESSEQUAL
            | CPUI_INT_SLESS
            | CPUI_INT_SLESSEQUAL
            | CPUI_INT_ADD
            | CPUI_INT_SUB
            | CPUI_INT_CARRY
            | CPUI_INT_SCARRY
            | CPUI_INT_SBORROW
            | CPUI_INT_2COMP
            | CPUI_INT_NEGATE
            | CPUI_INT_MULT
            | CPUI_INT_DIV
            | CPUI_INT_SDIV
            | CPUI_INT_REM
            | CPUI_INT_SREM
            | CPUI_BOOL_NEGATE
            | CPUI_BOOL_AND
            | CPUI_BOOL_OR
            | CPUI_BOOL_XOR
            | CPUI_CBRANCH
            | CPUI_FLOAT_EQUAL
            | CPUI_FLOAT_NOTEQUAL
            | CPUI_FLOAT_LESS
            | CPUI_FLOAT_LESSEQUAL
            | CPUI_FLOAT_NAN
            | CPUI_FLOAT_ADD
            | CPUI_FLOAT_SUB
            | CPUI_FLOAT_MULT
            | CPUI_FLOAT_DIV
            | CPUI_FLOAT_NEG
            | CPUI_FLOAT_ABS
            | CPUI_FLOAT_SQRT
            | CPUI_FLOAT_INT2FLOAT
            | CPUI_FLOAT_FLOAT2FLOAT
            | CPUI_FLOAT_TRUNC
            | CPUI_FLOAT_CEIL
            | CPUI_FLOAT_FLOOR
            | CPUI_FLOAT_ROUND
    )
}

/// Is `vn` a constant frame address the `size`-byte aggregate would run past
/// the function's local range from? The range is the one the restructure maps
/// locals in: the local scope's, less the parameters'. An extent wholly inside
/// the parameters' range is a record the caller passed by value (utmpdump's
/// `newtoold(struct utmp src)`), and fits.
fn outgrows_frame(data: &Funcdata, vn: VarnodeId, size: i64) -> bool {
    let Some(frame) = crate::p6_variables::kuna_stackranges::frame_address(data, vn) else { return false };
    if !frame.terms.is_empty() || frame.first != frame.last || size <= 0 {
        return false;
    }
    let Some(local) = data.get_scope_local() else { return false };
    let space = local.get_space_id();
    let params = crate::p6_variables::funcdata_spacebase::local_param_range(data, space);
    outside_the_frame(space, frame.offset as u64, size, &local.range_tree_clone(), &params)
}

/// Does `size` bytes at `start` leave both the locals (`local` less `params`)
/// and the parameters? `RangeList::in_range` compares the last byte without
/// carrying, so an extent that wraps past the top of the space is ruled out
/// first, and one that crosses from the locals into the parameters fits neither.
fn outside_the_frame(
    space: &Rc<kuna_base::space::AddrSpace>,
    start: u64,
    size: i64,
    local: &kuna_base::address::RangeList,
    params: &kuna_base::address::RangeList,
) -> bool {
    let Ok(width) = int4::try_from(size) else { return true };
    let mask = kuna_base::address::calc_mask(space.get_addr_size() as i32);
    let start = start & mask;
    if start.checked_add(size as u64 - 1).is_none_or(|last| last > mask) {
        return true;
    }
    let at = Address::new(Rc::clone(space), start);
    if params.in_range(&at, width) {
        return false;
    }
    let mut locals = local.clone();
    for r in params.iter() {
        locals.remove_range(Rc::clone(r.get_space()), r.get_first(), r.get_last());
    }
    !locals.in_range(&at, width)
}

/// Does every access through `vn` that steps by less than `record` meet one
/// member of its own width at each step from where it starts?
fn steps_through_members(accesses: &[crate::kuna_protoorder::Access], record: &Rc<Datatype>) -> bool {
    let size = record.get_size() as i64;
    accesses.iter().all(|a| {
        let step = a.stride.abs();
        if step == 0 || step >= size {
            return true;
        }
        let mut at = a.at.rem_euclid(size);
        while (0..size).contains(&at) && at + a.size as i64 <= size {
            if member_width_at(record, at) != Some(a.size as i64) {
                return false;
            }
            at += a.stride;
        }
        true
    })
}

/// The width of the innermost member that starts exactly at `at`, or `None`
/// when `at` is inside a member or a hole.
pub(crate) fn member_width_at(record: &Rc<Datatype>, mut at: i64) -> Option<i64> {
    let mut cur = Rc::clone(record);
    loop {
        let meta = cur.get_metatype();
        if meta != type_metatype::TYPE_STRUCT && meta != type_metatype::TYPE_ARRAY {
            return (at == 0).then_some(cur.get_size() as i64);
        }
        let (next, rest) = cur.get_sub_type(at).ok()?;
        cur = next?;
        at = rest;
    }
}

/// Is `t` a record whose members `libctypes glibc` or the Windows API table
/// installed? A record of the same name that the image's DWARF or the program
/// defined is not: the rules that ask this leave such a record as it was.
pub(crate) fn laid_out(t: &Datatype, types: &dyn TypeFactory) -> bool {
    t.get_metatype() == type_metatype::TYPE_STRUCT
        && t.num_depend() > 0
        && (t.kuna_is_sdk_record()
            || (crate::kuna_libctypes::AGGREGATE_NAMES.contains(&t.get_name()) && types.kuna_libc_layout(t.get_name())))
}

/// Is a read of `size` bytes `at` bytes into `record`, a record the table laid
/// out, the low bytes of an integer member: a test of its flags? `join`'s
/// `get_line` inlines `ferror_unlocked`, one byte of `FILE`'s `_flags`, and
/// prints `*(unsigned char *)&a0->_flags & 0x20`; the fieldless `FILE` of
/// `opaque` split no member, so the vote for `FILE *` held there too.
pub(crate) fn tests_a_member(data: &Funcdata, record: &Rc<Datatype>, mut at: i64, size: int4) -> bool {
    let Some(types) = data.get_arch().types().filter(|_| in_force(data)) else { return false };
    if !laid_out(record, types) {
        return false;
    }
    let mut cur = Rc::clone(record);
    while cur.get_metatype() == type_metatype::TYPE_STRUCT {
        let Ok((Some(next), rest)) = cur.get_sub_type(at) else { return false };
        cur = next;
        at = rest;
    }
    at == 0
        && matches!(cur.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT)
        && (size as i64) < cur.get_size() as i64
}

/// Is `record` a libc record held to its members here: one the table laid
/// out, or one under a name the tables gained with their layouts, whoever
/// defined it (`_iobuf`, an image's own Microsoft `FILE`)? Not a Windows API
/// record.
fn member_record(data: &Funcdata, record: &Datatype) -> bool {
    in_force(data) && !record.kuna_is_sdk_record() && asked(record, data.get_arch().types())
}

/// Is an unknown index into `record` no member access, because the record
/// holds no array at all? Its members are read at constant offsets, so such an
/// index addresses something else the pointer holds, and the pointer
/// arithmetic is left as it is rather than descending into the member at the
/// constant part of the offset. A record with an array keeps the upstream
/// snap to it (`&entry->d_name[len - 5]`).
pub(crate) fn indexes_no_member(data: &Funcdata, record: &Rc<Datatype>) -> bool {
    member_record(data, record) && holds_no_array(record)
}

/// Does no member of `record`, at any depth, have an array type?
fn holds_no_array(record: &Datatype) -> bool {
    (0..record.num_depend()).all(|i| {
        record.get_field(i as int4).is_none_or(|f| match f.field_type.get_metatype() {
            type_metatype::TYPE_ARRAY => false,
            type_metatype::TYPE_STRUCT => holds_no_array(&f.field_type),
            _ => true,
        })
    })
}

/// Is `at` bytes into `record` inside a pointer member rather than at its
/// start, or, for an access `width` bytes wide at its start, fewer than four
/// of its bytes? A byte of a pointer is no member's value.
pub(crate) fn splits_a_pointer(data: &Funcdata, record: &Rc<Datatype>, at: i64, width: Option<int4>) -> bool {
    member_record(data, record) && pointer_split(record, at, width)
}

fn pointer_split(record: &Rc<Datatype>, mut at: i64, width: Option<int4>) -> bool {
    let mut cur = Rc::clone(record);
    while cur.get_metatype() == type_metatype::TYPE_STRUCT {
        let Ok((Some(next), rest)) = cur.get_sub_type(at) else { return false };
        cur = next;
        at = rest;
    }
    cur.get_metatype() == type_metatype::TYPE_PTR
        && (at != 0 || width.is_some_and(|w| w < 4 && w < cur.get_size()))
}

/// Is `t` a libc record `libctypes` names but gives no members (an incomplete type)?
pub(crate) fn incomplete(t: &Datatype) -> bool {
    t.get_metatype() == type_metatype::TYPE_STRUCT
        && t.num_depend() == 0
        && crate::kuna_libctypes::AGGREGATE_NAMES.contains(&t.get_name())
}

/// The ctype accessors' `unsigned short **` and `int **`.
fn is_pointer_pair(ct: &Datatype) -> bool {
    let Some(inner) = ct.get_ptr_to().filter(|p| p.get_metatype() == type_metatype::TYPE_PTR) else {
        return false;
    };
    inner.get_ptr_to().is_some_and(|e| {
        matches!(
            (e.get_metatype(), e.get_size()),
            (type_metatype::TYPE_UINT, 2) | (type_metatype::TYPE_INT, 4)
        )
    })
}

/// The accessors `libctypes` declares to return a ctype table pointer.
const CTYPE_ACCESSORS: [&str; 3] = ["__ctype_b_loc", "__ctype_tolower_loc", "__ctype_toupper_loc"];

/// Is `vn` joined to a ctype accessor's result through copies, casts, phis and
/// indirect effects, the only edges a pointer type crosses unchanged? A program's
/// own `int **` never is.
fn shares_a_ctype_result(data: &Funcdata, vn: VarnodeId) -> bool {
    use kuna_num::opcodes::OpCode;
    let mut seen: crate::kuna_fasthash::FxHashSet<VarnodeId> = Default::default();
    let mut work = vec![vn];
    while let Some(v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        if seen.len() > 256 {
            return false;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        if let Some(def) = node.get_def().and_then(|d| data.obank().get(d).map(|o| (d, o))) {
            let (id, op) = def;
            match op.code() {
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    let name = data.get_call_specs_index(id).map(|i| data.get_call_specs(i).get_name());
                    if name.is_some_and(|n| CTYPE_ACCESSORS.contains(&n)) {
                        return true;
                    }
                }
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => work.extend(op.get_in(0)),
                OpCode::CPUI_MULTIEQUAL => work.extend((0..op.num_input()).filter_map(|i| op.get_in(i))),
                _ => {}
            }
        }
        for r in node.descend_iter() {
            let Some(op) = data.obank().get(r) else { continue };
            let joins = match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => true,
                OpCode::CPUI_INDIRECT => op.get_in(0) == Some(v),
                _ => false,
            };
            if joins {
                work.extend(op.get_out());
            }
        }
    }
    false
}

/// Is `vn` loaded through, a pointer's width at offset 0, and only that? A walk
/// that runs out of budget proves nothing either way.
fn reads_the_table_pointer(data: &Funcdata, vn: VarnodeId, width: int4) -> bool {
    let Some((accesses, _, _)) = crate::kuna_protoorder::accesses_through(data, &[vn]) else { return true };
    !accesses.is_empty() && accesses.iter().all(|a| !a.store && a.size == width && a.at == 0 && a.stride == 0)
}

/// The `void *` the vote falls back to, as wide as the declared pointer.
pub(crate) fn width_stable_vote(data: &Funcdata, ct: &Datatype) -> Option<Rc<Datatype>> {
    let tlst = data.get_arch().types()?;
    let void = tlst.get_type_void().ok()?;
    let ws = ct.get_word_size().unwrap_or(1);
    tlst.get_type_pointer(ct.get_size(), void, ws).ok()
}

/// The width of the libc record `ct` points at, when a pointer to it is
/// measured: the table's own shell or layout, or a record the image's DWARF or
/// the program defined under a name the tables carried before they had layouts
/// ([`crate::kuna_libctypes::NAMED_BEFORE_LAYOUTS`]). ssh's own
/// `struct addrinfo`, allocated with a `sockaddr_un` behind it, keeps
/// `v3->ai_flags`.
fn libc_pointee_size(ct: &Datatype, types: Option<&dyn TypeFactory>) -> Option<i64> {
    if ct.get_metatype() != type_metatype::TYPE_PTR {
        return None;
    }
    let pointee = ct.get_ptr_to()?;
    if pointee.get_metatype() != type_metatype::TYPE_STRUCT || !tabled(&pointee) {
        return None;
    }
    let tables = incomplete(&pointee)
        || types.is_some_and(|t| laid_out(&pointee, t))
        || crate::kuna_libctypes::NAMED_BEFORE_LAYOUTS.contains(&pointee.get_name());
    if !tables {
        return None;
    }
    Some(pointee.get_size() as i64).filter(|&s| s > 0)
}

fn reached_outside(data: &Funcdata, vn: VarnodeId, size: i64) -> bool {
    let Some((accesses, places, _)) = crate::kuna_protoorder::accesses_through(data, &[vn]) else {
        return false;
    };
    outside(&accesses, &places, size)
}

fn outside(accesses: &[crate::kuna_protoorder::Access], places: &[(i64, i64)], size: i64) -> bool {
    places.iter().any(|&(at, stride)| !fits(at, stride, 1, size))
        || accesses.iter().any(|a| !fits(a.at, a.stride, a.size as i64, size))
}

/// Can `width` bytes at `at` (plus any multiple of `stride`) lie inside an
/// object of `size` bytes, or inside one element of an array of them? A derived
/// address is measured as one byte, so a pointer one past the end (`&v1[1]`
/// handed to `pthread_cond_init`) is outside. A step smaller than the aggregate
/// proves nothing: it is an unknown index (one byte), a copy loop walking the
/// object a word at a time, or a phi choosing between two of its fields. An
/// array of the aggregate is stepped by exactly its size; any other step at least
/// that large is a record the aggregate sits inside (libselinux indexes 120-byte
/// records holding a 40-byte mutex at +0x38).
fn fits(at: i64, stride: i64, width: i64, size: i64) -> bool {
    match stride.unsigned_abs() {
        0 => at >= 0 && at.checked_add(width).is_some_and(|end| end <= size),
        s if s < size as u64 => true,
        s if s == size as u64 => at.rem_euclid(size) + width <= size,
        _ => false,
    }
}

#[cfg(test)]
mod tests;
