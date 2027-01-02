//! (kuna `structheadless`) A record whose first bytes a function never reads.
//!
//! # The gap
//!
//! `structsynth` requires an access at offset 0 before it believes a pointer
//! points at a record. A function that reads a record only past its first
//! member therefore keeps the pointee it had -- `void *` for a pointer known
//! only by its dereferences -- and every access costs two casts:
//!
//! ```text
//! unsigned int sub_53e7(void *a0)
//!   if ((dat_2b358) && (*(char *)((long)a0 + 0xb9)))
//!     v1 = *(unsigned int *)((long)a0 + 0xac);
//! ```
//!
//! `ls`'s `statx_to_stat` reads eighteen members of a `struct statx`, none of
//! them `stx_mask` at 0; `sort`'s key comparators read a `struct keyfield` from
//! `ignore` at 0x20 on. Over the 45 castbench binaries 1,238 parameters are
//! refused for this reason alone, against 1,716 accepted.
//!
//! # The rule
//!
//! A parameter read at two or more constant offsets none of which is zero is a
//! record when nothing outside the function gave the parameter its pointee
//! (`kuna_structsynth::pointee_is_given`) and it did not take a type its callers
//! state. Every other condition a parameter is held to still applies, and the
//! one `locals` adds for a partial view: no address is formed at or past the end
//! of every access (`kuna_structsynth::points_past`), since a record typed on the
//! accesses would spell that address as an element of a record array
//! (`&a0[1].field_0x0[0x14]`). The bytes before the first access become
//! array filler, exactly as a hole does. `any` (the default) applies it to
//! every function; `closed` only to one every caller of which is a known direct
//! call (`Funcdata::kuna_calleevote_closed`), which exists on x86-64 in a
//! whole-binary run alone.
//!
//! # Comparators
//!
//! A `qsort` or `bsearch` comparator reads the same members of both of its
//! parameters, and its contract declares both `const void *`. Outside the closed
//! set a headless parameter whose `(offset, width)` claims equal another
//! parameter's keeps its pointee ([`mirrors_a_sibling`]). Against DWARF the
//! headless parameters of x86-64 functions outside the closed set are 508 struct
//! pointers, 40 `void *` and 43 pointers to pointers; on 32-bit ARM, which has no
//! closed set, 1,384 struct pointers and 29 `void *`. The `void *` that remain
//! are callback cookies and opaque handles the function reads as a record.
//!
//! # A caller's reads
//!
//! The record is one function's partial view, and a caller may read the bytes it
//! leaves as filler -- most often the first member. Such a caller refuses the
//! record as a vote ([`reads_filler`]), and the vote falls back to the `void *`
//! the callee states without it ([`bare_pointer_for`]).
//!
//! # Why one more propagation pass
//!
//! `structsynth` reads the type lattice only once a propagation pass changed
//! nothing, and a function whose main loop ends on the pass that first typed it
//! is never offered. A record read at offset 0 gives the pointer-arithmetic
//! rules something to rewrite, so its function always iterates again; a headless
//! record gives them nothing, and 287 of the refused parameters sit in functions
//! that never iterate. Such a function asks for the one pass
//! `kuna_structsynth::wants_settle_pass` already asks for on behalf of a closed
//! lone field.

use kuna_base::error::{KunaError, KunaResult};
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::dtype::Datatype;
use crate::funcdata::Funcdata;

/// (kuna) Whether a record needs an access at offset 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StructHeadlessMode {
    /// Upstream `structsynth`: a record is read at offset 0.
    #[default]
    Off,
    /// A closed function's parameter may be a record read only past its start.
    Closed,
    /// Any function's parameter may, unless another parameter of a function
    /// whose callers are not all known is read the same way.
    Any,
}

impl StructHeadlessMode {
    /// Does the rule act at all?
    pub fn fires(self) -> bool {
        self != StructHeadlessMode::Off
    }

