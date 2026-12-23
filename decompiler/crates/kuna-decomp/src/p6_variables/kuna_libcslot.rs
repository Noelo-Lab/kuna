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
//! ([`Claim::Untyped`]), a declared `void *` or byte pointer off its string
//! and struct members ([`Claim::Bytes`], `write`, [`opens_a_member`]), or a
//! struct of the program's, and one of the function's own writes reaches that call without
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
use crate::op::PcodeOp;
use crate::varmap::{RangeHint, RangeType};
use kuna_base::space::spacetype;
use kuna_base::types::{int4, uintb};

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

/// The nodes one node's value flows into, mostly one or two.
pub(crate) type Users = smallvec::SmallVec<[u32; 4]>;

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
    /// The hand-offs to a declared `void *` or byte pointer the callee only
    /// reads ([`Claim::Reads`]): (offset, the call).
    pub reads_only: Vec<(i64, At)>,
    /// The claims whose callee reads the record it is handed, not only fills
    /// it ([`reads_the_record`]): (offset, the call).
    pub reads_record: Vec<(i64, At)>,
    /// (join, value, the join's block): a value that reaches the join only
    /// over a loop's back edge ([`back_edges`]), sorted.
    pub carried: Vec<(u32, u32, u32)>,
    /// A call takes the address as a pair of records no type of the image
    /// names ([`Claim::Pair`]).
    pub pairs: Vec<i64>,
    /// One of the function's own ops writes the bytes `[lo, hi)`: (lo, hi, op).
    pub writes: Vec<(i64, i64, At)>,
    /// The address escapes other than as a call's argument, through a join,
    /// a store of it, a variable index, or an op that is no access: (offset,
    /// the op).
    pub escapes: Vec<(i64, At)>,
    /// The function loads or stores through the address itself, not through
    /// a frame Varnode: (first byte, end, the op, whether it stores).
    pub through: Vec<(i64, i64, At, bool)>,
    /// Each basic block's predecessors, by index; gathered only when a
    /// call takes an address in the frame.
    pub pred: Vec<Vec<u32>>,
    /// Every frame Varnode, signed bytes and how its value came to be, for
    /// [`tied`].
    pub nodes: Vec<Node>,
    /// The nodes whose value each node's value flows into (a call's effect or
    /// a join).
    pub users: Vec<Users>,
    /// The function's own reads of frame values: (node, the reading op).
    pub reads: Vec<(u32, At)>,
}

/// A frame Varnode: the signed bytes `[lo, hi)` and its [`Def`].
pub(crate) struct Node {
    pub lo: i64,
    pub hi: i64,
    pub def: Def,
}

