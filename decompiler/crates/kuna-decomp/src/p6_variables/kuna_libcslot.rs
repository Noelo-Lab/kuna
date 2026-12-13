//! (kuna `libctypes`) A frame slot keeps a libc record only when nothing else
//! in the slot contradicts it.
//!
//! `RangeHint::reconcile` (varmap.cc:62) lets two hints share bytes when the
//! smaller lands on a component of its own width, and lets a struct take any
//! integer inside it as a partial view. A fieldless shell has no components,
//! and before `libctypes glibc` gave the table's records their members a shell
//! never took a slot: the slot was laid out from the other hints alone. A
//! record the table lays out has a component at almost every word, so a
//! compiler that reuses one slot for two objects of disjoint lifetimes hands it
//! to the record. An array of `char *` then prints as `st_ino` subscripts
//! (man2html `scan_request`), a `struct stat` that `ifstat` fills reads
//! `st_mode` as `v103.sa_mask.__val[2]` (dd `main`), and a `double` beside an
//! inlined `pollfd` becomes the record (tail). The new prototype slots
//! (`uname`'s `struct utsname *`) do the same to a record the image's DWARF
//! defined: kmod's `do_modinfo` hands one buffer to `uname` and to `stat`, and
//! e2fsck's `ext2fs_get_device_size2` read `st_size` as `name.sysname[0x30]`.
//!
//! [`release_shared`] asks once per restructure, before the hints at one offset
//! settle on a type, and never picks between two readings. A hint of a record
//! the table laid out ([`crate::kuna_libcfit::laid_out`]), or of any libc
//! record under a name new to the tables
//! ([`crate::kuna_libctypes::NAMED_BEFORE_LAYOUTS`]), is released when a hint
//! overlapping it does not sit on its members ([`fits_by`]), or a call takes an
//! address inside it as something no member there is ([`claims`]: the declared
//! parameter's pointee, the struct the callee's own decompile states, or the
//! record a `void *` takes a pair of,
//! [`crate::kuna_libctypes::RECORD_PAIR_PARAMS`], even one no type of the image
//! names, dpkg's `timeval` for `utimes`): another struct, unless each of a
//! program struct's members sits on the record's ([`takes`]), or a declared
//! scalar where no member of that kind and width starts (`pipe`'s `int *`).
//! A record is also released when a call takes an address inside it as
//! something that is not the record, a parameter nothing types
//! ([`Claim::Untyped`]), a declared `void *` or byte pointer ([`Claim::Bytes`],
//! `write`), or a struct of the program's, off its string and struct members
//! ([`opens_a_member`]), and one of the function's own writes reaches that call without
//! passing a call that takes the record by its name ([`reached`]): tar's
//! `set_stat` builds a `timespec` pair for gnulib's `fdutimensat` in the slot
//! `fstat` fills, while gnulib's `mktime_z` copies a `tm` that `mktime` takes
//! before `save_abbr` does. A slot one pass released stays released in the passes after it.
//! A record of an older name that the image's DWARF or the program
//! defined held its slots before the layouts and keeps them, so what shares one
//! with it is released and the upstream merge settles the slot as before
//! (tail's `struct stat` that `poll` also takes, bash's `timeval` that
//! `getrusage` fills). A released hint, and every such record hint overlapping
//! it, takes what its slot had before the layouts ([`release`]): a name the
//! tables carried takes back the fieldless shell they declared under it, which
//! merges, types the frame words inside it and prints as before (gzip keeps
//! `sigset_t v51`, pathchk `stat buf`), and a name they gained, `void *` in the
//! prototype then, leaves an untyped address. No record is picked over the
//! other.
//!
//! A hint sits on a record's members when it starts where a member starts. A
//! pointer must land on a pointer member of its width, a float on a float, and
//! a struct on a struct member of its width, whatever the two spellings (the
//! table's `sigset_t` is DWARF's `__sigset_t`). An integer may start on any
//! member but a pointer, because it is the shape of a copy or a zeroing store
//! that spans several, and on a later element of an array only within that
//! element. Inside a scalar member only a byte test fits, typed or not. Four
//! bytes read at `sysname[0x18]` are no part of a string, the high half of
//! `st_ino` is no part of a `stat` (e2fsck's inode in its slot), and an `int`
//! read at `gr_name` is no `char *`.