    /// Does the rule act outside the closed set?
    pub fn open(self) -> bool {
        self == StructHeadlessMode::Any
    }
}

/// (kuna) Parse `option structheadless off|closed|any`; the caller writes the live field.
pub struct OptionStructHeadless;

impl OptionStructHeadless {
    /// The option name.
    pub const NAME: &'static str = "structheadless";

    /// Parse + validate the value.
    pub fn apply(&self, p1: &str) -> KunaResult<(StructHeadlessMode, String)> {
        let mode = match p1 {
            "off" => StructHeadlessMode::Off,
            "closed" => StructHeadlessMode::Closed,
            "any" => StructHeadlessMode::Any,
            other => {
                return Err(KunaError::parse(format!(
                    "Unknown structheadless value: {other} (expected off|closed|any)"
                )))
            }
        };
        Ok((mode, format!("Headless record synthesis set to {p1}")))
    }
}

/// May `base`, carrying `ct`, be a record with no access at offset 0: a
/// parameter of a function whose callers are all known direct calls, or under
/// `any` of any function, that did not take the type those callers pass?  A
/// caller's `char **` read only at `argv[1]` and `argv[2]` is the vector, not a
/// record past its start.
pub(crate) fn admits(data: &Funcdata, base: VarnodeId, ct: &Datatype) -> bool {
    let mode = data.get_arch().struct_headless;
    mode.fires()
        && (mode.open() || data.kuna_calleevote_closed())
        && data.vbank().get(base).is_some_and(|v| v.is_input())
        && !crate::kuna_calleevote::took_stated_type(data, base, ct)
}

/// Is `layout`, a headless parameter's `(offset, width)` claims, also what
/// another parameter of the same function reads, in a function whose callers
/// are not all known?  That is a comparator's shape -- `qsort` and `bsearch`
/// hand it two elements and it reads the same members of both -- and its
/// contract declares both parameters `const void *`.
pub(crate) fn mirrors_a_sibling(
    data: &Funcdata,
    base: VarnodeId,
    layout: &[(kuna_base::types::intb, kuna_base::types::int4)],
    siblings: &[(VarnodeId, Vec<(kuna_base::types::intb, kuna_base::types::int4)>)],
) -> bool {
    !data.kuna_calleevote_closed() && siblings.iter().any(|(other, theirs)| *other != base && theirs == layout)
}

/// Does a declared call in `vn`'s value family -- one that returns the value or
/// takes it -- give the value a pointee, while `vote` is a callee's synthesized
/// record?  The declaration then outranks the recovery at the call site: `newgrp`
/// holds `getgrnam`'s `struct group *` and hands it to a function that reads the
/// group past its start, and `tail`'s `main` hands `getopt_long` the `char **argv`
/// it passes to a function reading only `argv[1]` and `argv[2]`; either callee's
/// own record would otherwise retype the variable.
pub(crate) fn yields_to_a_declared_pointer(data: &Funcdata, vn: VarnodeId, vote: &Datatype) -> bool {
    if !data.get_arch().struct_headless.fires() || !crate::kuna_structsynth::points_at_synthesized_record(vote) {
        return false;
    }
    let call = |op: crate::context::OpId| {
        data.obank()
            .get(op)
            .filter(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))
    };
    let family = crate::kuna_protoorder::value_family(data, vn);
    family.iter().filter_map(|&v| data.vbank().get(v).map(|n| (v, n))).any(|(v, node)| {
        let written = node.get_def().and_then(|d| {
            if call(d)?.get_out() != Some(v) {
                return None;
            }
            let fc = data.get_call_specs(data.get_call_specs_index(d)?);
            let proto = fc.proto();
            proto.is_output_locked().then(|| proto.get_output_type().cloned()).flatten()
        });
        written.is_some_and(|t| gives_a_pointee(&t))
            || node.descend_iter().any(|r| {
                let Some(o) = call(r) else { return false };
                if !(1..o.num_input()).any(|s| o.get_in(s) == Some(v)) {
                    return false;
                }
                let Some(i) = data.get_call_specs_index(r) else { return false };
                let fc = data.get_call_specs(i);
                (1..o.num_input()).filter(|&s| o.get_in(s) == Some(v)).any(|s| {
                    fc.proto().get_param(s - 1).is_some_and(|p| {
                        p.is_type_locked() && p.get_type().is_some_and(|t| gives_a_pointee(t))
                    })
                })
            })
    })
}