/// How the value a frame Varnode holds came to be.
pub(crate) enum Def {
    /// The effect of the call at `At` on the frame, and the node it holds the
    /// value of from before the call, if any.
    Call(At, Option<u32>),
    /// The effect of a store through a pointer, and the node it holds the
    /// value of from before the store.
    Store(Option<u32>),
    /// A join of frame values, or a piece or truncation of what the frame held.
    Join(Vec<u32>),
    /// One of the function's own ops at `At` wrote it: whether the store
    /// folded into that call's effect (`s0x58 = u0x1000005b [] call`), and the
    /// nodes of its own bytes the op read (`st.st_mode &= 0777`).
    Write(At, bool, Vec<u32>),
    /// What the frame held on entry, or a value nothing here explains.
    Open,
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
        let r = candidate(h)?;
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
        // writes clears it. A byte pointer where a string or struct member
        // starts, or inside a string, copies that member.
        let built = || {
            let writes: Vec<At> =
                seen.writes.iter().filter(|&&(a, b, _)| overlaps((a, b), (lo, hi))).map(|w| w.2).collect();
            if writes.is_empty() {
                return false;
            }
            let stops: Vec<At> =
                claims.iter().filter(|(at, p, _, _)| inside(*at) && p.get_name() == rec.get_name()).map(|c| c.3).collect();
            let member = |at: i64, bytes: bool| bytes && opens_a_member(&h.type_, rec, at - lo);
            let program = |p: &Datatype| {
                p.get_metatype() == type_metatype::TYPE_STRUCT && !is_libc_name(p) && p.get_name() != rec.get_name()
            };
            // A call that takes the record by its name takes it whole, so its
            // other parameters that point inside it (`VirtualQuery(&mbi,&mbi,
            // sizeof mbi)`) are handed the record too.
            let mut handoffs = seen
                .handoffs
                .iter()
                .filter(|&&(at, _, bytes)| inside(at) && !member(at, bytes))
                .map(|x| x.1)
                .chain(claims.iter().filter(|(at, p, _, _)| inside(*at) && program(p)).map(|c| c.3))
                .filter(|to| !stops.contains(to));
            handoffs.any(|to| reached(&seen.pred, to, &writes, &stops))
        };
        // The record keeps the slot only on evidence that ties it to a call
        // that takes it by its name, or a record it is a member of by that
        // record's name (a stop): every other call that takes an address
        // inside it, and every other escape of such an address, lies on a
        // path through a stop, and each of the function's own reads and
        // writes of its bytes is tied to a stop ([`Flow::tied`]).
        let untied = || {
            let by_name = |at: i64, p: &Rc<Datatype>| {
                (inside(at) && p.get_name() == rec.get_name())
                    || (at < lo
                        && member_at(p, lo - at, rec.get_size() as i64).is_some_and(|m| m.get_name() == rec.get_name()))
            };
            let mut takers: Vec<(i64, i64, At, bool)> = claims
                .iter()
                .filter(|(at, p, _, _)| inside(*at) || (*at < lo && at + p.get_size() as i64 > lo))
                .map(|(at, p, _, call)| {
                    let stop = by_name(*at, p);
                    let end = if stop || (inside(*at) && takes(&h.type_, rec, at - lo, p)) {
                        at + p.get_size().max(1) as i64
                    } else {
                        hi.max(at + p.get_size() as i64)
                    };
                    (*at, end, *call, stop)
                })
                .collect();
            let stops: Vec<At> = takers.iter().filter(|t| t.3).map(|t| t.2).collect();
            let members: Vec<At> = claims
                .iter()
                .filter(|(at, p, _, _)| inside(*at) && !by_name(*at, p) && takes(&h.type_, rec, at - lo, p))
                .map(|c| c.3)
                .collect();
            if stops.is_empty() {
                return true;
            }
            // A callee that only reads the bytes writes none of them.
            let (peeks, writers): (Vec<(i64, i64, At, bool)>, Vec<_>) = seen
                .handoffs
                .iter()
                .filter(|&&(at, _, bytes)| inside(at) && !(bytes && opens_a_member(&h.type_, rec, at - lo)))
                .map(|&(at, call, _)| (at, hi, call, false))
                .partition(|t| seen.reads_only.contains(&(t.0, t.2)));
            takers.extend(writers);
            let on_a_stop = |at: At| stops.iter().any(|&s| path(&seen.pred, s, at) || path(&seen.pred, at, s));
            let escapes: Vec<At> = seen.escapes.iter().filter(|(at, _)| inside(*at)).map(|e| e.1).collect();
            let others = takers.iter().chain(&peeks).filter(|t| !t.3).map(|t| t.2);
            if others.chain(escapes.iter().copied()).any(|at| !on_a_stop(at)) {
                return true;
            }
            let reading: Vec<At> =
                takers.iter().filter(|t| t.3 && seen.reads_record.contains(&(t.0, t.2))).map(|t| t.2).collect();
            let cycles = components(&seen.pred);
            let flow = Flow { seen, takers: &takers, escaped: !escapes.is_empty(), reading: &reading, cycles: &cycles };
            let mine = |n: &Node| overlaps((n.lo, n.hi), (lo, hi));
            let reads = seen.reads.iter().filter(|(n, _)| mine(&seen.nodes[*n as usize])).map(|&(n, at)| (n, Some(at)));
            let writes = (0..seen.nodes.len() as u32)
                .filter(|&n| mine(&seen.nodes[n as usize]) && matches!(seen.nodes[n as usize].def, Def::Write(..)))
                .map(|n| (n, None));
            // A load or store through the address, which no frame Varnode
            // shows. A load is tied when a call that takes the record reaches
            // it, around no loop the load is in, with no other call taking its
            // bytes between. A load or a store is tied when it reaches a call
            // that reads the record past no call that fills those bytes other
            // than as the record's own member (`sigemptyset (&sa.sa_mask)`
            // after a memset); a load does not go around a loop the call is in.
            // `within` holds the control flow without the back edges of the
            // loop a block is in, by loop.
            let through: Vec<_> = seen.through.iter().filter(|t| inside(t.0)).collect();
            let back = if through.is_empty() { Default::default() } else { back_edges(&seen.pred) };
            let cycle = |b: u32| cycles.get(b as usize).copied().unwrap_or(u32::MAX);
            let mut within: Vec<(u32, Vec<Vec<u32>>)> = Vec::new();
            let loads: Vec<At> = through.iter().filter(|t| !t.3).map(|t| t.2).collect();
            let ends = loads.iter().chain(if loads.is_empty() { &[][..] } else { &reading[..] }).map(|a| a.0);
            for c in ends.map(cycle).collect::<Vec<_>>() {
                if within.iter().all(|w| w.0 != c) {
                    let keep = |p: u32, h: usize| !(back.contains(&(p, h as u32)) && cycle(h as u32) == c);
                    let g = seen
                        .pred
                        .iter()
                        .enumerate()
                        .map(|(h, ps)| ps.iter().copied().filter(|&p| keep(p, h)).collect());
                    within.push((c, g.collect()));
                }
            }
            let graph = |b: u32| within.iter().find(|w| w.0 == cycle(b)).map_or(&seen.pred, |w| &w.1);
            let sdk = rec.kuna_is_sdk_record();
            let loose = through.into_iter().any(|&(blo, bhi, op, store)| {
                let ends = if sdk && store { &stops } else { &reading };
                let hits = |t: &&(i64, i64, At, bool)| overlaps((t.0, t.1), (blo, bhi));
                let others: Vec<At> = takers.iter().filter(|t| !t.3).filter(hits).map(|t| t.2).collect();
                let blockers: Vec<At> = takers
                    .iter()
                    .filter(|t| if t.3 { !ends.contains(&t.2) } else { !members.contains(&t.2) })
                    .filter(hits)
                    .map(|t| t.2)
                    .collect();
                let to_reader = ends.iter().any(|&s| {
                    let g = if store { &seen.pred } else { graph(s.0) };
                    path(g, op, s) && reached(g, s, &[op], &blockers)
                });
                let from_fill = !store && {
                    let g = graph(op.0);
                    stops.iter().any(|&s| path(g, s, op)) && !reached(g, op, &others, &stops)
                };
                !to_reader && !from_fill
            });
            if loose {
                return true;
            }
            let mut budget = TIE_BUDGET;
            reads.chain(writes).any(|(n, read_at)| {
                let at = read_at.or(match &seen.nodes[n as usize].def {
                    Def::Write(at, ..) => Some(*at),
                    _ => None,
                });
                !flow.tied(n, at.unwrap_or((u32::MAX, 0)), &mut budget)
                    && !read_at.is_some_and(|at| flow.unfilled_on_a_stop(n, at, &mut budget))
                    && !(sdk
                        && read_at.is_none()
                        && (flow.initializes(n, &mut budget) || flow.joins_a_fill(n, &mut budget)))
            })
        };
        if was_released(h, rec, released_before) || misfit() || claimed() || built() || untied() {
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

/// How many nodes the ties of one slot may visit before the slot counts as
/// untied.
const TIE_BUDGET: usize = 1 << 16;

/// The calls that take an address inside one slot, and the frame values.
struct Flow<'a> {
    seen: &'a Evidence,
    /// (first byte, end of the bytes the call may write, the call, whether it
    /// takes the record by its name).
    takers: &'a [(i64, i64, At, bool)],
    /// An address inside the slot escapes other than as a call's argument, so
    /// any call or store may write it.
    escaped: bool,
    /// The calls that take the record by its name and read it.
    reading: &'a [At],
    /// Each block's strongly connected component ([`components`]): blocks
    /// in one loop share one.
    cycles: &'a [u32],
}

/// What a call that takes an address inside the slot does to a value there.
#[derive(Clone, Copy, PartialEq)]
enum Taken {
    /// Another object's call: the value goes no further as the record.
    Other,
    /// A call that takes the record by its name and only fills it, so the
    /// value it held is gone and what it leaves is the record.
    Fills,
    /// A call that takes the record by its name and reads it.
    Reads,
}

impl Flow<'_> {
    /// Does the call at `call` take an address inside the slot whose bytes it
    /// may write overlap `[lo, hi)`, and as what ([`Taken`])?
    fn taken_by(&self, call: At, lo: i64, hi: i64) -> Option<Taken> {
        let here: Vec<_> = self.takers.iter().filter(|t| t.2 == call && overlaps((t.0, t.1), (lo, hi))).collect();
        if here.is_empty() {
            return self.escaped.then_some(Taken::Other);
        }
        if here.iter().any(|t| t.3 && self.seen.reads_record.contains(&(t.0, t.2))) {
            Some(Taken::Reads)
        } else if here.iter().any(|t| t.3) {
            Some(Taken::Fills)
        } else {
            Some(Taken::Other)
        }
    }

