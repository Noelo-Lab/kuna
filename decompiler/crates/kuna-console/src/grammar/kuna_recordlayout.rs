//! (kuna) Record layout decorations: `_Alignas(N)`, `__attribute__((aligned(N)))`
//! and `__attribute__((packed))` on a struct or union and on its members.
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
//! it), and a decoration on any other declaration unless it is a typedef whose
//! alignment it leaves as it is. A refused typedef drops the anonymous record it
//! defined; a tagged one stays defined, since its own layout is right.

use std::rc::Rc;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::{int4, uint4};
use kuna_decomp::dtype::{type_metatype, Datatype, TypeField};

use super::{CParse, PToken, TypeDeclarator};

/// The layout a record or a member states: the alignment it asks for (0 for
/// none) and whether it is packed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) align: int4,
    pub(super) packed: bool,
}

impl Layout {
    pub(super) fn is_plain(&self) -> bool {
        self.align == 0 && !self.packed
    }

    fn merge(self, other: Layout) -> Layout {
        Layout { align: self.align.max(other.align), packed: self.packed || other.packed }
    }
}

/// Does `word` start a layout decoration?
pub(super) fn is_layout_word(word: &str) -> bool {
    matches!(word, "__attribute__" | "__attribute" | "_Alignas" | "alignas")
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
        let packed = record.packed || own.packed;
        let natural = if packed { 1 } else { ty.get_alignment().max(1) };
        let member = i64::from(natural.max(own.align));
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
            self.next()?;
            self.expect_punct(b'(')?;
            if matches!(word.as_str(), "_Alignas" | "alignas") {
                let align = self.alignment_value()?;
                self.expect_punct(b')')?;
                out.align = out.align.max(align);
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
                return self.layout_error(if union { "Invalid union declarator" } else { "Invalid structure declarator" });
            }
            if decl.get_num_bits() != 0 {
                return self.layout_error("A packed or aligned record with bitfields is not supported");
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
