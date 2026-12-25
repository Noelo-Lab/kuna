//! (kuna `typerecords`) Each type a `decompile-project` header defines, as a
//! record: the name the header defines it under, what it is, its size and
//! alignment, the C the header prints for it, and its fields or named values.
//!
//! The walk is the header's own ([`PrintC::doc_type_definitions`]): the
//! factory's types in dependency order, then name order, each defined once
//! under its sanitized name. A type the header leaves out (a core type, an
//! opaque structure, a second definition of one name) has no record. The
//! definition is the header's text for that type alone, without the forward
//! declaration block.
//!
//! [`PrintC::doc_type_definitions`]: crate::printc::PrintC::doc_type_definitions

use std::collections::HashSet;
use std::rc::Rc;

use crate::architecture::Architecture;
use crate::dtype::{type_metatype, Datatype, DatatypeKind};
use crate::printc::{
    c_type_definition_name, compose_enum_body, compose_type_body, compose_typedef_line, field_decl_text,
    sanitize_type_name, RealTypeCtx,
};

/// One type the header defines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRecord {
    /// The type's id in the factory.
    pub id: u64,
    /// The name the header defines it under.
    pub name: String,
    /// What it is.
    pub kind: TypeKind,
    /// Its size in bytes.
    pub size: i32,
    /// Its alignment in bytes.
    pub alignment: i32,
    /// The C the header prints for it.
    pub definition: String,
    /// A structure's or union's fields, in layout order. Bit-fields are not
    /// among them.
    pub fields: Vec<FieldRecord>,
    /// How many bit-fields a structure has.
    pub bit_fields: usize,
    /// An enumeration's named values, in value order.
    pub values: Vec<ValueRecord>,
}

/// What a [`TypeRecord`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    /// A structure.
    Struct,
    /// A union.
    Union,
    /// An enumeration.
    Enum,
    /// A name for another type, of this class.
    Typedef(Class),
}

/// The class of the type a typedef names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Another typedef, which the header defines by its own name.
    Named,
    /// `void`.
    Void,
    /// A boolean.
    Bool,
    /// An integer or character.
    Integer,
    /// A floating-point number.
    Float,
    /// A structure or union.
    Composite,
    /// An enumeration.
    Enum,
    /// A pointer.
    Pointer,
    /// An array.
    Array,
    /// Code: a function's type.
    Function,
    /// Anything else, an untyped word (`undefined4`) included.
    Other,
}

/// A field of a structure or union.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldRecord {
    /// The name the header prints for it.
    pub name: String,
    /// Its byte offset in the type.
    pub offset: i32,
    /// Its size in bytes.
    pub size: i32,
    /// The header's spelling of its type.
    pub type_text: String,
}

/// A named value of an enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueRecord {
    /// The name the header prints for it.
    pub name: String,
    /// Its value: sign-extended from the enumeration's size when the
    /// enumeration is signed, as the header prints it.
    pub value: i128,
}

/// Every type the project header of `arch` defines, in the header's order.
pub fn records(arch: &Architecture) -> Vec<TypeRecord> {
    let order = crate::kuna_structsynth::ledger::in_name_order(arch.types_impl().dependent_order());
    records_of(&order, RealTypeCtx::from_arch(arch, crate::kuna_lang::OutLang::C))
}

/// [`records`] over an already ordered type list, as
/// [`render_type_definitions`](crate::printc::render_type_definitions) walks
/// it.
pub(crate) fn records_of(order: &[Rc<Datatype>], rt: RealTypeCtx) -> Vec<TypeRecord> {
    let composite = |ct: &Rc<Datatype>| matches!(&ct.kind, DatatypeKind::Struct { .. } | DatatypeKind::Union { .. });
    // The header's forward declarations claim each composite tag's name, so a
    // typedef of the same name is that declaration and gets no definition.
    let tags: HashSet<String> = order
        .iter()
        .filter(|ct| composite(ct) && ct.get_typedef().is_none())
        .filter_map(|ct| c_type_definition_name(ct).map(|name| name.into_owned()))
        .collect();
    let mut defined: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for ct in order {
        let Some(name) = c_type_definition_name(ct).map(|name| name.into_owned()) else { continue };
        let (kind, definition) = if let Some(base) = ct.get_typedef() {
            if tags.contains(&name) || !defined.insert(name.clone()) {
                continue;
            }
            (TypeKind::Typedef(class_of(base)), compose_typedef_line(base, &name, rt.clone()))
        } else if composite(ct) {
            if ct.is_incomplete() || !defined.insert(name.clone()) {
                continue;
            }
            let kind = if matches!(&ct.kind, DatatypeKind::Union { .. }) { TypeKind::Union } else { TypeKind::Struct };
            (kind, compose_type_body(ct, &name, rt.clone()))
        } else if ct.is_enum_type() {
            if tags.contains(&name) || !defined.insert(name.clone()) {
                continue;
            }
            (TypeKind::Enum, compose_enum_body(ct, &name))
        } else {
            continue;
        };
        out.push(TypeRecord {
            id: ct.get_id(),
            name,
            kind,
            size: ct.get_size(),
            alignment: ct.get_alignment(),
            definition,
            fields: fields_of(ct, &rt),
            bit_fields: match &ct.kind {
                DatatypeKind::Struct { bitfield, .. } => bitfield.len(),
                _ => 0,
            },
            values: values_of(ct),
        });
    }
    out
}

fn fields_of(ct: &Rc<Datatype>, rt: &RealTypeCtx) -> Vec<FieldRecord> {
    let fields = match &ct.kind {
        DatatypeKind::Struct { field, .. } | DatatypeKind::Union { field } => field,
        _ => return Vec::new(),
    };
    let rt = rt.clone().for_type_definition();
    fields
        .iter()
        .map(|f| {
FieldRecord {
                name: sanitize_type_name(&f.name).into_owned(),
                offset: f.offset,
                size: f.field_type.get_size(),
                type_text: field_decl_text(&f.field_type, "", rt.clone()),
            }
        })
        .collect()
}

fn values_of(ct: &Rc<Datatype>) -> Vec<ValueRecord> {
    let Some(names) = ct.as_enum_namemap() else { return Vec::new() };
    let size = ct.get_size();
    let signed = ct.get_metatype() == type_metatype::TYPE_INT && size > 0 && size <= 8;
    names
        .iter()
        .map(|(&value, name)| ValueRecord {
            name: sanitize_type_name(name).into_owned(),
            value: if signed {
                i128::from(kuna_base::address::sign_extend(value as i64, size * 8 - 1))
            } else {
                i128::from(value)
            },
        })
        .collect()
}

fn class_of(ct: &Datatype) -> Class {
    if ct.get_typedef().is_some() {
        return Class::Named;
    }
    match &ct.kind {
        DatatypeKind::Void => Class::Void,
        DatatypeKind::Struct { .. } | DatatypeKind::Union { .. } => Class::Composite,
        DatatypeKind::Enum { .. } => Class::Enum,
        DatatypeKind::Pointer { .. } => Class::Pointer,
        DatatypeKind::Array { .. } => Class::Array,
        DatatypeKind::Code { .. } => Class::Function,
        _ => match ct.get_metatype() {
            type_metatype::TYPE_BOOL => Class::Bool,
            type_metatype::TYPE_INT | type_metatype::TYPE_UINT => Class::Integer,
            type_metatype::TYPE_FLOAT => Class::Float,
            _ => Class::Other,
        },
    }
}

#[cfg(test)]
mod tests;