    /// May the store at `at` write the slot? Only when its address escaped.
    fn stored_by(&self) -> Option<bool> {
        self.escaped.then_some(false)
    }

    /// Does `v`, an input of the join `join`, reach it only around a loop
    /// that the block `at` is in?
    fn carried(&self, v: u32, join: u32, at: u32) -> bool {
        v == join
            || self
                .seen
                .carried
                .binary_search_by(|e| (e.0, e.1).cmp(&(join, v)))
                .is_ok_and(|i| self.looped(self.seen.carried[i].2) == self.looped(at))
    }

    /// The loop the block `b` is in, as its component ([`components`]).
    fn looped(&self, b: u32) -> u32 {
        self.cycles.get(b as usize).copied().unwrap_or(u32::MAX)
    }

    /// Is the value of node `n`, one the function reads or writes, tied to a
    /// call that takes the record by its name? A read is when the value came
    /// from such a call's effect, past only calls that take no address of
    /// those bytes, or from one of the function's own writes that is tied, or
    /// when the value read goes on to such a call that reads the record
    /// (`sscanf` fills `tm`'s members, the function reads them and `mktime`
    /// takes the record). A write is when its value reaches such a call that
    /// reads the record before any other call that takes an address of those
    /// bytes, or when it updates a value that is tied. A call that only fills
    /// the record (`fstat`) ties nothing that reaches it, since it overwrites
    /// it. A join is tied when any of its values is that does not reach it
    /// around a loop.
    fn tied(&self, n: u32, at: At, budget: &mut usize) -> bool {
        let mut seen = vec![false; self.seen.nodes.len()];
        match self.seen.nodes.get(n as usize).map(|x| &x.def) {
            Some(Def::Write(..)) => self.write_tied(n, &mut seen, budget),
            Some(_) => {
                self.read_tied(n, at.0, &mut seen, budget) || {
                    let mut seen = vec![false; self.seen.nodes.len()];
                    self.reaches(n, Some(&[]), &mut seen, budget)
                }
            }
            None => false,
        }
    }

    /// Is the value of node `n`, read at the block `at`, tied (see [`tied`])?
    fn read_tied(&self, n: u32, at: u32, seen: &mut [bool], budget: &mut usize) -> bool {
        if !self.visit(n, seen, budget) {
            return false;
        }
        let node = &self.seen.nodes[n as usize];
        match &node.def {
            Def::Call(call, before) => match self.taken_by(*call, node.lo, node.hi) {
                Some(taken) => taken != Taken::Other,
                None => before.is_some_and(|b| self.read_tied(b, at, seen, budget)),
            },
            Def::Store(before) => match self.stored_by() {
                Some(by_name) => by_name,
                None => before.is_some_and(|b| self.read_tied(b, at, seen, budget)),
            },
            Def::Join(values) => values.iter().any(|&v| !self.carried(v, n, at) && self.read_tied(v, at, seen, budget)),
            Def::Write(..) => {
                seen[n as usize] = false;
                self.write_tied(n, seen, budget)
            }
            Def::Open => false,
        }
    }

    fn write_tied(&self, n: u32, seen: &mut [bool], budget: &mut usize) -> bool {
        if !self.visit(n, seen, budget) {
            return false;
        }
        let node = &self.seen.nodes[n as usize];
        let Def::Write(at, folded, updated) = &node.def else { return false };
        if updated.iter().any(|&u| self.read_tied(u, at.0, seen, budget)) {
            return true;
        }
        if *folded {
            if let Some(taken) = self.taken_by(*at, node.lo, node.hi) {
                return taken == Taken::Reads;
            }
        }
        // The walk back marked what it passed; the walk on starts afresh.
        let mut onward = vec![false; self.seen.nodes.len()];
        onward[n as usize] = true;
        self.reaches(n, None, &mut onward, budget)
    }

    /// Is the value the function wrote at node `n` the record's initializer:
    /// one that reaches a call that takes the record by its name with nothing
    /// reading it on the way, though the call only fills it
    /// (`STARTUPINFOW si = {0};` before `GetStartupInfoW(&si)`), or one
    /// nothing reads and no other call takes before another write replaces it
    /// (`WNDCLASSEXA wc = {0}; wc.hCursor = ...;`)?
    fn initializes(&self, n: u32, budget: &mut usize) -> bool {
        let mut seen = vec![false; self.seen.nodes.len()];
        let mut work = vec![n];
        let mut unread = true;
        while let Some(n) = work.pop() {
            if !self.visit(n, &mut seen, budget) {
                continue;
            }
            if self.seen.reads.binary_search_by_key(&n, |r| r.0).is_ok() {
                return false;
            }
            for &u in self.seen.users.get(n as usize).map_or(&[][..], |u| &u[..]) {
                let node = &self.seen.nodes[u as usize];
                match &node.def {
                    Def::Call(call, _) | Def::Write(call, true, _) => {
                        match self.taken_by(*call, node.lo, node.hi) {
                            Some(Taken::Other) => unread = false,
                            Some(_) => return true,
                            None => work.push(u),
                        }
                    }
                    Def::Join(_) => work.push(u),
                    _ => unread = false,
                }
            }
        }
        unread && *budget > 0
    }