/// What a callee's headless record falls back to at a call site where the
/// record itself is refused: `prior`, the pointer the callee's parameter had
/// before the record replaced it, or `void *` when it had none.
///
/// A record a callee measured is its own partial view of what it was handed, and
/// the caller's reads through the same value can disagree with it -- five of
/// `fts_build`'s callees each read their own part of one `FTSENT`. Refused, the
/// vote said nothing, and a value the callee would have stated `void *` without
/// its record lost even that it is a pointer: `v21 = a0->field_0x0` became a
/// `long`. The fallback is what such a callee states when it declines the
/// record. It stands in for a headless record only: any other refused record
/// is one `off` refuses too, where the vote says nothing. A callee that held
/// its parameter as `unsigned char *` before the record states that, as it
/// would under `off`, and its caller keeps the type it would have had.
pub(crate) fn bare_pointer_for(
    data: &Funcdata,
    vote: &Datatype,
    prior: Option<std::rc::Rc<Datatype>>,
) -> Option<std::rc::Rc<Datatype>> {
    if !data.get_arch().struct_headless.fires() || !crate::kuna_structsynth::points_at_headless_record(vote) {
        return None;
    }
    if let Some(prior) = prior.filter(|p| p.get_size() == vote.get_size()) {
        return Some(prior);
    }
    let types = data.get_arch().types()?;
    let void = types.get_type_void().ok()?;
    types.get_type_pointer(vote.get_size(), void, vote.get_word_size().unwrap_or(1)).ok()
}

/// Does an access of `size` bytes at `off` land in bytes `vote`, a headless
/// record a callee measured, leaves as array filler?  The caller then
/// reads what the callee's partial view never claimed -- most often the
/// record's first member, which no headless record has -- and taking the record
/// would print the caller's `*a2` as `a2->field_0x0[0]`.
pub(crate) fn reads_filler(data: &Funcdata, vote: &Datatype, off: i64, size: kuna_base::types::int4) -> bool {
    use crate::dtype::type_metatype;
    if !data.get_arch().struct_headless.fires() || !crate::kuna_structsynth::points_at_headless_record(vote) {
        return false;
    }
    let Some(pt) = vote.get_ptr_to() else { return false };
    (0..pt.num_depend()).filter_map(|i| pt.get_field(i)).any(|f| {
        let lo = f.offset as i64;
        let filler = f.field_type.get_array_base().is_some_and(|b| b.get_metatype() == type_metatype::TYPE_UNKNOWN);
        filler && off < lo + f.field_type.get_size() as i64 && lo < off + size as i64
    })
}

/// Is `ct` a pointer to something -- a named record, a `char`, a `char *` --
/// that no synthesized record may replace?
pub(crate) fn gives_a_pointee(ct: &Datatype) -> bool {
    ct.get_ptr_to().is_some_and(|p| {
        !matches!(p.get_metatype(), crate::dtype::type_metatype::TYPE_VOID | crate::dtype::type_metatype::TYPE_UNKNOWN)
    }) && !crate::kuna_structsynth::points_at_synthesized_record(ct)
}

