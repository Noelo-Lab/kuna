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
//! `undefined1` filler, exactly as a hole does. `any` (the default) applies it to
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
    let family = crate::kuna_protoorder::value_family(data, vn);
    family.iter().filter_map(|&v| data.vbank().get(v).map(|n| (v, n))).any(|(v, node)| {
        let written = node.get_def().and_then(|d| {
            let fc = data.get_call_specs(data.get_call_specs_index(d)?);
            let proto = fc.proto();
            (proto.is_output_locked() && data.obank().get(d)?.get_out() == Some(v))
                .then(|| proto.get_output_type().cloned())
                .flatten()
        });
        written.is_some_and(|t| gives_a_pointee(&t))
            || node.descend_iter().any(|r| {
                let Some(o) = data.obank().get(r) else { return false };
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
    types.get_type_pointer(vote.get_size(), void, 1).ok()
}

/// Does an access of `size` bytes at `off` land in bytes `vote`, a headless
/// record a callee measured, leaves as `undefined1` filler?  The caller then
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
        let filler = f.field_type.get_array_base().is_some_and(|b| {
            b.get_size() == 1 && b.get_metatype() == type_metatype::TYPE_UNKNOWN
        });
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

/// The synthesized records the callees `base` is handed to whole state for it:
/// other views of the object `base` points at.
pub(crate) fn forwarded_views(data: &Funcdata, base: VarnodeId) -> Vec<std::rc::Rc<Datatype>> {
    use kuna_num::opcodes::OpCode;
    let Some(v) = data.vbank().get(base) else { return Vec::new() };
    let mut views: Vec<std::rc::Rc<Datatype>> = Vec::new();
    for r in v.descend_iter() {
        let Some(o) = data.obank().get(r) else { continue };
        if !matches!(o.code(), OpCode::CPUI_CALL | OpCode::CPUI_CALLIND) {
            continue;
        }
        for slot in (1..o.num_input()).filter(|&s| o.get_in(s) == Some(base)) {
            let Some(ct) = crate::kuna_protoorder::stated_type_at(data, r, slot) else { continue };
            if !crate::kuna_structsynth::points_at_synthesized_record(&ct) {
                continue;
            }
            let Some(record) = ct.get_ptr_to() else { continue };
            if !views.iter().any(|w| std::rc::Rc::ptr_eq(w, &record)) {
                views.push(record);
            }
        }
    }
    views
}

/// The value behind `vn` when `vn` is the output of a cast [`view_cast`] put
/// at a call: what the caller passes, not the callee's record it is cast to.
pub(crate) fn behind_view_cast(data: &Funcdata, vn: VarnodeId) -> Option<VarnodeId> {
    use kuna_num::opcodes::OpCode;
    if !data.get_arch().struct_headless.fires() {
        return None;
    }
    let def = data.obank().get(data.vbank().get(vn)?.get_def()?)?;
    if def.code() != OpCode::CPUI_CAST {
        return None;
    }
    let out = data.vbank().get(vn)?.get_type();
    let input = def.get_in(0)?;
    let from = data.vbank().get(input)?.get_type();
    (crate::kuna_structsynth::points_at_synthesized_record(out)
        && from.get_metatype() == crate::dtype::type_metatype::TYPE_PTR
        && !std::rc::Rc::ptr_eq(out, from))
    .then_some(input)
}

/// The cast a call argument needs where the callee states a synthesized record
/// the argument is not, one of the two a headless record: a pointer to another
/// record, or to anything but `void`, does not convert to it implicitly in C.
/// A caller's own record takes in the members of the callee's view
/// ([`forwarded_views`]), but the callee keeps its narrower view, so the call
/// still names the callee's record.
pub(crate) fn view_cast(
    data: &Funcdata,
    op: crate::context::OpId,
    slot: kuna_base::types::int4,
    cur: &Datatype,
) -> Option<std::rc::Rc<Datatype>> {
    use crate::dtype::type_metatype;
    if !data.get_arch().struct_headless.fires() || slot < 1 {
        return None;
    }
    let stated = crate::kuna_protoorder::stated_type_at(data, op, slot)?;
    if !crate::kuna_structsynth::points_at_synthesized_record(&stated) || cur.get_metatype() != type_metatype::TYPE_PTR {
        return None;
    }
    if !crate::kuna_structsynth::points_at_headless_record(&stated) && !crate::kuna_structsynth::points_at_headless_record(cur) {
        return None;
    }
    let (want, have) = (stated.get_ptr_to()?, cur.get_ptr_to()?);
    let same = std::rc::Rc::ptr_eq(&want, &have) || want.type_order(&have).is_ok_and(|o| o == 0);
    (!same && !matches!(have.get_metatype(), type_metatype::TYPE_VOID)).then_some(stated)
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
}