    /// Does the value the function wrote at node `n` meet, at a join, one a
    /// call that takes the record by its name left there? One variable then
    /// holds both (`if (parent) GetWindowRect(parent, &rc); else rc = mi.rcWork;`).
    fn joins_a_fill(&self, n: u32, budget: &mut usize) -> bool {
        let Def::Write(at, ..) = &self.seen.nodes[n as usize].def else { return false };
        let mut seen = vec![false; self.seen.nodes.len()];
        let mut work = vec![n];
        while let Some(n) = work.pop() {
            if !self.visit(n, &mut seen, budget) {
                continue;
            }
            for &u in self.seen.users.get(n as usize).map_or(&[][..], |u| &u[..]) {
                let node = &self.seen.nodes[u as usize];
                let passes = match &node.def {
                    Def::Join(values) => {
                        let mut back = vec![false; self.seen.nodes.len()];
                        back[n as usize] = true;
                        if values.iter().any(|&v| !self.carried(v, u, at.0) && self.filled(v, at.0, &mut back, budget)) {
                            return true;
                        }
                        true
                    }
                    Def::Call(call, _) => self.taken_by(*call, node.lo, node.hi).is_none(),
                    _ => false,
                };
                if passes {
                    work.push(u);
                }
            }
        }
        false
    }

    /// Did a call that takes the record by its name leave the value of node
    /// `n` ([`Flow::read_tied`] without the function's own writes)?
    fn filled(&self, n: u32, at: u32, seen: &mut [bool], budget: &mut usize) -> bool {
        if !self.visit(n, seen, budget) {
            return false;
        }
        let node = &self.seen.nodes[n as usize];
        match &node.def {
            Def::Call(call, before) => match self.taken_by(*call, node.lo, node.hi) {
                Some(taken) => taken != Taken::Other,
                None => before.is_some_and(|b| self.filled(b, at, seen, budget)),
            },
            Def::Join(values) => values.iter().any(|&v| !self.carried(v, n, at) && self.filled(v, at, seen, budget)),
            Def::Store(..) | Def::Write(..) | Def::Open => false,
        }
    }

    /// Is the value of node `n`, which the op at `at` reads, one nothing in
    /// the function wrote or filled, read before a call that takes the record
    /// by its name and reads it, and not again after it? A copy of the whole
    /// record before such a call reads the members nothing set (sysvinit's
    /// `parsetm` copies the `tm` that `sscanf` partly filled before `mktime`).
    fn unfilled_on_a_stop(&self, n: u32, at: At, budget: &mut usize) -> bool {
        let mut seen = vec![false; self.seen.nodes.len()];
        self.unfilled(n, &mut seen, budget)
            && self.reading.iter().any(|&s| path(&self.seen.pred, at, s) && !path(&self.seen.pred, s, at))
    }

    fn unfilled(&self, n: u32, seen: &mut [bool], budget: &mut usize) -> bool {
        if *budget == 0 {
            return false;
        }
        if !self.visit(n, seen, budget) {
            return true;
        }
        let node = &self.seen.nodes[n as usize];
        match &node.def {
            Def::Open => true,
            Def::Call(call, before) => {
                self.taken_by(*call, node.lo, node.hi).is_none() && before.is_some_and(|b| self.unfilled(b, seen, budget))
            }
            Def::Join(values) => !values.is_empty() && values.iter().all(|&v| self.unfilled(v, seen, budget)),
            Def::Store(..) | Def::Write(..) => false,
        }
    }

    /// Does the value of node `n` reach a call that takes the record by its
    /// name and reads it before any other call that takes an address of its
    /// bytes? For a value the function read, `around` holds the loops
    /// ([`components`]) whose back edge it took on the way: it reaches no call
    /// in one, which runs a later iteration, but may leave it for one after
    /// it. A value the function wrote (`None`) may reach the call around a
    /// loop (`ts = rm` before `nanosleep (&ts, &rm)` runs again).
    fn reaches(&self, n: u32, around: Option<&[u32]>, seen: &mut [bool], budget: &mut usize) -> bool {
        for &u in self.seen.users.get(n as usize).map_or(&[][..], |u| &u[..]) {
            let node = &self.seen.nodes[u as usize];
            let mut next = None;
            let onward = match &node.def {
                Def::Call(call, _) | Def::Write(call, true, _) => {
                    match self.taken_by(*call, node.lo, node.hi) {
                        // An update folded into a call's effect is taken by that
                        // call.
                        Some(Taken::Reads) if around.is_none_or(|a| !a.contains(&self.looped(call.0))) => return true,
                        Some(_) => false,
                        None => true,
                    }
                }
                Def::Store(..) => self.stored_by().is_none(),
                Def::Join(_) => {
                    if let Ok(i) = self.seen.carried.binary_search_by(|e| (e.0, e.1).cmp(&(u, n))) {
                        next = Some(self.looped(self.seen.carried[i].2));
                    }
                    n != u
                }
                Def::Write(..) => true,
                Def::Open => false,
            };
            let more: Vec<u32>;
            let around = match (around, next) {
                (Some(a), Some(c)) if !a.contains(&c) => {
                    more = a.iter().copied().chain([c]).collect();
                    Some(&more[..])
                }
                _ => around,
            };
            if onward && self.visit(u, seen, budget) && self.reaches(u, around, seen, budget) {
                return true;
            }
        }
        false
    }

    /// Mark node `n` seen, spending the budget: false when it was seen or the
    /// budget is gone.
    fn visit(&self, n: u32, seen: &mut [bool], budget: &mut usize) -> bool {
        if *budget == 0 || seen.get(n as usize).is_none_or(|s| *s) {
            return false;
        }
        *budget -= 1;
        seen[n as usize] = true;
        true
    }
}