/// Does `vote`, a headless record, type as a plain word the member `member`
/// that a function loads and then reads through, under `closed`?  The record is
/// then another reader's partial view of the object, one that only moved or
/// compared the member, and taking it would declare the function's pointer an
/// integer: `tar`'s `wsnode_remove` copies `ws_head` as a word, and
/// `wordsplit_varexp`, which walks the list from it, took its record at the
/// call it makes and lost `int8 *` for `int8`.
pub(crate) fn types_a_pointer_as_a_word(data: &Funcdata, vote: &Datatype, member: &Datatype) -> bool {
    data.get_arch().struct_headless.fires()
        && data.get_arch().types().is_some_and(|t| minted_word(vote, member, t.get_size_of_pointer()))
}

/// Is `member` a pointer-width integer or undefined word of the record `vote`
/// points at, one `structsynth` minted from reads past its start?
fn minted_word(vote: &Datatype, member: &Datatype, ptr_size: kuna_base::types::int4) -> bool {
    use crate::dtype::type_metatype;
    crate::kuna_structsynth::points_at_headless_record(vote)
        && matches!(member.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN)
        && member.get_size() == ptr_size
}

/// The type input `slot` of the call `op` has without its cast, when `ct`, the
/// cast about to be put on it, is the one [`view_cast`] asks for: what the
/// caller passes, which `calleevote` states rather than the callee's own type.
pub(crate) fn view_cast_before(
    data: &mut Funcdata,
    op: crate::context::OpId,
    slot: kuna_base::types::int4,
    ct: &std::rc::Rc<Datatype>,
) -> Option<std::rc::Rc<Datatype>> {
    let o = data.obank().get(op).filter(|o| matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND))?;
    let vn = o.get_in(slot)?;
    let cur = data.vn_high_type_read_facing(vn, op);
    view_cast(data, op, slot, &cur).filter(|v| std::rc::Rc::ptr_eq(v, ct)).map(|_| cur)
}

/// The cast a call argument needs where the callee was recovered with a pointer
/// that C does not convert the argument to, one of the two to a record. Two
/// functions reading different members of one object hold two partial views of
/// it, and one that reads only its first words holds an array of them. The call
/// names the callee's.
///
/// The object is then accessed as two types, so the header marks the records
/// ([`viewed_records`]). That does not reach a plain pointer taken from a member:
/// `&a0->field_0x0` as a `long *` on one side and as an `int *` on the other still
/// lets a compiler reorder the accesses. Without a headless record, the two views
/// must hold the same kind of value wherever both hold one ([`views_agree`]); the
/// call keeps its type error otherwise.
pub(crate) fn view_cast(
    data: &Funcdata,
    op: crate::context::OpId,
    slot: kuna_base::types::int4,
    cur: &Datatype,
) -> Option<std::rc::Rc<Datatype>> {
    use crate::dtype::type_metatype::{TYPE_ARRAY, TYPE_CODE, TYPE_PTR, TYPE_STRUCT, TYPE_UNION, TYPE_VOID};
    if slot < 1 || cur.get_metatype() != TYPE_PTR {
        return None;
    }
    let vn = data.obank().get(op)?.get_in(slot)?;
    if data.vbank().get(vn).is_some_and(|v| v.is_constant() && v.get_offset() == 0) {
        return None;
    }
    let stated = crate::kuna_protoorder::stated_type_at(data, op, slot)?;
    let (want, have) = (stated.get_ptr_to()?, cur.get_ptr_to()?);
    let is = |metas: &[crate::dtype::type_metatype]| {
        metas.contains(&want.get_metatype()) || metas.contains(&have.get_metatype())
    };
    if !is(&[TYPE_STRUCT, TYPE_UNION]) || is(&[TYPE_VOID, TYPE_CODE]) || same_pointee(&want, &have) {
        return None;
    }
    let headless = data.get_arch().struct_headless.fires()
        && crate::kuna_structsynth::points_at_synthesized_record(&stated)
        && (crate::kuna_structsynth::points_at_headless_record(&stated)
            || crate::kuna_structsynth::points_at_headless_record(cur));
    let agree = views_agree(&want, &have, data.get_arch().private_registers);
    (headless || !is(&[TYPE_ARRAY]) && agree).then_some(stated)
}

