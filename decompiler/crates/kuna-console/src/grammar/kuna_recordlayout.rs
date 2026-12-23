//! (kuna) Record layout decorations: `_Alignas(N)`, `__attribute__((aligned(N)))`,
//! MSVC's `__declspec(align(N))` and `__attribute__((packed))` on a struct or
//! union and on its members, and a `_Pragma("pack(N)")` that opens the
//! declaration.
//!
//! The upstream grammar has no reading for them, and a header that states them
//! describes a record whose member offsets and size differ from the natural
//! layout `assignRawFields` computes: `struct Item { unsigned char tag;
//! _Alignas(16) unsigned int value; }` has `value` at 16 and size 32, not at 4
//! with size 8. A record that carries one is laid out here by C's rules and
//! installed verbatim ([`TypeFactory::set_fields_struct_raw`]): a member's
//! alignment is its type's, 1 when the record or the member is packed, and
//! raised to any alignment the member states; the record's alignment is the
//! largest of its members' and any it states; each member starts at the next
//! multiple of its alignment, and the size is rounded up to the record's. A
//! record with no decoration keeps the upstream path.
//!
//! A `__declspec(align(N))` sets what an `aligned(N)` in its place would, except
//! that one just before `struct` or `union` sets the record, as MSVC reads it. A
//! `_Pragma("pack(N)")` (`pack(push, N)` alike, `pack()` for none) caps the
//! alignment of every member of each record the declaration defines at N, as
//! GCC and Clang do; the record's own stated alignment still applies. A pack
//! that caps no member leaves the record on the upstream path. A record with
//! bitfields is refused under any pack, since GCC and Clang then drop the
//! padding that keeps a bitfield inside one unit of its type. One declaration
//! has no pack stack, so `pop` and named pushes are refused; the `--types`
//! loader follows a header's stack and states the pack in effect this way, or
//! `pack(0|8) <reason>` where the header leaves it open, which refuses a record
//! whose layout differs between the candidates.
//!
//! An `__attribute__` after the record's closing brace sets the record; an
//! `_Alignas` there aligns the declared object, as C reads it. A decoration on a
//! parameter, or on a record reference without a body once the record is
//! defined, sets no layout and is dropped.
//!
//! Where the layout has no reading, the declaration is refused instead of laid
//! out wrongly: a decorated record with bitfields, a decorated enum, `aligned`
//! with no value (the target's largest alignment), an alignment that is not a
//! power of two, GCC's `__alignof__` of a scalar (or an array of one) whose
//! preferred alignment differs from its alignment in a record, a record larger
//! than 2 GiB, a decoration on a record reference without a body before the
//! record is defined (clang lays the later definition out by it, GCC ignores
//! it), a decoration on any other declaration unless it is a typedef whose
//! alignment it leaves as it is, a `__declspec` other than `align`, bitfields in
//! a record under a pack, and a pack that would lower a member's stated alignment
//! (its own, or one a record type it holds states), which MSVC keeps. A refused
//! typedef drops the anonymous record it defined; a tagged one stays defined,
//! since its own layout is right.

use std::rc::Rc;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::{int4, uint4};
use kuna_decomp::dtype::{type_metatype, Datatype, TypeField};

use super::{CParse, PToken, TypeDeclarator};

/// The layout a record or a member states: the alignment it asks for (0 for
/// none), whether it is packed and, for a record, the largest alignment a
/// `#pragma pack(N)` in effect leaves each member (0 for none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) align: int4,
    pub(super) packed: bool,
    pub(super) pack: int4,
}

impl Layout {
    pub(super) fn is_plain(&self) -> bool {
        self.align == 0 && !self.packed && self.pack == 0
    }

    fn merge(self, other: Layout) -> Layout {
        Layout {
            align: self.align.max(other.align),
            packed: self.packed || other.packed,
            pack: self.pack.max(other.pack),
        }
    }