/// The bytes `[lo, hi)` a hint covers.
fn extent(h: &RangeHint) -> (i64, i64) {
    (h.sstart, h.sstart.saturating_add(h.size.max(1) as i64))
}

fn overlaps(a: (i64, i64), b: (i64, i64)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// An earlier release settles the slot before any of the flow tests run.
pub(crate) fn needs_flow(hints: &[RangeHint], released: &[(i64, String)]) -> bool {
    hints.iter().any(|h| candidate(h).is_some_and(|r| !was_released(h, &r, released)))
}

fn was_released(h: &RangeHint, record: &Datatype, released: &[(i64, String)]) -> bool {
    released.iter().any(|(at, name)| *at == h.sstart && name == record.get_name())
}

fn candidate(h: &RangeHint) -> Option<Rc<Datatype>> {
    if h.range_type == RangeType::Endpoint || h.is_type_lock() {
        return None;
    }
    named_record(&h.type_)
}

/// Is `t` a record with members under a name `libctypes` owns, or an array of
/// one, wherever its members came from?
fn named_record(t: &Rc<Datatype>) -> Option<Rc<Datatype>> {
    let r = if t.get_metatype() == type_metatype::TYPE_ARRAY { t.get_array_base()? } else { Rc::clone(t) };
    (r.get_metatype() == type_metatype::TYPE_STRUCT && r.num_depend() > 0 && is_libc_name(&r)).then_some(r)
}

fn is_libc_name(t: &Datatype) -> bool {
    crate::kuna_libcfit::tabled(t)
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
    /// A pointer to this struct or declared scalar, whether the declared
    /// parameter came with the layouts ([`claimed_pointee`]), and whether the
    /// callee reads the record there ([`reads_the_record`]).
    As(Rc<Datatype>, bool, bool),
    /// A parameter nothing types: not declared, and the callee's own decompile
    /// states no pointer to a struct there.
    Untyped,
    /// A declared `void *` or byte pointer (`read`, `memcpy`'s destination),
    /// which takes whatever bytes it is handed.
    Bytes,
    /// A declared `void *` or byte pointer the callee only reads (`write`,
    /// `memcpy`'s source).
    Reads,
    /// A `void *` that takes a pair of records
    /// ([`crate::kuna_libctypes::RECORD_PAIR_PARAMS`]) whose record no type of
    /// the image names. No record laid out there holds one as a member, so
    /// the pair is another object wherever it lands.
    Pair,
}

/// What the calls `base`, a frame address, is handed to take it as, and the
/// call: a declared parameter's pointee, or the struct the callee's own
/// decompile states (`protoorder`); the ops it escapes through other than a
/// call, a load or store through it, a comparison, or an offset from it (the
/// alias walk's own bases); and the loads and stores through it (whether
/// each stores). Copies, casts and joins of the address outside memory are
/// followed.
///
/// On an image typed from the Windows table, an address kept in a pointer
/// member of one of `windows_records` ([`records_at`]) is taken as what the
/// member points at ([`kept_in`]); one pushed early for a
/// later call is taken as that call takes it ([`pushed`]); and one XORed into
/// the frame cookie goes nowhere.
pub(crate) fn claims(
    data: &Funcdata,
    base: VarnodeId,
    windows_records: &[(uintb, Rc<Datatype>)],
) -> (Vec<(Claim, OpId)>, Vec<OpId>, Vec<(OpId, bool, int4)>) {
    use kuna_num::opcodes::OpCode;
    let mut out = Vec::new();
    let mut escapes = Vec::new();
    let mut through = Vec::new();
    let mut seen: crate::kuna_fasthash::FxHashSet<VarnodeId> = Default::default();
    let mut work = vec![base];
    let sdk = data.get_arch().sdk_types;
    let in_frame = |op: &PcodeOp| {
        let out = op.get_out().and_then(|o| data.vbank().get(o));
        out.is_some_and(|o| o.get_space().get_type() == spacetype::IPTR_SPACEBASE)
    };
    while let Some(v) = work.pop() {
        if seen.len() > 32 || !seen.insert(v) {
            continue;
        }
        let Some(node) = data.vbank().get(v) else { continue };
        // A fill or a copy of a constant length is the function's own access.
        let fill = |r: OpId| sdk.then(|| crate::kuna_repstring::access_through(data, r, v)).flatten();
        for r in node.descend_iter() {
            let Some(op) = data.obank().get(r) else { continue };
            match op.code() {
                // A frame slot the address is kept in, as the copy or folded
                // into the effect of the next call.
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT if sdk && in_frame(op) => {
                    match kept_in(data, r, windows_records).or_else(|| pushed(data, r)) {
                        Some(taken) => out.extend(taken),
                        None => escapes.push(r),
                    }
                }
                // A join of the address with others may be any of them.
                OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_MULTIEQUAL => {
                    let held = op.get_out().and_then(|o| data.vbank().get(o)).is_some_and(|o| o.is_addr_tied());
                    if held {
                        escapes.push(r);
                    } else {
                        work.extend(op.get_out());
                    }
                }
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    if let Some((stores, size)) = fill(r) {
                        through.push((r, stores, size));
                        continue;
                    }
                    for slot in 1..op.num_input() {
                        if op.get_in(slot) == Some(v) {
                            out.extend(claimed_pointee(data, r, slot).map(|c| (c, r)));
                        }
                    }
                }
                OpCode::CPUI_LOAD => {
                    let size = op.get_out().and_then(|o| data.vbank().get(o)).map_or(1, |o| o.get_size());
                    through.push((r, false, size));
                }
                OpCode::CPUI_STORE if op.get_in(2) != Some(v) => {
                    let size = op.get_in(2).and_then(|o| data.vbank().get(o)).map_or(1, |o| o.get_size());
                    through.push((r, true, size));
                }
                OpCode::CPUI_CALLOTHER => match fill(r) {
                    Some((stores, size)) => through.push((r, stores, size)),
                    None => escapes.push(r),
                },
                OpCode::CPUI_INT_ADD
                | OpCode::CPUI_INT_SUB
                | OpCode::CPUI_PTRADD
                | OpCode::CPUI_PTRSUB
                | OpCode::CPUI_SEGMENTOP
                | OpCode::CPUI_INT_EQUAL
                | OpCode::CPUI_INT_NOTEQUAL
                | OpCode::CPUI_INT_LESS
                | OpCode::CPUI_INT_SLESS
                | OpCode::CPUI_INT_LESSEQUAL
                | OpCode::CPUI_INT_SLESSEQUAL => {}
                OpCode::CPUI_INT_XOR if sdk => {}
                _ => escapes.push(r),
            }
        }
    }
    (out, escapes, through)
}