fn same_pointee(a: &std::rc::Rc<Datatype>, b: &std::rc::Rc<Datatype>) -> bool {
    std::rc::Rc::ptr_eq(a, b)
        || crate::kuna_calltargettype::same_record(a, b)
        || a.type_order(b).is_ok_and(|o| o == 0)
}

/// The scalar of `ty` that holds the byte at `off`, and where it starts. `None`
/// for a byte no member holds, and the union itself for one inside a union.
fn scalar_at(
    ty: &std::rc::Rc<Datatype>,
    off: kuna_base::types::int4,
) -> Option<(std::rc::Rc<Datatype>, kuna_base::types::int4)> {
    use crate::dtype::type_metatype::{TYPE_ARRAY, TYPE_STRUCT};
    let (mut ty, mut start) = (std::rc::Rc::clone(ty), 0);
    loop {
        let (inner, at) = match ty.get_metatype() {
            TYPE_STRUCT => {
                let field = (0..).map_while(|i| ty.get_field(i)).find(|f| {
                    start + f.offset <= off && off < start + f.offset + f.field_type.get_size()
                })?;
                (std::rc::Rc::clone(&field.field_type), start + field.offset)
            }
            TYPE_ARRAY => {
                let element = ty.get_array_base()?;
                let size = element.get_size();
                if size < 1 {
                    return None;
                }
                let at = start + (off - start) / size * size;
                (element, at)
            }
            _ => return Some((ty, start)),
        };
        (ty, start) = (inner, at);
    }
}

/// Do two views of one object hold the same kind of value at every byte both hold
/// one at? A scalar stands for an array of itself. C lets a byte be read as any
/// type, and an integer as its signed or unsigned variant. With `halves`, integers of
/// different widths agree too: a Carmel function can store a long as two words that another
/// one reads as a long.
fn views_agree(a: &std::rc::Rc<Datatype>, b: &std::rc::Rc<Datatype>, halves: bool) -> bool {
    use crate::dtype::type_metatype::{TYPE_INT, TYPE_PTR, TYPE_STRUCT, TYPE_UINT, TYPE_UNION, TYPE_UNKNOWN, TYPE_VOID};
    let record = |t: &Datatype| matches!(t.get_metatype(), TYPE_STRUCT | TYPE_UNION);
    let end = match (record(a), record(b)) {
        (true, true) => a.get_size().min(b.get_size()),
        (true, false) => a.get_size(),
        _ => b.get_size(),
    };
    let at = |t: &std::rc::Rc<Datatype>, off| {
        if record(t) {
            return scalar_at(t, off);
        }
        let size = t.get_size().max(1);
        Some((std::rc::Rc::clone(t), off / size * size))
    };
    let integer = |t: &Datatype| matches!(t.get_metatype(), TYPE_INT | TYPE_UINT | TYPE_UNKNOWN);
    let mut off = 0;
    while off < end {
        let (Some((x, i)), Some((y, j))) = (at(a, off), at(b, off)) else {
            off += 1;
            continue;
        };
        let void = |t: &Datatype| t.get_ptr_to().is_some_and(|to| to.get_metatype() == TYPE_VOID);
        let same = x.get_size() == y.get_size()
            && i == j
            && (same_pointee(&x, &y)
                || integer(&x) && integer(&y)
                || x.get_metatype() == TYPE_PTR && y.get_metatype() == TYPE_PTR && (void(&x) || void(&y)));
        let byte = |t: &Datatype| t.get_size() == 1 && integer(t);
        if !same && !byte(&x) && !byte(&y) && !(halves && integer(&x) && integer(&y)) {
            return false;
        }
        off = (i + x.get_size().max(1)).min(j + y.get_size().max(1)).max(off + 1);
    }
    true
}