    /// The alignment a member of type alignment `natural` that states `own`
    /// takes in a record laid out by `self`. `#pragma pack` caps even an
    /// alignment the member states, as GCC and Clang do.
    fn member_alignment(&self, natural: int4, own: Layout) -> int4 {
        let natural = if self.packed || own.packed { 1 } else { natural.max(1) };
        let member = natural.max(own.align);
        if self.pack > 0 { member.min(self.pack) } else { member }
    }
}

/// Does `word` start a layout decoration?
pub(super) fn is_layout_word(word: &str) -> bool {
    matches!(word, "__attribute__" | "__attribute" | "_Alignas" | "alignas" | "__declspec" | "_Pragma")
}

/// Is `ty` a record aligned beyond what its members' types give it, or one
/// that holds such a record? That alignment was stated, by an attribute or a
/// `__declspec`, on the record or on a member.
fn raised_alignment(ty: &Rc<Datatype>) -> bool {
    if !matches!(ty.get_metatype(), type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION) {
        return false;
    }
    let members: Vec<Rc<Datatype>> = (0..)
        .map_while(|i| ty.get_field(i))
        .map(|field| {
            let mut member = field.field_type.clone();
            while let Some(element) = member.get_array_base() {
                member = element;
            }
            member
        })
        .collect();
    let natural = members.iter().map(|m| m.get_alignment()).max().unwrap_or(1);
    ty.get_alignment() > natural || members.iter().any(raised_alignment)
}

/// What the `_Pragma("pack(..)")` that opens a declaration says of each record
/// the declaration defines.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum PackPragma {
    #[default]
    None,
    /// Each member's alignment is capped at this.
    Pack(int4),
    /// One of these packs applies and the header does not say which, for the
    /// reason given: the `--types` loader states `pack(0|8) <reason>` for a
    /// pack an `#if` or the compiler decides. A record whose layout differs
    /// between them is refused.
    Either(Vec<int4>, String),
}

/// Read the string of a `_Pragma` (quotes included): `pack(N)` or
/// `pack(push, N)` for N of 1, 2, 4, 8 or 16, `pack()` or `pack(0)` for none,
/// and the loader's `pack(N|M..) <reason>`. One declaration has no stack to pop,
/// so the other forms are refused.
fn pack_pragma(text: &str) -> Result<PackPragma, String> {
    let inner = text.trim_matches('"').trim();
    let (args, tail) = inner
        .strip_prefix("pack")
        .map(str::trim_start)
        .and_then(|rest| rest.strip_prefix('('))
        .and_then(|rest| rest.split_once(')'))
        .ok_or_else(|| format!("Unsupported pragma: {inner}"))?;
    let (args, tail) = (args.trim(), tail.trim());
    if args.contains('|') {
        let packs: Option<Vec<int4>> = args.split('|').map(|n| n.trim().parse().ok()).collect();
        return match packs {
            Some(packs) if packs.iter().all(|n| matches!(n, 0 | 1 | 2 | 4 | 8 | 16)) => {
                Ok(PackPragma::Either(packs, tail.to_string()))
            }
            _ => Err(format!("Unsupported pragma: {inner}")),
        };
    }
    if !tail.is_empty() {
        return Err(format!("Unsupported pragma: {inner}"));
    }
    let args: Vec<&str> = args.split(',').map(str::trim).collect();
    let value = match args.as_slice() {
        [""] => "0",
        [n] | ["push", n] => n,
        _ => "",
    };
    match value.parse::<int4>() {
        Ok(0) => Ok(PackPragma::None),
        Ok(n @ (1 | 2 | 4 | 8 | 16)) => Ok(PackPragma::Pack(n)),
        _ if value.is_empty() || value.starts_with(|c: char| !c.is_ascii_digit()) => Err(format!(
            "#pragma pack({}) is not supported: it needs a pack stack one declaration does not have; state pack(N), pack(push, N) or pack()",
            args.join(", ")
        )),
        _ => Err(format!("#pragma pack takes 1, 2, 4, 8 or 16, not {value}")),
    }
}