/// The Windows records the frame addresses `bases`, each an offset, an index
/// and the address, point at, by frame offset.
pub(crate) fn records_at(
    data: &Funcdata,
    bases: &[(uintb, Option<VarnodeId>, VarnodeId)],
) -> Vec<(uintb, Rc<Datatype>)> {
    let record = |&(at, index, base): &(uintb, Option<VarnodeId>, VarnodeId)| {
        let t = data.vbank().get(base).filter(|_| index.is_none())?.get_type();
        let to = bare(t.get_ptr_to().filter(|_| t.get_metatype() == type_metatype::TYPE_PTR)?);
        to.kuna_is_sdk_record().then_some((at, to))
    };
    bases.iter().filter_map(record).collect()
}

/// The record a frame address is taken as by the copy `op`, which keeps it in
/// a member of one of `records` that points at a Windows record
/// (`ExceptionInfo.ContextRecord = &context`).
fn kept_in(data: &Funcdata, op: OpId, records: &[(uintb, Rc<Datatype>)]) -> Option<Vec<(Claim, OpId)>> {
    let out = data.vbank().get(data.obank().get(op)?.get_out()?)?;
    let (at, size) = (out.get_offset(), out.get_size() as i64);
    let (start, rec) = records.iter().find(|(start, t)| at.wrapping_sub(*start) < t.get_size() as uintb)?;
    let member = member_at(rec, at.wrapping_sub(*start) as i64, size)?;
    let pointee = bare(member.get_ptr_to().filter(|_| member.get_metatype() == type_metatype::TYPE_PTR)?);
    pointee.kuna_is_sdk_record().then(|| vec![(Claim::As(pointee, false, true), op)])
}

/// How many ops [`pushed`] follows one argument slot through.
const PUSH_STEPS: usize = 32;

/// What the calls that take the frame address the copy `op` stored in an
/// argument slot take it as, past the calls made between the push and the one
/// it is for (`push &ps; call GetWindow; push eax; call BeginPaint`). `None`
/// where anything else reads the slot or no call takes a Windows record there.
fn pushed(data: &Funcdata, op: OpId) -> Option<Vec<(Claim, OpId)>> {
    use kuna_num::opcodes::OpCode;
    let mut work = vec![data.obank().get(op)?.get_out()?];
    let mut taken = Vec::new();
    let mut steps = 0;
    while let Some(v) = work.pop() {
        for r in data.vbank().get(v)?.descend_iter() {
            steps += 1;
            let user = data.obank().get(r).filter(|_| steps <= PUSH_STEPS)?;
            match user.code() {
                OpCode::CPUI_INDIRECT | OpCode::CPUI_COPY => work.push(user.get_out()?),
                OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
                    let slot = (1..user.num_input()).find(|&s| user.get_in(s) == Some(v))?;
                    let claim = claimed_pointee(data, r, slot)?;
                    matches!(&claim, Claim::As(t, ..) if t.kuna_is_sdk_record()).then_some(())?;
                    taken.push((claim, r));
                }
                _ => return None,
            }
        }
    }
    (!taken.is_empty()).then_some(taken)
}

/// The cast a call argument needs where the callee's own decompile states a
/// pointer to a libc record the tables named only once they had layouts
/// (`stat64`, `utsname`, ...) and the argument points at another type. The
/// callee stated `void *` there before, which any object pointer converts to;
/// a pointer to another type does not convert to the record's in C (e2fsck
/// `ext2fs_get_device_size2` hands `ext2fs_fstat` the buffer `uname` filled).
pub(crate) fn stated_record_cast(data: &Funcdata, op: OpId, slot: int4, cur: &Datatype) -> Option<Rc<Datatype>> {
    if !crate::kuna_libcfit::in_force(data) || slot < 1 || cur.get_metatype() != type_metatype::TYPE_PTR {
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
            Some(rec) => (rec.get_metatype() == type_metatype::TYPE_STRUCT && rec.get_size() > 0)
                .then_some(Claim::As(rec, false, true)),
            None => Some(Claim::Pair),
        };
    }
    let untyped = (!locked).then_some(Claim::Untyped);
    let Some(ct) = declared.or_else(|| crate::kuna_protoorder::stated_type_at(data, op, slot)) else { return untyped };
    let Some(pointee) = ct.get_ptr_to().filter(|_| ct.get_metatype() == type_metatype::TYPE_PTR).map(bare) else {
        return untyped;
    };
    match pointee.get_metatype() {
        type_metatype::TYPE_STRUCT => {
            let index = (slot - 1) as usize;
            let reads = locked
                && if pointee.kuna_is_sdk_record() {
                    !data.get_arch().types()?.kuna_fills_parameter(fc.get_name(), index)
                } else {
                    reads_the_record(fc.get_name(), index, pointee.get_name())
                };
            (pointee.get_size() > 0).then_some(Claim::As(pointee, gained, reads))
        }
        // A pointer to a scalar wider than a byte, declared (`pipe`'s `int *`)
        // or stated by the callee's own decompile (gnulib's `savewd_chdir`
        // and its `int open_result[2]`), says what the object there is; a
        // byte pointer views any object.
        type_metatype::TYPE_INT
        | type_metatype::TYPE_UINT
        | type_metatype::TYPE_BOOL
        | type_metatype::TYPE_FLOAT
        | type_metatype::TYPE_PTR
            if pointee.get_size() > 1 =>
        {
            Some(Claim::As(pointee, false, false))
        }
        type_metatype::TYPE_VOID | type_metatype::TYPE_UNKNOWN if locked => Some(bytes(fc.get_name(), slot)),
        _ if locked && is_integer(&pointee) && pointee.get_size() == 1 => Some(bytes(fc.get_name(), slot)),
        _ => untyped,
    }
}