use std::rc::Rc;

use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::kuna_libcfit::{laid_out, starts_a_field};
use crate::varmap::{RangeHint, RangeType};
use kuna_base::types::int4;

/// `None` when neither hint is a laid-out libc record or both are the same one;
/// otherwise whether the two can share their bytes.
#[cfg(test)]
pub(crate) fn fits(
    a: &Rc<Datatype>,
    a_start: i64,
    b: &Rc<Datatype>,
    b_start: i64,
    types: &dyn TypeFactory,
) -> Option<bool> {
    fits_by(a, a_start, b, b_start, &|t| record(t, types))
}

/// Whether two hints can share their bytes, asking only about the records
/// `asked` names: `None` when neither is one or both are the same record.
fn fits_by(
    a: &Rc<Datatype>,
    a_start: i64,
    b: &Rc<Datatype>,
    b_start: i64,
    asked: &dyn Fn(&Rc<Datatype>) -> Option<Rc<Datatype>>,
) -> Option<bool> {
    match (asked(a), asked(b)) {
        (None, None) => None,
        (Some(x), Some(y)) if x.get_name() == y.get_name() => None,
        (Some(r), _) if a_start <= b_start => Some(holds(a, &r, b_start - a_start, b)),
        (Some(r), None) => Some(holds(a, &r, b_start - a_start, b)),
        (_, Some(r)) => Some(holds(b, &r, a_start - b_start, a)),
    }
}

/// Where an op sits: its basic block's index, and its order among that
/// block's ops.
pub(crate) type At = (u32, u32);

/// What the calls and the function's own ops say about the frame, gathered
/// once per layout for [`release_shared`]. Offsets are signed frame offsets.
#[derive(Default)]
pub(crate) struct Evidence {
    /// A call takes the address as a pointer to this struct or declared
    /// scalar ([`Claim::As`]): (offset, pointee, whether the parameter came
    /// with the layouts, the call).
    pub claims: Vec<(i64, Rc<Datatype>, bool, At)>,
    /// A call hands the address to a parameter nothing types, or to a declared
    /// `void *` or byte pointer: (offset, the call, declared).
    pub handoffs: Vec<(i64, At, bool)>,
    /// A call takes the address as a pair of records no type of the image
    /// names ([`Claim::Pair`]).
    pub pairs: Vec<i64>,
    /// One of the function's own ops writes the bytes `[lo, hi)`: (lo, hi, op).
    pub writes: Vec<(i64, i64, At)>,
    /// Each basic block's predecessors, by index; gathered only when a
    /// hand-off and a write may meet.
    pub pred: Vec<Vec<u32>>,
}