/// Offsets, size and alignment of `members` laid out by C's rules under the
/// record's own `record` layout, at offset 0 for a union, or `None` for a
/// record larger than a type size can hold.
pub(super) fn lay_out(
    members: &[(Rc<Datatype>, Layout)],
    record: Layout,
    union: bool,
    flexible_tail: bool,
) -> Option<(Vec<int4>, int4, int4)> {
    let mut offsets = Vec::with_capacity(members.len());
    let (mut end, mut align) = (0i64, i64::from(record.align.max(1)));
    let flex_index = flexible_tail.then(|| members.len().saturating_sub(1));
    for (i, (ty, own)) in members.iter().enumerate() {
        let member = i64::from(record.member_alignment(ty.get_alignment(), *own));
        let offset = if union { 0 } else { round_up(end, member) };
        offsets.push(int4::try_from(offset).ok()?);
        if flex_index == Some(i) {
            end = end.max(offset);
        } else {
            end = end.max(offset + i64::from(ty.get_align_size()));
        }
        align = align.max(member);
    }
    Some((offsets, int4::try_from(round_up(end, align)).ok()?, int4::try_from(align).ok()?))
}

fn round_up(value: i64, align: i64) -> i64 {
    (value + align - 1) / align * align
}

impl<'a> CParse<'a> {
    /// Read the decorations at the lookahead into `out`.
    pub(super) fn layout_attributes(&mut self, out: &mut Layout) -> KunaResult<()> {
        self.decorations(out, true)
    }

    /// Read the `__attribute__`s after a record's closing brace, which set the
    /// record's type. An `_Alignas` there aligns the object the declaration
    /// declares, so it is left to the declaration or the member.
    pub(super) fn record_attributes(&mut self, out: &mut Layout) -> KunaResult<()> {
        self.decorations(out, false)
    }

    fn decorations(&mut self, out: &mut Layout, alignas: bool) -> KunaResult<()> {
        loop {
            let word = match self.peek()? {
                PToken::Identifier(s) if is_layout_word(s) && (alignas || s.starts_with("__attribute")) => s.clone(),
                _ => return Ok(()),
            };
            if word == "_Pragma" {
                return self.layout_error("A #pragma pack inside a declaration is not supported");
            }
            self.next()?;
            self.expect_punct(b'(')?;
            if matches!(word.as_str(), "_Alignas" | "alignas") {
                let align = self.alignment_value()?;
                self.expect_punct(b')')?;
                out.align = out.align.max(align);
                continue;
            }
            if word == "__declspec" {
                self.declspec(out)?;
                continue;
            }
            self.expect_punct(b'(')?;
            loop {
                match self.next()? {
                    PToken::Identifier(a) if a == "packed" || a == "__packed__" => out.packed = true,
                    PToken::Identifier(a) if a == "aligned" || a == "__aligned__" => {
                        if !matches!(self.peek()?, PToken::Punct(b'(')) {
                            return self.layout_error("aligned without a value takes the target's largest alignment, which is not known here");
                        }
                        self.next()?;
                        let align = self.alignment_value()?;
                        self.expect_punct(b')')?;
                        out.align = out.align.max(align);
                    }
                    PToken::Identifier(a) => return self.layout_error(&format!("Unsupported attribute: {a}")),
                    _ => return self.syntax_error(),
                }
                match self.next()? {
                    PToken::Punct(b',') => continue,
                    PToken::Punct(b')') => break,
                    _ => return self.syntax_error(),
                }
            }
            self.expect_punct(b')')?;
        }
    }