/// The declared record parameters the callee reads, as input or in and out:
/// (function, parameter index). A call that only fills its record (the `stat`
/// family, `getrlimit`, `gettimeofday`, `localtime_r`'s result, `sigaction`'s
/// `oact`) kills whatever the slot held, so nothing the function wrote there
/// before is the record's. The pairs of `RECORD_PAIR_PARAMS` are read too.
const READS_THE_RECORD: &[(&str, usize)] = &[
    ("adjtime", 0),
    ("asctime", 0),
    ("asctime_r", 0),
    ("bind", 1),
    ("cfgetispeed", 0),
    ("cfgetospeed", 0),
    ("cfmakeraw", 0),
    ("cfsetispeed", 0),
    ("cfsetospeed", 0),
    ("cfsetspeed", 0),
    ("clock_nanosleep", 2),
    ("clock_settime", 1),
    ("connect", 1),
    ("freeaddrinfo", 0),
    ("getaddrinfo", 2),
    ("getnameinfo", 0),
    ("getopt_long", 3),
    ("getopt_long_only", 3),
    ("getutid", 0),
    ("getutline", 0),
    ("getutxid", 0),
    ("getutxline", 0),
    ("mktime", 0),
    ("nanosleep", 0),
    ("poll", 0),
    ("ppoll", 0),
    ("ppoll", 2),
    ("preadv", 1),
    ("prlimit", 2),
    ("prlimit64", 2),
    ("pselect", 1),
    ("pselect", 2),
    ("pselect", 3),
    ("pselect", 4),
    ("pthread_sigmask", 1),
    ("putgrent", 0),
    ("putpwent", 0),
    ("putspent", 0),
    ("pututline", 0),
    ("pututxline", 0),
    ("pwritev", 1),
    ("readv", 1),
    ("recvmsg", 1),
    ("select", 1),
    ("select", 2),
    ("select", 3),
    ("select", 4),
    ("sendmsg", 1),
    ("sendto", 4),
    ("setitimer", 1),
    ("setrlimit", 1),
    ("setrlimit64", 1),
    ("settimeofday", 0),
    ("sigaction", 1),
    ("sigaddset", 0),
    ("sigandset", 1),
    ("sigandset", 2),
    ("sigdelset", 0),
    ("sigisemptyset", 0),
    ("sigismember", 0),
    ("sigorset", 1),
    ("sigorset", 2),
    ("sigprocmask", 1),
    ("sigsuspend", 0),
    ("sigtimedwait", 0),
    ("sigtimedwait", 2),
    ("sigwait", 0),
    ("sigwaitinfo", 0),
    ("strftime", 3),
    ("strftime_l", 3),
    ("tcsetattr", 2),
    ("timegm", 0),
    ("timelocal", 0),
    ("timer_settime", 2),
    ("timerfd_settime", 2),
    ("updwtmp", 1),
    ("updwtmpx", 1),
    ("utime", 1),
    ("wcsftime", 3),
    ("writev", 1),
];

/// Records every call that takes one reads: a stream, a directory, a
/// conversion state, a mutex, a compiled pattern, an obstack.
const READ_BY_EVERY_CALL: &[&str] =
    &["DIR", "FILE", "_IO_FILE", "mbstate_t", "obstack", "pthread_mutex_t", "re_pattern_buffer"];

/// Does `callee` read the record `record` it takes as its parameter `index`?
fn reads_the_record(callee: &str, index: usize, record: &str) -> bool {
    READ_BY_EVERY_CALL.contains(&record) || READS_THE_RECORD.contains(&(callee, index))
}

