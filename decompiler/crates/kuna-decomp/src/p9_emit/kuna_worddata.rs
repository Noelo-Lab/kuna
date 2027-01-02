//! (kuna) C for DATA words without a declared type, on a target of
//! [`crate::kuna_wordc`].
//!
//! The functions of a program, printed one by one, can read such a word at
//! several types and widths, but a fixed address can hold only one object. So
//! each word a function reads or writes alone is an `unsigned int`, named by
//! its label or its address, and an access of another type goes through a
//! pointer to it. A wider access is not one object: it can overlap words that
//! other functions name. It goes through a pointer with the numeric address.
//!
//! All of them are volatile. The target's compiler does not consider that a
//! numeric address can be that of an object, and would keep the value of a word
//! in a register across a wider store to it.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{OpId, VarnodeId};
use crate::dtype::{type_metatype, Datatype, TypeFactory};
use crate::funcdata::Funcdata;
use crate::kuna_typequal::{qualified_type, VOLATILE};

const WORD: i32 = 2;

pub(crate) struct Access {
    /// The object of the word, or the numeric address.
    pub base: String,
    /// The word's type, when `base` is an object.
    pub object: Option<Rc<Datatype>>,
    /// The type to access it at through a pointer, unless the object has it.
    pub view: Option<Rc<Datatype>>,
    /// The signed type that a use reads the unsigned object as. C converts it at an
    /// assignment, and the value written to it.
    pub sign: Option<Rc<Datatype>>,
}

/// The type of each object declared here.
pub fn object_type(arch: &Architecture) -> Option<Rc<Datatype>> {
    let word = arch.types_impl().get_base(WORD, type_metatype::TYPE_UINT).ok()?;
    Some(qualified_type(word, VOLATILE))
}

/// The label that names exactly the word at `loc`, which has no declared type.
pub(crate) fn label(fd: &Funcdata, loc: &Address) -> Option<String> {
    let context = fd.get_arch();
    let symbol = context.query_container_global(loc, 1, &Address::new_invalid())?;
    if symbol.is_type_locked() || context.global_symbol_extent(loc)? != (loc.get_offset(), WORD) {
        return None;
    }
    let (name, _, _, scopes) = context.name_for_global_varnode_scoped(loc, 1, &Address::new_invalid())?;
    scopes.is_empty().then_some(name)
}

/// Does the function also access part of the `size` bytes at `loc` of a declared
/// object, or more than them, at once? The target's compiler can then keep the
/// old value in a register, or move a read past the other write, even when both
/// go through the object's name. Qualify such a use, not the object: another
/// function may use its declared type, and a streamed export need not have seen
/// that function yet.
pub(super) fn overlapped(fd: &Funcdata, arch: &Architecture, loc: &Address, size: i32) -> bool {
    // The widest scalar is an eight-byte float.
    const WIDEST: i32 = 8;
    let declared = fd.get_arch().query_container_global(loc, 1, &Address::new_invalid()).is_some_and(|o| o.is_type_locked());
    let Some(space) = loc.get_space().filter(|_| declared && size <= WIDEST) else { return false };
    let start = loc.get_offset();
    let end = start + size as u64;
    let from = Address::new(space.clone(), start.saturating_sub((WIDEST - WORD) as u64));
    fd.vbank().iter_loc_addr_range(&from, &Address::new(space.clone(), end)).any(|vn| {
        let Some(value) = crate::p3_dataflow::kuna_storecopyeffects::read_value(fd, vn) else { return false };
        let at = fd.vbank().get(vn).unwrap().get_offset();
        let extent = (at, at + value.get_size() as u64);
        !value.is_free() && value.get_size() <= WIDEST && extent.1 > start && extent != (start, end)
    }) || [OpCode::CPUI_LOAD, OpCode::CPUI_STORE].into_iter().flat_map(|code| fd.obank().iter_code(code)).any(|op| {
        // One that still goes through a constant address has no storage there.
        constant(fd, arch, op).is_some_and(|(_, at, size, _)| {
            let extent = (at.get_offset(), at.get_offset() + size as u64);
            extent.0 < end && extent.1 > start && extent != (start, end)
        })
    })
}

/// Does `op` write the word `vn`, or only move it into a variable?
pub(crate) fn assigns(fd: &Funcdata, op: &crate::op::PcodeOp, vn: VarnodeId) -> bool {
    let moves = matches!(op.code(), OpCode::CPUI_COPY | OpCode::CPUI_LOAD | OpCode::CPUI_CALLOTHER);
    op.code() == OpCode::CPUI_STORE
        || op.get_out() == Some(vn)
        || moves && op.get_out().and_then(|out| fd.vbank().get(out)).is_some_and(|out| out.is_explicit())
}

/// How C reads or writes `size` bytes at `loc` as a `ty`, or None when they are
/// not whole DATA words.
pub(crate) fn access(fd: &Funcdata, arch: &Architecture, loc: &Address, size: i32, ty: &Rc<Datatype>) -> Option<Access> {
    let data = arch.manage().get_default_data_space()?;
    let offset = loc.get_offset();
    if !crate::kuna_wordc::applies(arch)
        || loc.get_space()?.get_index() != data.get_index()
        || !offset.is_multiple_of(WORD as u64)
    {
        return None;
    }
    let ty = scalar(arch, size, ty)?;
    let context = fd.get_arch();
    let taken = context.query_container_global(loc, 1, &Address::new_invalid()).is_some();
    let label = label(fd, loc);
    if size != WORD || taken && label.is_none() {
        let base = format!("{:#x}", offset / WORD as u64);
        return Some(Access { base, object: None, view: Some(qualified_type(ty, VOLATILE)), sign: None });
    }
    let base = label
        .filter(|name| crate::kuna_unitcalls::declarable(name))
        .unwrap_or_else(|| crate::printc::global_data_name(arch, offset));
    let same = matches!(ty.get_metatype(), type_metatype::TYPE_INT | type_metatype::TYPE_UINT | type_metatype::TYPE_UNKNOWN)
        && !ty.is_char_print()
        && !ty.is_enum_type();
    let sign = (same && ty.get_metatype() == type_metatype::TYPE_INT).then(|| Rc::clone(&ty));
    let view = (!same).then(|| qualified_type(ty, VOLATILE));
    Some(Access { base, object: Some(object_type(arch)?), view, sign })
}