    /// Decorations among the specifiers of a declaration or a member, into
    /// `layout`. MSVC aligns the record a `__declspec(align(N))` just before
    /// `struct` or `union` introduces, so that one sets the record instead.
    pub(super) fn specifier_layout(&mut self, layout: &mut Layout) -> KunaResult<()> {
        let declspec = matches!(self.peek()?, PToken::Identifier(s) if s == "__declspec");
        let mut own = Layout::default();
        self.layout_attributes(&mut own)?;
        if declspec && matches!(self.peek()?, PToken::Struct | PToken::Union) {
            self.pending_record = own.merge(self.pending_record);
        } else {
            *layout = own.merge(*layout);
        }
        Ok(())
    }

    /// The entries of an MSVC `__declspec(..)` after its `(`: `align(N)` aligns
    /// as `aligned(N)` does, and any other entry is refused.
    fn declspec(&mut self, out: &mut Layout) -> KunaResult<()> {
        loop {
            match self.next()? {
                PToken::Punct(b')') => return Ok(()),
                PToken::Identifier(a) if a == "align" => {
                    self.expect_punct(b'(')?;
                    let align = self.alignment_value()?;
                    self.expect_punct(b')')?;
                    out.align = out.align.max(align);
                }
                PToken::Identifier(a) => return self.layout_error(&format!("Unsupported declspec: {a}")),
                _ => return self.syntax_error(),
            }
        }
    }

    /// (kuna) The `_Pragma("pack(..)")` operators that open a declaration: every
    /// record the declaration defines is laid out under the last one.
    pub(super) fn leading_pragmas(&mut self) -> KunaResult<()> {
        while matches!(self.peek()?, PToken::Identifier(s) if s == "_Pragma") {
            self.next()?;
            self.expect_punct(b'(')?;
            self.pragma_operand = true;
            let operand = self.next();
            self.pragma_operand = false;
            let PToken::StringLiteral(text) = operand? else {
                return self.syntax_error();
            };
            self.expect_punct(b')')?;
            match pack_pragma(&text) {
                Ok(pack) => self.record_pack = pack,
                Err(msg) => return self.layout_error(&msg),
            }
        }
        Ok(())
    }

    /// The pack a record of members `declist` and own decorations `record` is
    /// laid out under: the declaration's, or 0 where it caps no member, which
    /// leaves the natural layout. Under [`PackPragma::Either`] the record is
    /// refused unless no candidate caps a member. A record with bitfields is
    /// refused under any pack: GCC and Clang then drop the padding that keeps a
    /// bitfield inside one unit of its type, even where the pack caps nothing.
    pub(super) fn pack_for_record(&mut self, declist: &[(TypeDeclarator, Layout)], record: Layout) -> KunaResult<int4> {
        let (packs, reason) = match self.record_pack.clone() {
            PackPragma::None => return Ok(0),
            PackPragma::Pack(pack) => (vec![pack], None),
            PackPragma::Either(packs, reason) => (packs, Some(reason)),
        };
        let bitfields = declist.iter().any(|(decl, _)| decl.get_num_bits() != 0);
        if bitfields && packs.iter().any(|p| *p > 0) {
            return self.layout_error(&match reason {
                None => "A record with bitfields under #pragma pack is not supported".to_string(),
                Some(reason) => format!("{reason}, and this record's bitfields are laid out differently under each"),
            });
        }
        let mut capping = Vec::new();
        for pack in packs.into_iter().filter(|p| *p > 0) {
            if self.pack_caps(declist, Layout { pack, ..record })? {
                capping.push(pack);
            }
        }
        match (capping.as_slice(), reason) {
            ([], _) => Ok(0),
            ([pack], None) => Ok(*pack),
            (_, reason) => self.layout_error(&format!(
                "{}, and this record's layout depends on which pack applies",
                reason.unwrap_or_default()
            )),
        }
    }