/// Release every libc record hint whose slot is shared. A record the table
/// laid out, any libc record under a name new to the tables, and a record of an
/// older name that only a parameter the tables gained with their layouts hands
/// the slot (`select`'s `timeval *`), is released when a hint overlapping it
/// does not sit on its members, a call takes an address inside it as
/// something no member there is (`seen.claims`), or as a pair of records no
/// type of the image names (`seen.pairs`), or an address inside it is handed
/// over as something that is not the record and one of the function's own
/// writes reaches that call without passing a call that takes the record by
/// its name (`seen.handoffs`, `seen.writes`). Every such record overlapping a
/// released one goes too, so neither is picked over the other. A record the
/// image's DWARF or the program defined under an older name held its slots
/// before the layouts and keeps them. A type-locked hint is never touched.
///
/// `released` lists the slots earlier passes gave back, (signed offset, record
/// name), and gains this pass's: once mapped, the bytes of another object read
/// as pieces of the record and stop saying so, and the slot would go back and
/// forth between the record and what it had before (e2fsck's
/// `ext2fs_add_journal_inode3`).
pub(crate) fn release_shared(
    hints: &mut [RangeHint],
    seen: &Evidence,
    released_before: &mut Vec<(i64, String)>,
    unknown: &Rc<Datatype>,
    types: &dyn TypeFactory,
) {
    let claims = &seen.claims;
    // The records whose every byte is asked about: the table's, and any under
    // a name the tables gained with their layouts, which no slot held before.
    let asked = |t: &Rc<Datatype>| named_record(t).filter(|r| laid_out(r, types) || new_to_the_tables(r));
    // A record of an older name that reaches its slot only through such a
    // parameter held no slot there before either, and goes back to untyped.
    let gained = |h: &RangeHint, r: &Datatype| {
        let mut here = claims.iter().filter(|(at, p, _, _)| *at == h.sstart && p.get_name() == r.get_name()).peekable();
        here.peek().is_some() && here.all(|(_, _, g, _)| *g)
    };
    let asked_here = |h: &RangeHint| -> Option<(Rc<Datatype>, bool)> {
        if h.range_type == RangeType::Endpoint || h.is_type_lock() {
            return None;
        }
        let r = named_record(&h.type_)?;
        let untyped = new_to_the_tables(&r) || gained(h, &r);
        (untyped || laid_out(&r, types)).then_some((r, untyped))
    };
    let held: Vec<Option<(Rc<Datatype>, bool)>> = hints.iter().map(asked_here).collect();
    let mut released: Vec<usize> = Vec::new();
    for (i, h) in hints.iter().enumerate() {
        let Some((rec, _)) = &held[i] else { continue };
        let (lo, hi) = extent(h);
        let mine = |t: &Rc<Datatype>| if Rc::ptr_eq(t, &h.type_) { Some(Rc::clone(rec)) } else { asked(t) };
        let misfit = || {
            hints.iter().enumerate().any(|(j, o)| {
                j != i
                    && o.range_type != RangeType::Endpoint
                    && overlaps(extent(o), (lo, hi))
                    && fits_by(&h.type_, h.sstart, &o.type_, o.sstart, &mine) == Some(false)
            })
        };
        // A claim of the record's own name is the record's (two of them
        // overlapping is the upstream merge's business, as in `fits_by`).
        let inside = |at: i64| lo <= at && at < hi;
        let claimed = || {
            seen.pairs.iter().any(|&at| inside(at))
                || claims.iter().any(|(at, pointee, _, _)| {
                    pointee.get_name() != rec.get_name() && inside(*at) && !takes(&h.type_, rec, *at - lo, pointee)
                })
        };
        // An address inside the record handed over as something that is not
        // the record, where one of the function's own writes reaches the call
        // without passing a call that takes the record by its name, is an
        // object the program builds there for that callee: tar's `set_stat`
        // builds the `timespec` pair for gnulib's `fdutimensat` in the slot
        // `fstat` fills. The hand-off is a parameter nothing types, a
        // declared `void *` or byte pointer (`write`), or a struct of the
        // program's (a helper reading two words). A write that only reaches
        // it through `mktime(&tm)` built the record (gnulib's `mktime_z`
        // hands the same `tm` to `save_abbr`), and a `memset` before the
        // writes clears it. A hand-off on a string or struct member is that
        // member: a byte pointer where one starts or inside a string, any
        // other past the record's first byte (bash's `time_command` hands
        // `difftimeval` the `ru_stime` of an `rusage` it zeroes).
        let built = || {
            let writes: Vec<At> =
                seen.writes.iter().filter(|&&(a, b, _)| overlaps((a, b), (lo, hi))).map(|w| w.2).collect();
            if writes.is_empty() {
                return false;
            }
            let stops: Vec<At> =
                claims.iter().filter(|(at, p, _, _)| inside(*at) && p.get_name() == rec.get_name()).map(|c| c.3).collect();
            let size = rec.get_size().max(1) as i64;
            let member = |at: i64, bytes: bool| {
                (bytes || (at - lo).rem_euclid(size) != 0) && opens_a_member(&h.type_, rec, at - lo)
            };
            let program = |p: &Datatype| {
                p.get_metatype() == type_metatype::TYPE_STRUCT && !is_libc_name(p) && p.get_name() != rec.get_name()
            };
            let mut handoffs = seen
                .handoffs
                .iter()
                .filter(|&&(at, _, bytes)| inside(at) && !member(at, bytes))
                .map(|x| x.1)
                .chain(claims.iter().filter(|(at, p, _, _)| inside(*at) && program(p) && !member(*at, false)).map(|c| c.3));
            handoffs.any(|to| reached(&seen.pred, to, &writes, &stops))
        };
        let before = || released_before.iter().any(|(at, name)| *at == h.sstart && name == rec.get_name());
        if before() || misfit() || claimed() || built() {
            released.push(i);
        }
    }
    if released.is_empty() {
        return;
    }
    let ranges: Vec<(i64, i64)> = released.iter().map(|&i| extent(&hints[i])).collect();
    for (h, held) in hints.iter_mut().zip(held) {
        if let Some((rec, untyped)) = held {
            if ranges.iter().any(|&r| overlaps(extent(h), r)) {
                let key = (h.sstart, rec.get_name().to_string());
                if !released_before.contains(&key) {
                    released_before.push(key);
                }
                release(h, &rec, untyped, unknown, types);
            }
        }
    }
}