/// The names of the records `data` converts a call argument from or to, and of the
/// records they contain, which a pointer to a member reaches without them. One
/// object is accessed as two types, which C lets a compiler assume does not
/// happen, so the project header marks them.
pub fn viewed_records(data: &Funcdata) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    for to in data.kuna_view_casts().flatten().filter_map(|ty| ty.get_ptr_to()) {
        collect_records(&to, &mut names);
    }
    names.into_iter().collect()
}

fn collect_records(ty: &Datatype, names: &mut std::collections::BTreeSet<String>) {
    use crate::dtype::type_metatype::{TYPE_ARRAY, TYPE_STRUCT, TYPE_UNION};
    match ty.get_metatype() {
        TYPE_ARRAY => {
            if let Some(element) = ty.get_array_base() {
                collect_records(&element, names);
            }
        }
        TYPE_STRUCT | TYPE_UNION if names.insert(ty.get_name().to_string()) => {
            for field in (0..).map_while(|i| ty.get_field(i)) {
                collect_records(&field.field_type, names);
            }
        }
        _ => {}
    }
}

/// Do these offsets read as a record past its start: two or more, none of them
/// zero?
pub(crate) fn is_headless<'a>(mut offsets: impl Iterator<Item = &'a kuna_base::types::intb>) -> bool {
    let mut n = 0;
    offsets.all(|o| {
        n += 1;
        *o != 0
    }) && n >= 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dtype::{type_metatype, DatatypeKind, TypeField};
    use kuna_base::types::int4;
    use std::rc::Rc;

    #[test]
    fn option_parses_every_mode_and_rejects_anything_else() {
        assert_eq!(OptionStructHeadless.apply("off").unwrap().0, StructHeadlessMode::Off);
        assert_eq!(OptionStructHeadless.apply("closed").unwrap().0, StructHeadlessMode::Closed);
        assert_eq!(OptionStructHeadless.apply("any").unwrap().0, StructHeadlessMode::Any);
        assert!(OptionStructHeadless.apply("on").is_err());
        assert!(!StructHeadlessMode::Off.fires());
        assert!(StructHeadlessMode::Closed.fires());
        assert!(StructHeadlessMode::Any.fires());
        assert!(!StructHeadlessMode::Closed.open());
        assert!(StructHeadlessMode::Any.open());
        assert_eq!(StructHeadlessMode::default(), StructHeadlessMode::Off);
    }

    /// A comparator reads the same members of both elements it is handed; in a
    /// function whose callers are all known the same shape is two records of
    /// one kind, which the closed set already vouches for.
    #[test]
    fn a_parameter_read_like_its_sibling_is_a_comparator_only_outside_the_closed_set() {
        use kuna_base::address::Address;
        use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
        use std::rc::Rc;
        let mut manage = AddrSpaceManager::new();
        manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, 0, 1, 1));
        manage.insert_space(Rc::clone(&ram)).unwrap();
        let glb = Rc::new(crate::context::ArchContext::new(manage));
        let mut fd = Funcdata::new("by_link", "by_link", glb, Address::new(Rc::clone(&ram), 0x12b0), 0x1000_0000, 0).unwrap();
        let a = fd.new_varnode(8, &Address::new(Rc::clone(&ram), 0x2000), None);
        let b = fd.new_varnode(8, &Address::new(Rc::clone(&ram), 0x2008), None);
        let layout = vec![(8, 8), (0x14, 4)];
        let siblings = vec![(a, layout.clone()), (b, layout.clone())];
        assert!(mirrors_a_sibling(&fd, a, &layout, &siblings));
        assert!(!mirrors_a_sibling(&fd, a, &layout, &siblings[..1]), "a base is not its own sibling");
        let other = vec![(a, layout.clone()), (b, vec![(8, 8), (0x10, 4)])];
        assert!(!mirrors_a_sibling(&fd, a, &layout, &other));
        fd.kuna_set_calleevote_closed(true);
        assert!(!mirrors_a_sibling(&fd, a, &layout, &siblings));
    }

    fn ptr_to(ptrto: std::rc::Rc<Datatype>) -> Datatype {
        use crate::dtype::{sub_metatype, type_metatype, DatatypeKind};
        let mut p = Datatype::new(8, type_metatype::TYPE_PTR);
        p.submeta = sub_metatype::SUB_PTR;
        p.kind = DatatypeKind::Pointer { ptrto, spaceid: None, truncate: None, wordsize: 1 };
        p
    }

    /// A `char **` a caller passes, a `char *` and a declared record give their
    /// value a pointee no synthesized record may replace; `void *` and a record
    /// `structsynth` minted do not.
    #[test]
    fn a_declared_character_vector_gives_a_pointee_and_void_does_not() {
        use crate::dtype::{flags, type_metatype, DatatypeKind, TypeField};
        use std::rc::Rc;
        let mut ch = Datatype::new(1, type_metatype::TYPE_INT);
        ch.flags |= flags::chartype;
        let ch = Rc::new(ch);
        let charp = Rc::new(ptr_to(Rc::clone(&ch)));
        assert!(gives_a_pointee(&ptr_to(Rc::clone(&charp))));
        assert!(gives_a_pointee(&charp));
        let mut named = Datatype::new(0x20, type_metatype::TYPE_STRUCT);
        named.name = "group".to_string();
        assert!(gives_a_pointee(&ptr_to(Rc::new(named))));
        assert!(!gives_a_pointee(&ptr_to(Rc::new(Datatype::new(0, type_metatype::TYPE_VOID)))));
        let mut minted = Datatype::new(0x18, type_metatype::TYPE_STRUCT);
        minted.name = "struct_19".to_string();
        let field = |offset: i32| TypeField {
            ident: offset,
            offset,
            name: format!("field_0x{offset:x}"),
            field_type: Rc::new(Datatype::new(8, type_metatype::TYPE_INT)),
        };
        minted.kind = DatatypeKind::Struct { field: vec![field(8), field(0x10)], bitfield: Vec::new() };
        let minted = ptr_to(Rc::new(minted));
        assert!(!gives_a_pointee(&minted));
        assert!(crate::kuna_structsynth::points_at_headless_record(&minted));
        assert!(!gives_a_pointee(&Datatype::new(8, type_metatype::TYPE_INT)));

        // `ws_head` copied as a word by one headless reader is no member for a
        // function that walks the list from it; a declared record's word is its
        // own.
        let word = Datatype::new(8, type_metatype::TYPE_INT);
        assert!(minted_word(&minted, &word, 8));
        assert!(minted_word(&minted, &Datatype::new(8, type_metatype::TYPE_UNKNOWN), 8));
        assert!(!minted_word(&minted, &Datatype::new(4, type_metatype::TYPE_INT), 8));
        assert!(!minted_word(&minted, &charp, 8));
        let mut group = Datatype::new(0x20, type_metatype::TYPE_STRUCT);
        group.name = "group".to_string();
        assert!(!minted_word(&ptr_to(Rc::new(group)), &word, 8));
    }

    #[test]
    fn two_offsets_past_the_start_are_headless_and_one_or_a_zero_is_not() {
        assert!(is_headless([0x30, 0xac, 0xb9].iter()));
        assert!(is_headless([8, 0x10].iter()));
        assert!(!is_headless([0x18].iter()));
        assert!(!is_headless([0, 8].iter()));
        assert!(!is_headless([].iter()));
    }

    fn record(fields: &[(int4, &Rc<Datatype>)], size: int4) -> Rc<Datatype> {
        let mut t = Datatype::new(size, type_metatype::TYPE_STRUCT);
        t.name = format!("rec_{size}_{}", fields.len());
        let field = fields.iter().map(|(offset, ty)| TypeField::new(*offset, *offset, format!("f{offset}"), Rc::clone(ty)));
        t.kind = DatatypeKind::Struct { field: field.collect(), bitfield: Vec::new() };
        Rc::new(t)
    }

    fn array(of: &Rc<Datatype>, n: int4) -> Rc<Datatype> {
        let mut t = Datatype::new(of.get_size() * n, type_metatype::TYPE_ARRAY);
        t.kind = DatatypeKind::Array { arrayof: Rc::clone(of), arraysize: n };
        Rc::new(t)
    }

    #[test]
    fn views_agree_where_both_hold_the_same_kind_of_value() {
        let base = |size, meta| Rc::new(Datatype::new(size, meta));
        let (int, uint) = (base(4, type_metatype::TYPE_INT), base(4, type_metatype::TYPE_UINT));
        let (short, long) = (base(2, type_metatype::TYPE_INT), base(8, type_metatype::TYPE_INT));
        let float = base(4, type_metatype::TYPE_FLOAT);
        let filler = array(&base(1, type_metatype::TYPE_UNKNOWN), 4);
        let whole = record(&[(0, &int), (4, &uint), (8, &long)], 16);
        // Another view with filler for what it does not read, and signs of its own.
        assert!(views_agree(&whole, &record(&[(0, &uint), (4, &filler), (8, &long)], 16), false));
        // A shorter one, and a hole.
        assert!(views_agree(&whole, &record(&[(4, &int)], 8), false));
        // Values of another width, class or place.
        assert!(!views_agree(&whole, &record(&[(0, &long)], 8), false));
        assert!(views_agree(&whole, &record(&[(0, &long)], 8), true), "a long over two words");
        assert!(!views_agree(&whole, &record(&[(4, &float)], 8), true), "a float is no integer");
        assert!(!views_agree(&whole, &record(&[(0, &short)], 2), false));
        assert!(!views_agree(&whole, &record(&[(4, &float)], 8), false));
        assert!(!views_agree(&record(&[(0, &long)], 8), &record(&[(4, &long)], 12), false));
        // A scalar is an array of itself, over the whole record.
        let ints = record(&[(0, &int), (4, &uint), (8, &filler)], 12);
        assert!(views_agree(&int, &ints, false) && views_agree(&ints, &int, false));
        assert!(!views_agree(&int, &whole, false) && !views_agree(&whole, &int, false));
        assert!(!views_agree(&long, &ints, false) && !views_agree(&float, &ints, false));
        assert!(views_agree(&base(1, type_metatype::TYPE_INT), &whole, false));
        // Members of a member array and of a nested record.
        let inner = record(&[(0, &int), (4, &int)], 8);
        let nested = record(&[(0, &long), (8, &array(&inner, 2))], 24);
        assert!(views_agree(&nested, &record(&[(8, &array(&int, 4))], 24), false));
        assert!(!views_agree(&nested, &record(&[(0, &long), (8, &int), (12, &short)], 14), false));
        // Two pointers, by what they point at.
        let (ints, longs) = (ptr_to(Rc::clone(&int)), ptr_to(Rc::clone(&long)));
        let (a, b) = (record(&[(0, &Rc::new(ints))], 8), record(&[(0, &Rc::new(longs))], 8));
        let void = record(&[(0, &Rc::new(ptr_to(base(0, type_metatype::TYPE_VOID))))], 8);
        assert!(!views_agree(&a, &b, false));
        assert!(views_agree(&a, &void, false) && !views_agree(&a, &record(&[(0, &long)], 8), false));
        // A union may hold either.
        let mut either = Datatype::new(8, type_metatype::TYPE_UNION);
        either.name = "either".into();
        assert!(!views_agree(&whole, &Rc::new(either), false));

        let mut names = std::collections::BTreeSet::new();
        collect_records(&nested, &mut names);
        assert_eq!(names.into_iter().collect::<Vec<_>>(), [nested.get_name(), inner.get_name()]);
    }
}