    /// Does `#pragma pack(record.pack)` lower the alignment of any member of
    /// `declist`? A member whose type does not build is left to the layout to
    /// refuse. A member whose stated alignment the pack would lower is refused:
    /// GCC and Clang cap it, MSVC keeps it.
    pub(super) fn pack_caps(&mut self, declist: &[(TypeDeclarator, Layout)], record: Layout) -> KunaResult<bool> {
        let unpacked = Layout { pack: 0, ..record };
        let mut caps = false;
        for (decl, own) in declist {
            let Ok(mut ty) = decl.build_type(self.factory, &self.org) else { return Ok(true) };
            while let Some(element) = ty.get_array_base() {
                ty = element;
            }
            if unpacked.member_alignment(ty.get_alignment(), *own) <= record.pack {
                continue;
            }
            caps = true;
            let stated = if raised_alignment(&ty) { own.align.max(ty.get_alignment()) } else { own.align };
            if stated > record.pack {
                return self.layout_error(&format!(
                    "#pragma pack({}) over a member aligned to {stated} is not supported: GCC and Clang lower its alignment, MSVC keeps it",
                    record.pack
                ));
            }
        }
        Ok(caps)
    }

    /// The reason a member declarator of a record is refused: a flexible or
    /// zero-length array is named for where it stands.
    pub(super) fn record_declarator_error(decl: &TypeDeclarator, union: bool, last: bool) -> &'static str {
        match (decl.is_flexible_array(), union, last) {
            (true, true, _) => "A flexible or zero-length array member cannot be in a union",
            (true, false, false) => "A flexible or zero-length array must be a struct's last member",
            (_, true, _) => "Invalid union declarator",
            (_, false, _) => "Invalid structure declarator",
        }
    }

    /// The alignment `aligned(..)` or `_Alignas(..)` states: a power of two, or
    /// the alignment of a type named directly or through `_Alignof(..)`. GCC's
    /// `__alignof__` is a type's preferred alignment, which on i386 is 8 for a
    /// `long long` (or an array of them) a record aligns to 4, so it is refused
    /// where the two differ.
    fn alignment_value(&mut self) -> KunaResult<int4> {
        let value = match self.peek()? {
            PToken::Number(_) => match self.next()? {
                PToken::Number(n) => i64::try_from(n).unwrap_or(i64::MAX),
                _ => unreachable!(),
            },
            PToken::Identifier(s) if matches!(s.as_str(), "__alignof__" | "__alignof" | "_Alignof" | "alignof") => {
                let preferred = s.starts_with("__");
                self.next()?;
                self.expect_punct(b'(')?;
                let ty = self.alignment_type()?;
                self.expect_punct(b')')?;
                let mut base = Rc::clone(&ty);
                while let Some(element) = base.get_array_base() {
                    base = element;
                }
                let scalar = !matches!(base.get_metatype(), type_metatype::TYPE_STRUCT | type_metatype::TYPE_UNION);
                if preferred && scalar && base.get_size() <= 8 && base.get_size() > base.get_alignment() {
                    return self.layout_error("__alignof__ of this type is its preferred alignment, which a record does not use here");
                }
                ty.get_alignment() as i64
            }
            _ => self.alignment_type()?.get_alignment() as i64,
        };
        if value < 0 || value > 1 << 28 || value & (value - 1).max(0) != 0 {
            return self.layout_error("An alignment must be a power of two");
        }
        Ok(value as int4)
    }

    fn alignment_type(&mut self) -> KunaResult<Rc<Datatype>> {
        let saved = self.declaration_layout;
        let dec = self.parameter_declaration();
        self.declaration_layout = saved;
        dec?.build_type(self.factory, &self.org)
    }

    pub(super) fn layout_error<T>(&mut self, msg: &str) -> KunaResult<T> {
        self.set_error(msg);
        Err(KunaError::parse(self.lasterror.clone()))
    }

    /// A struct or union whose members or own `record` decorations change the
    /// natural layout, completed like [`CParse::new_struct`] completes one.
    pub(super) fn new_laid_out_record(
        &mut self,
        is_struct: bool,
        ident: &str,
        declist: Vec<(TypeDeclarator, Layout)>,
        record: Layout,
    ) -> KunaResult<Rc<Datatype>> {
        let union = !is_struct;
        let (anonymous, res) = if ident.is_empty() {
            let (name, shell) = self.new_anonymous_record(union)?;
            (Some(name), shell)
        } else if union {
            (None, self.old_union(ident)?)
        } else {
            (None, self.old_struct(ident)?)
        };
        match self.complete_laid_out(&res, union, &declist, record) {
            Ok(completed) => match anonymous {
                Some(name) => self.finish_anonymous_record(completed, name),
                None => Ok(completed),
            },
            Err(err) => {
                if self.lasterror.is_empty() {
                    self.set_error(err.explain());
                }
                self.abandon_record(ident, &res)
            }
        }
    }

    /// Complete the record `res` from members whose decorations, or the
    /// record's own `record`, change the natural layout.
    pub(super) fn complete_laid_out(
        &mut self,
        res: &Rc<Datatype>,
        union: bool,
        declist: &[(TypeDeclarator, Layout)],
        record: Layout,
    ) -> KunaResult<Rc<Datatype>> {
        let flexible_tail = !union && declist.last().is_some_and(|(decl, _)| decl.is_flexible_array());
        let mut members = Vec::with_capacity(declist.len());
        let mut flags: uint4 = if flexible_tail { kuna_decomp::dtype::flags::variable_length } else { 0 };
        for (i, (decl, own)) in declist.iter().enumerate() {
            let is_flex = flexible_tail && i + 1 == declist.len();
            let valid = if is_flex { decl.is_valid_flexible()? } else { decl.is_valid()? };
            if !valid {
                return self.layout_error(Self::record_declarator_error(decl, union, i + 1 == declist.len()));
            }
            if decl.get_num_bits() != 0 {
                return self.layout_error(if record.pack > 0 {
                    "A record with bitfields under #pragma pack is not supported"
                } else {
                    "A packed or aligned record with bitfields is not supported"
                });
            }
            let ty = decl.build_type(self.factory, &self.org)?;
            let mut base = Rc::clone(&ty);
            while let Some(element) = base.get_array_base() {
                base = element;
            }
            if base.is_incomplete() || base.get_metatype() == type_metatype::TYPE_VOID {
                return self.layout_error("Record field has incomplete by-value type");
            }
            if union && decl.get_identifier().is_empty() {
                return self.layout_error("Bad field name for union");
            }
            if ty.has_bitfields() {
                flags |= kuna_decomp::dtype::flags::has_bitfields;
            }
            members.push((ty, *own));
        }
        let Some((offsets, size, align)) = lay_out(&members, record, union, flexible_tail) else {
            return self.layout_error("A record larger than 2 GiB is not supported");
        };
        let fields: Vec<TypeField> = declist
            .iter()
            .zip(members)
            .zip(offsets)
            .enumerate()
            .map(|(i, (((decl, _), (ty, _)), offset))| {
                let ident = if union { i as int4 } else { offset };
                TypeField::new(ident, offset, decl.get_identifier(), ty)
            })
            .collect();
        let done = if union {
            self.factory.set_fields_union_raw(res, fields, size, align)
        } else {
            self.factory.set_fields_struct_raw(res, fields, Vec::new(), size, align, flags)
        };
        done.or_else(|err| self.layout_error(err.explain()))
    }

    /// A declaration-level decoration is only kept on a typedef whose alignment
    /// it leaves as it is.
    pub(super) fn check_declaration_layout(&mut self, typedef: Option<&Rc<Datatype>>) -> KunaResult<()> {
        let layout = std::mem::take(&mut self.declaration_layout);
        if layout.is_plain() {
            return Ok(());
        }
        match typedef {
            Some(ct) if !layout.packed && (layout.align == 0 || layout.align == ct.get_alignment()) => Ok(()),
            _ => self.layout_error("Alignment or packing applies to a record or its members, not to this declaration"),
        }
    }
}

pub(super) fn merged(shared: Layout, own: Layout) -> Layout {
    shared.merge(own)
}

#[cfg(test)]
mod tests;