/// The bytes `[lo, hi)` a hint covers.
fn extent(h: &RangeHint) -> (i64, i64) {
    (h.sstart, h.sstart.saturating_add(h.size.max(1) as i64))
}

fn overlaps(a: (i64, i64), b: (i64, i64)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Is `t` a record with members under a name `libctypes` owns, or an array of
/// one, wherever its members came from?
fn named_record(t: &Rc<Datatype>) -> Option<Rc<Datatype>> {
    let r = if t.get_metatype() == type_metatype::TYPE_ARRAY { t.get_array_base()? } else { Rc::clone(t) };
    (r.get_metatype() == type_metatype::TYPE_STRUCT && r.num_depend() > 0 && is_libc_name(&r)).then_some(r)
}

fn is_libc_name(t: &Datatype) -> bool {
    crate::kuna_libctypes::AGGREGATE_NAMES.contains(&t.get_name())
}

fn new_to_the_tables(t: &Datatype) -> bool {
    !crate::kuna_libctypes::NAMED_BEFORE_LAYOUTS.contains(&t.get_name())
}

/// Give a released hint of the record `rec` what its slot had before the
/// layouts. A record of a name the tables carried, handed over where they
/// declared it then, was a fieldless shell of the record's width, and the hint
/// takes such a shell again ([`TypeFactory::kuna_record_shell`]), which merges,
/// types the frame words inside it and prints as the shell did. Any other
/// (`untyped`) was `void *` in the prototype, so the address an open hint
/// stands for is untyped and leaves the unknown byte, and a fixed hint keeps
/// its width as unknown bytes.
fn release(h: &mut RangeHint, rec: &Rc<Datatype>, untyped: bool, unknown: &Rc<Datatype>, types: &dyn TypeFactory) {
    if !untyped {
        if let Some(shell) = types.kuna_record_shell(rec) {
            let count = h.type_.get_size() / rec.get_size().max(1);
            let held = if h.type_.get_metatype() == type_metatype::TYPE_ARRAY {
                types.get_type_array(count, shell).ok()
            } else {
                Some(shell)
            };
            if let Some(t) = held {
                h.type_ = t;
                return;
            }
        }
    } else if h.range_type == RangeType::Open {
        h.type_ = Rc::clone(unknown);
        h.size = unknown.get_size();
        return;
    }
    let width = h.type_.get_size();
    let word = (width <= 8).then(|| types.get_base(width, type_metatype::TYPE_UNKNOWN).ok()).flatten();
    if let Some(t) = word.or_else(|| types.get_type_array(width, Rc::clone(unknown)).ok()) {
        h.type_ = t;
    }
}

/// Is `cur` a pointer to the shell a released slot took ([`release`]) and
/// `req` a pointer to the record of that name? C spells both `struct X *`, so
/// the address needs no cast: `lstat(arg,&buf)` as before the layouts.
pub(crate) fn passes_as_its_record(req: &Datatype, cur: &Datatype) -> bool {
    let (Some(r), Some(c)) = (req.get_ptr_to(), cur.get_ptr_to()) else { return false };
    let (r, c) = (bare(r), bare(c));
    c.kuna_is_record_shell()
        && r.get_metatype() == type_metatype::TYPE_STRUCT
        && r.get_name() == c.get_name()
        && r.get_size() == c.get_size()
}

/// What a call takes a frame address as.
pub(crate) enum Claim {
    /// A pointer to this struct or declared scalar, and whether the declared
    /// parameter came with the layouts ([`claimed_pointee`]).
    As(Rc<Datatype>, bool),
    /// A parameter nothing types: not declared, and the callee's own decompile
    /// states no pointer to a struct there.
    Untyped,
    /// A declared `void *` or byte pointer (`write`, `memcpy`), which takes
    /// whatever bytes it is handed.
    Bytes,
    /// A `void *` that takes a pair of records
    /// ([`crate::kuna_libctypes::RECORD_PAIR_PARAMS`]) whose record no type of
    /// the image names. No record laid out there holds one as a member, so
    /// the pair is another object wherever it lands.
    Pair,
}

/// What the calls `base`, a frame address, is handed to take it as, and the
/// call: a declared parameter's pointee, or the struct the callee's own
/// decompile states (`protoorder`). Copies and casts of the address are
/// followed.
pub(crate) fn claims(data: &Funcdata, base: VarnodeId) -> Vec<(Claim, OpId)> {
    use kuna_num::opcodes::OpCode;
    let mut out = Vec::new();
    let mut seen: crate::kuna_fasthash::FxHashSet<VarnodeId> = Default::default();
    let mut work = vec![base];
    while let Some(v) = work.pop() {
        if seen.len() > 32 || !seen.insert(v) {
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        for r in node.descend_iter() {
            let Some(op) = data.obank().get(r) else { continue };
            match op.code() {
                OpCode::CPUI_COPY | OpCode::CPUI_CAST => work.extend(op.get_out()),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    for slot in 1..op.num_input() {
                        if op.get_in(slot) == Some(v) {
                            out.extend(claimed_pointee(data, r, slot).map(|c| (c, r)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// The cast a call argument needs where the callee's own decompile states a
/// pointer to a libc record the tables named only once they had layouts
/// (`stat64`, `utsname`, ...) and the argument points at another type. The
/// callee stated `void *` there before, which any object pointer converts to;
/// a pointer to another type does not convert to the record's in C (e2fsck
/// `ext2fs_get_device_size2` hands `ext2fs_fstat` the buffer `uname` filled).
pub(crate) fn stated_record_cast(data: &Funcdata, op: OpId, slot: int4, cur: &Datatype) -> Option<Rc<Datatype>> {
    if !data.get_arch().libctypes || slot < 1 || cur.get_metatype() != type_metatype::TYPE_PTR {
        return None;
    }
    let fc = data.get_call_specs(data.get_call_specs_index(op)?);
    if fc.proto().get_param(slot - 1).is_some_and(|p| p.is_type_locked()) {
        return None;
    }
    let stated = crate::kuna_protoorder::stated_type_at(data, op, slot)?;
    let want = bare(stated.get_ptr_to()?);
    if want.get_metatype() != type_metatype::TYPE_STRUCT || !is_libc_name(&want) || !new_to_the_tables(&want) {
        return None;
    }
    let have = bare(cur.get_ptr_to()?);
    let same = Rc::ptr_eq(&want, &have) || want.type_order(&have).is_ok_and(|o| o == 0);
    (!same && have.get_metatype() != type_metatype::TYPE_VOID).then_some(stated)
}

fn bare(mut t: Rc<Datatype>) -> Rc<Datatype> {
    while let Some(d) = t.get_typedef().map(Rc::clone) {
        t = d;
    }
    t
}

/// The struct, or the declared scalar, the call `op` takes its argument
/// `slot` as a pointer to, and whether the declared parameter is one the
/// tables gained with their layouts
/// ([`crate::kuna_libctypes::OLDER_RECORDS_GAINED_WITH_LAYOUTS`]). A `void *`
/// that takes a pair of records claims their record
/// ([`crate::kuna_libctypes::RECORD_PAIR_PARAMS`]), or [`Claim::Pair`] when
/// no type of the image has that record's name. A parameter neither declared
/// nor stated as a pointer to a struct is [`Claim::Untyped`], and a declared
/// `void *` or byte pointer is [`Claim::Bytes`].
fn claimed_pointee(data: &Funcdata, op: OpId, slot: int4) -> Option<Claim> {
    let fc = data.get_call_specs(data.get_call_specs_index(op)?);
    let declared = fc.proto().get_param(slot - 1).filter(|p| p.is_type_locked()).and_then(|p| p.get_type().map(Rc::clone));
    let gained = declared.is_some()
        && crate::kuna_libctypes::OLDER_RECORDS_GAINED_WITH_LAYOUTS
            .iter()
            .any(|&(name, at)| name == fc.get_name() && at as int4 == slot - 1);
    let locked = declared.is_some();
    let pair = crate::kuna_libctypes::RECORD_PAIR_PARAMS
        .iter()
        .find(|&&(name, at, _)| name == fc.get_name() && at as int4 == slot - 1);
    if let Some(&(_, _, record)) = pair {
        return match data.get_arch().types()?.find_by_name(record).ok().flatten() {
            Some(rec) => {
                (rec.get_metatype() == type_metatype::TYPE_STRUCT && rec.get_size() > 0).then_some(Claim::As(rec, false))
            }
            None => Some(Claim::Pair),
        };
    }
    let untyped = (!locked).then_some(Claim::Untyped);
    let Some(ct) = declared.or_else(|| crate::kuna_protoorder::stated_type_at(data, op, slot)) else { return untyped };
    let Some(pointee) = ct.get_ptr_to().filter(|_| ct.get_metatype() == type_metatype::TYPE_PTR).map(bare) else {
        return untyped;
    };
    match pointee.get_metatype() {
        type_metatype::TYPE_STRUCT => (pointee.get_size() > 0).then_some(Claim::As(pointee, gained)),
        // A declared pointer to a scalar wider than a byte (`pipe`'s `int *`)
        // says what the object there is; a byte pointer views any object.
        type_metatype::TYPE_INT
        | type_metatype::TYPE_UINT
        | type_metatype::TYPE_BOOL
        | type_metatype::TYPE_FLOAT
        | type_metatype::TYPE_PTR
            if locked && pointee.get_size() > 1 =>
        {
            Some(Claim::As(pointee, false))
        }
        type_metatype::TYPE_VOID | type_metatype::TYPE_UNKNOWN if locked => Some(Claim::Bytes),
        _ if locked && is_integer(&pointee) && pointee.get_size() == 1 => Some(Claim::Bytes),
        _ => untyped,
    }
}

/// Does one of `writes` reach the op at `to` on a path that passes none of
/// `stops`? Searched backwards from `to` over `pred`.
fn reached(pred: &[Vec<u32>], to: At, writes: &[At], stops: &[At]) -> bool {
    // In block `b`, before the order `before` (all of it when `None`): whether
    // a write comes after the last stop, or `None` when neither is there.
    let scan = |b: u32, before: Option<u32>| -> Option<bool> {
        let here = |a: &&At| a.0 == b && before.is_none_or(|u| a.1 < u);
        let stop = stops.iter().filter(here).map(|a| a.1).max();
        match (writes.iter().filter(here).map(|a| a.1).max(), stop) {
            (Some(w), Some(s)) => Some(w > s),
            (w, s) => w.map(|_| true).or(s.map(|_| false)),
        }
    };
    if let Some(found) = scan(to.0, Some(to.1)) {
        return found;
    }
    let mut seen = vec![false; pred.len()];
    let mut work: Vec<u32> = pred.get(to.0 as usize).cloned().unwrap_or_default();
    while let Some(b) = work.pop() {
        match seen.get_mut(b as usize) {
            Some(s) if !*s => *s = true,
            _ => continue,
        }
        match scan(b, None) {
            Some(true) => return true,
            Some(false) => {}
            None => work.extend(pred[b as usize].iter().copied()),
        }
    }
    false
}

/// Does a string or struct member of the record `rec` start `rel` bytes into
/// the hint typed `container`, or does a byte of a string fall there? An
/// address handed over there is that member's (`strncpy(ut.ut_line, ...)`,
/// `memcpy(&act.sa_mask, ...)`, `difftimeval(..., &ru.ru_stime)`).
fn opens_a_member(container: &Rc<Datatype>, rec: &Rc<Datatype>, rel: i64) -> bool {
    let size = rec.get_size() as i64;
    if rel < 0 || size == 0 || (container.get_metatype() != type_metatype::TYPE_ARRAY && rel >= size) {
        return false;
    }
    let (mut cur, mut at) = (Rc::clone(rec), rel.rem_euclid(size));
    loop {
        let Ok((Some(next), rest)) = cur.get_sub_type(at) else { return false };
        let meta = next.get_metatype();
        let string = meta == type_metatype::TYPE_ARRAY && next.get_array_base().is_some_and(|e| e.get_size() == 1);
        if string || (rest == 0 && matches!(meta, type_metatype::TYPE_ARRAY | type_metatype::TYPE_STRUCT)) {
            return true;
        }
        if !matches!(meta, type_metatype::TYPE_ARRAY | type_metatype::TYPE_STRUCT) {
            return false;
        }
        (cur, at) = (next, rest);
    }
}

/// The laid-out libc record `t` is, or is an array of.
#[cfg(test)]
fn record(t: &Rc<Datatype>, types: &dyn TypeFactory) -> Option<Rc<Datatype>> {
    let r = if t.get_metatype() == type_metatype::TYPE_ARRAY { t.get_array_base()? } else { Rc::clone(t) };
    laid_out(&r, types).then_some(r)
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
        // Two or more bytes from inside a scalar member are another object's,
        // typed or not (e2fsck's inode words in a `stat`'s `st_ino`); a byte
        // test of one is the member's (`testb $0x8, st_mode+1`).
        type_metatype::TYPE_UNKNOWN => {
            width < 2 || !leaf_at(rec, at).is_some_and(|(leaf, off)| off > 0 && is_scalar(&leaf))
        }
        // An integer that starts a member is that member or its low bytes,
        // unless the member is a pointer (rsyslog's `int` in a `group`'s
        // `gr_name`); one on a later element of an array stays inside it.
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL => {
            if starts_a_field(rec, at) {
                leaf_at(rec, at).is_none_or(|(leaf, _)| leaf.get_metatype() != type_metatype::TYPE_PTR)
            } else {
                leaf_at(rec, at).is_some_and(|(leaf, off)| {
                    is_integer(&leaf) && (if off == 0 { width <= leaf.get_size() as i64 } else { width == 1 })
                })
            }
        }
        type_metatype::TYPE_PTR | type_metatype::TYPE_FLOAT => {
            member_at(rec, at, lead.get_size() as i64).is_some_and(|m| m.get_metatype() == lead.get_metatype())
        }
        // A struct exactly on a struct member is that member, whatever the
        // two spellings (the table's `sigset_t` is DWARF's `__sigset_t`).
        type_metatype::TYPE_STRUCT => member_at(rec, at, lead.get_size() as i64).is_some_and(|m| {
            m.get_metatype() == type_metatype::TYPE_STRUCT && (!Rc::ptr_eq(&m, rec) || m.get_name() == lead.get_name())
        }),
        _ => false,
    }
}

/// Can a call that takes the address `rel` bytes into the hint typed
/// `container` (the record `rec` or an array of it) as a pointer to `pointee`
/// be handed the record's own member there? A struct as in [`holds`], or a
/// struct of the program's whose every member sits on the record's: a callee's
/// own decompile states the record it was handed under a name of its own
/// (diffutils' `save_abbr` takes `mktime_z`'s `tm` as `struct_6 *`), and
/// e2fsck's inode, a `uint16_t` two bytes into `st_dev`, is no such struct. A
/// scalar only where a member of its kind and width starts, since a declared
/// `int *` is no partial view of a wider member (`pipe(&st)` is a pair of
/// `int`s, not `st_dev`).
fn takes(container: &Rc<Datatype>, rec: &Rc<Datatype>, rel: i64, pointee: &Rc<Datatype>) -> bool {
    if pointee.get_metatype() == type_metatype::TYPE_STRUCT {
        return holds(container, rec, rel, pointee) || lays_on(container, rec, rel, pointee);
    }
    let (size, width) = (rec.get_size() as i64, pointee.get_size() as i64);
    if rel < 0 || (container.get_metatype() != type_metatype::TYPE_ARRAY && rel + width > size) {
        return false;
    }
    let kind = |t: &Datatype| match t.get_metatype() {
        type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL => type_metatype::TYPE_INT,
        m => m,
    };
    member_at(rec, rel.rem_euclid(size), width).is_some_and(|m| kind(&m) == kind(pointee))
}

/// Does every member of the program's struct `other`, `rel` bytes into the
/// hint typed `container`, sit on the record `rec`'s members?
fn lays_on(container: &Rc<Datatype>, rec: &Rc<Datatype>, rel: i64, other: &Rc<Datatype>) -> bool {
    let n = other.num_depend();
    if rel < 0 || n == 0 || is_libc_name(other) {
        return false;
    }
    if container.get_metatype() != type_metatype::TYPE_ARRAY && rel + other.get_size() as i64 > rec.get_size() as i64 {
        return false;
    }
    (0..n).all(|i| {
        other.get_field(i).is_some_and(|f| holds(container, rec, rel + f.offset as i64, &f.field_type))
    })
}

/// The innermost member of `record` that byte `at` falls in, and how far into
/// it that byte is; `None` in padding.
fn leaf_at(record: &Rc<Datatype>, mut at: i64) -> Option<(Rc<Datatype>, i64)> {
    let mut cur = Rc::clone(record);
    while matches!(cur.get_metatype(), type_metatype::TYPE_STRUCT | type_metatype::TYPE_ARRAY) {
        let Ok((Some(next), rest)) = cur.get_sub_type(at) else { return None };
        cur = next;
        at = rest;
    }
    Some((cur, at))
}

fn is_integer(t: &Datatype) -> bool {
    matches!(t.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL)
}

fn is_scalar(t: &Datatype) -> bool {
    is_integer(t) || matches!(t.get_metatype(), type_metatype::TYPE_PTR | type_metatype::TYPE_FLOAT)
}

/// Does the aggregate `outer` hold a struct as wide as `rec` as a member `at`
/// bytes in?
fn contains(outer: &Rc<Datatype>, at: i64, rec: &Rc<Datatype>) -> bool {
    member_at(outer, at, rec.get_size() as i64).is_some_and(|m| m.get_metatype() == type_metatype::TYPE_STRUCT)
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