/// Does the copy `op` write a word that is declared as a number? `ccarm` gives it no `NULL`.
pub(crate) fn sets_number(fd: &Funcdata, arch: &Architecture, op: OpId) -> bool {
    let out = fd.obank().get(op).filter(|o| o.code() == OpCode::CPUI_COPY).and_then(|o| fd.vbank().get(o.get_out()?));
    out.is_some_and(|v| access(fd, arch, v.get_addr(), v.get_size(), v.get_type()).is_some_and(|access| access.view.is_none()))
}

/// `ty`, or else an unsigned integer, when C has a scalar of `size` bytes.
fn scalar(arch: &Architecture, size: i32, ty: &Rc<Datatype>) -> Option<Rc<Datatype>> {
    use type_metatype::*;
    let same = ty.get_size() == size
        && match ty.get_metatype() {
            TYPE_INT | TYPE_UINT | TYPE_UNKNOWN | TYPE_PTR => matches!(size, 2 | 4),
            TYPE_FLOAT => matches!(size, 4 | 8),
            _ => false,
        };
    match size {
        _ if same => Some(Rc::clone(ty)),
        2 | 4 => arch.types_impl().get_base(size, TYPE_UINT).ok(),
        _ => None,
    }
}

/// The constant address that a `LOAD` or `STORE` of DATA goes through, the bytes
/// it names, how many it moves and the type it moves them at.
///
/// Such an access usually became the object's own storage long before
/// (`RuleLoadVarnode`, `RuleStoreVarnode`). A store that reaches memory some
/// issues later can get its address only after the object has SSA form, and then
/// has to stay a store.
pub(super) fn constant(fd: &Funcdata, arch: &Architecture, op: OpId) -> Option<(VarnodeId, Address, i32, Rc<Datatype>)> {
    if !crate::kuna_wordc::applies(arch) {
        return None;
    }
    let o = fd.obank().get(op)?;
    let space = arch.manage().get_space(fd.vbank().get(o.get_in(0)?)?.get_offset() as i32)?;
    if space.get_index() != arch.manage().get_default_data_space()?.get_index() {
        return None;
    }
    let ptr = o.get_in(1)?;
    let at = fd.vbank().get(ptr).filter(|v| v.is_constant())?;
    let value = fd.vbank().get(if o.code() == OpCode::CPUI_STORE { o.get_in(2)? } else { o.get_out()? })?;
    let size = value.get_size();
    // The casts around the value were made for what the pointer points to.
    let ty = at.get_type_read_facing(op).get_ptr_to()
        .filter(|to| to.get_size() == size)
        .unwrap_or_else(|| Rc::clone(value.get_type()));
    let offset = AddrSpace::address_to_byte(at.get_offset(), space.get_word_size());
    Some((ptr, Address::new(Rc::clone(space), offset), size, ty))
}

/// [`access`] for the bytes of [`constant`]. `declared` is the object with a type
/// of its own that holds them, and how many bytes into it they start.
///
/// The access is always volatile. The function can also use these bytes at another
/// width, and through the numeric address the target's compiler does not see that
/// they are those of an object: it could move or drop either access.
pub(super) fn through_constant(
    fd: &Funcdata,
    arch: &Architecture,
    loc: &Address,
    size: i32,
    ty: &Rc<Datatype>,
    declared: Option<(String, u64)>,
) -> Option<Access> {
    let through = |base| {
        let ty = scalar(arch, size, ty).unwrap_or_else(|| Rc::clone(ty));
        Access { base, object: None, view: Some(qualified_type(ty, VOLATILE)), sign: None }
    };
    let Some((name, delta)) = declared else {
        return access(fd, arch, loc, size, ty)
            .or_else(|| Some(through(format!("{:#x}", loc.get_offset() / WORD as u64))));
    };
    // `char *` counts words.
    delta.is_multiple_of(WORD as u64).then(|| {
        through(match delta / WORD as u64 {
            0 => format!("&{name}"),
            words => format!("((char *)&{name} + {words})"),
        })
    })
}

/// A delayed write payload can be declared as a pointer even when this
/// particular write names a scalar DATA word. Convert the printed variable,
/// not its (possibly already integral) use-facing type.
pub(crate) fn scalar_store_cast(fd: &Funcdata, arch: &Architecture, op: OpId, src: VarnodeId) -> Option<Rc<Datatype>> {
    let store = fd.obank().get(op)?;
    let loc = fd.vbank().get(store.get_in(1)?)?.get_addr();
    if loc.get_space()?.get_index() != arch.manage().get_default_data_space()?.get_index()
        || fd.vbank().get(src)?.get_size() != WORD
        || crate::printc::declared_variable_type(fd, src)?.get_metatype() != type_metatype::TYPE_PTR
    {
        return None;
    }
    let (_, 0, Some(ty)) = fd.get_arch().name_for_global_varnode(loc, WORD, store.get_addr())? else { return None };
    let kind = ty.get_metatype();
    if ty.get_size() != WORD || !matches!(kind, type_metatype::TYPE_INT | type_metatype::TYPE_UINT) {
        return None;
    }
    arch.types_impl().get_base(WORD, kind).ok()
}