/// A declared `void *` or byte pointer of `callee` at input `slot`.
fn bytes(callee: &str, slot: int4) -> Claim {
    match super::kuna_arraysize::only_reads(callee, (slot - 1) as usize) {
        true => Claim::Reads,
        false => Claim::Bytes,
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

/// Record only the values that reach this join exclusively over back edges.
/// Sorting puts a forward arrival first when the same value takes both paths.
pub(super) fn record_carried(
    join: u32,
    block: u32,
    arrivals: &mut smallvec::SmallVec<[(u32, bool); 4]>,
    carried: &mut Vec<(u32, u32, u32)>,
) {
    if arrivals.iter().any(|&(_, back)| back) {
        arrivals.sort_unstable_by_key(|&(v, back)| (u64::from(v) << 1) | u64::from(back));
        arrivals.dedup_by_key(|e| e.0);
        carried.extend(arrivals.iter().filter_map(|&(v, back)| back.then_some((join, v, block))));
    }
    arrivals.clear();
}

/// The edges (from, to) of the control flow `pred` describes, by block, that
/// a depth-first walk from block 0 takes back to a block on its own path: the
/// back edges of the loops.
pub(crate) fn back_edges(pred: &[Vec<u32>]) -> crate::kuna_fasthash::FxHashSet<(u32, u32)> {
    let count = pred.len();
    let mut succ = vec![Vec::new(); count];
    for (b, ps) in pred.iter().enumerate() {
        for &p in ps.iter().filter(|&&p| (p as usize) < count) {
            succ[p as usize].push(b as u32);
        }
    }
    let mut back: crate::kuna_fasthash::FxHashSet<(u32, u32)> = Default::default();
    if count == 0 {
        return back;
    }
    // 0: not yet visited, 1: on the walk's path, 2: done.
    let mut state = vec![0u8; count];
    let mut walk = vec![(0u32, 0usize)];
    state[0] = 1;
    while let Some(&mut (b, ref mut i)) = walk.last_mut() {
        let Some(&s) = succ[b as usize].get(*i) else {
            state[b as usize] = 2;
            walk.pop();
            continue;
        };
        *i += 1;
        match state[s as usize] {
            0 => {
                state[s as usize] = 1;
                walk.push((s, 0));
            }
            1 => {
                back.insert((b, s));
            }
            _ => {}
        }
    }
    back
}

/// Each block's strongly connected component of the control flow `pred`
/// describes: the blocks of one loop, and of the loops around it, share one.
fn components(pred: &[Vec<u32>]) -> Vec<u32> {
    // Tarjan's algorithm, iterative.
    let count = pred.len();
    let (mut index, mut low, mut comp) = (vec![u32::MAX; count], vec![0u32; count], vec![u32::MAX; count]);
    let (mut on_stack, mut stack, mut next, mut comps) = (vec![false; count], Vec::new(), 0u32, 0u32);
    for root in 0..count {
        if index[root] != u32::MAX {
            continue;
        }
        let mut call: Vec<(usize, usize)> = vec![(root, 0)];
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&mut (n, ref mut i)) = call.last_mut() {
            if let Some(&m) = pred[n].get(*i) {
                let m = m as usize;
                *i += 1;
                if m >= count {
                    continue;
                }
                if index[m] == u32::MAX {
                    index[m] = next;
                    low[m] = next;
                    next += 1;
                    stack.push(m);
                    on_stack[m] = true;
                    call.push((m, 0));
                } else if on_stack[m] {
                    low[n] = low[n].min(index[m]);
                }
                continue;
            }
            call.pop();
            if let Some(&(p, _)) = call.last() {
                low[p] = low[p].min(low[n]);
            }
            if low[n] == index[n] {
                while let Some(m) = stack.pop() {
                    on_stack[m] = false;
                    comp[m] = comps;
                    if m == n {
                        break;
                    }
                }
                comps += 1;
            }
        }
    }
    comp
}

/// Is there a path from the op at `from` to the op at `to`? Searched
/// backwards from `to` over `pred`; an op reaches itself.
fn path(pred: &[Vec<u32>], from: At, to: At) -> bool {
    if from.0 == to.0 && from.1 <= to.1 {
        return true;
    }
    let mut seen = vec![false; pred.len()];
    let mut work: Vec<u32> = pred.get(to.0 as usize).cloned().unwrap_or_default();
    while let Some(b) = work.pop() {
        if b == from.0 {
            return true;
        }
        match seen.get_mut(b as usize) {
            Some(s) if !*s => *s = true,
            _ => continue,
        }
        work.extend(pred[b as usize].iter().copied());
    }
    false
}

/// Does a string or struct member of the record `rec` start `rel` bytes into
/// the hint typed `container`, or does a byte of a string fall there? A
/// declared `void *` or byte pointer there copies that member
/// (`strncpy(ut.ut_line, ...)`, `memcpy(&act.sa_mask, ...)`).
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

/// The integer types of the Windows SDK as wide as a pointer, which hold an
/// address where one is passed; so do any of 64 bits (`CONTEXT::Rsp`) and the
/// registers of a 32-bit `CONTEXT`.
const POINTER_WIDE: [&str; 10] =
    ["DWORD_PTR", "INT_PTR", "LONG_PTR", "LPARAM", "LRESULT", "SIZE_T", "SSIZE_T", "UINT_PTR", "ULONG_PTR", "WPARAM"];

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
            // A word inside a `SOCKADDR`'s bytes is a member of the address
            // it stands for (`sockaddr_in`); a wider one copies the record.
            let family = rec.kuna_is_sdk_record() && rec.get_name() == "SOCKADDR";
            let across = |leaf: &Datatype| width <= 8 && width > leaf.get_size() as i64 && !starts_a_field(rec, at);
            let inside = |(leaf, off): (Rc<Datatype>, i64)| (off > 0 && is_scalar(&leaf)) || (family && across(&leaf));
            width < 2 || !leaf_at(rec, at).is_some_and(inside)
        }
        // An integer that starts a member is that member or its low bytes,
        // unless the member is a pointer (rsyslog's `int` in a `group`'s
        // `gr_name`); one on a later element of an array stays inside it.
        type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_BOOL => {
            // A whole Windows record used as one number (`FILETIME` ticks).
            let number = rec.kuna_is_sdk_record() && rec.get_metatype() == type_metatype::TYPE_STRUCT && width == size;
            if number && leaf_at(rec, at).is_some_and(|(leaf, _)| (leaf.get_size() as i64) < width) {
                false
            } else if starts_a_field(rec, at) {
                // Windows code keeps numbers in its handles and addresses
                // (`hbrBackground = COLOR_WINDOW + 1`).
                let whole = |leaf: &Datatype| rec.kuna_is_sdk_record() && leaf.get_size() as i64 == width;
                leaf_at(rec, at).is_none_or(|(leaf, _)| leaf.get_metatype() != type_metatype::TYPE_PTR || whole(&leaf))
            } else {
                leaf_at(rec, at).is_some_and(|(leaf, off)| {
                    is_integer(&leaf) && (if off == 0 { width <= leaf.get_size() as i64 } else { width == 1 })
                })
            }
        }
        // Windows keeps addresses in integers declared as wide as a pointer.
        type_metatype::TYPE_PTR | type_metatype::TYPE_FLOAT => {
            member_at(rec, at, lead.get_size() as i64).is_some_and(|m| {
                let meta = lead.get_metatype();
                m.get_metatype() == meta
                    || (meta == type_metatype::TYPE_PTR
                        && rec.kuna_is_sdk_record()
                        && is_integer(&m)
                        && (m.get_size() == 8
                            || rec.get_name() == "CONTEXT"
                            || POINTER_WIDE.contains(&m.get_name())))
            })
        }
        // A struct exactly on a struct member is that member, whatever the
        // two spellings (the table's `sigset_t` is DWARF's `__sigset_t`).
        type_metatype::TYPE_STRUCT => member_at(rec, at, lead.get_size() as i64).is_some_and(|m| {
            m.get_metatype() == type_metatype::TYPE_STRUCT && (!Rc::ptr_eq(&m, rec) || m.get_name() == lead.get_name())
        }),
        type_metatype::TYPE_UNION if rec.kuna_is_sdk_record() => member_at(rec, at, lead.get_size() as i64)
            .is_some_and(|m| m.get_metatype() == type_metatype::TYPE_UNION && m.get_name() == lead.get_name()),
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
