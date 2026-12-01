//! Machine base object for a pointer-to-integer cast.
//!
//! The printed C keeps a numeric pointer value for a constant in a
//! non-default or word-addressed space, but a pointer formed from a named
//! object prints as `&obj`/`obj`.  That C pointer is a host address, so
//! `(T)p` truncates the host pointer instead of computing the machine value
//! the program holds.  The printer needs the object the pointer was built
//! from so it can spell `(T)((p - obj) + machine_addr)` instead.
//!
//! [`machine_base`] recovers that object: a `PTRSUB(spacebase, off)` the
//! space's constant-pointer pass built for a named object.  A function that
//! names more than one object in a qualifying space leaves the origin
//! ambiguous, so only a single object is accepted.

use std::rc::Rc;

use kuna_base::space::AddrSpace;
use kuna_num::opcodes::OpCode;

use crate::context::VarnodeId;
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;

/// A named object a pointer was formed from: its `PTRSUB` result (printed as
/// the object reference), the object's address in the space's own units, and
/// the space it lives in.
#[derive(Debug, Clone)]
pub(crate) struct MachineBase {
    pub vn: VarnodeId,
    pub addr: u64,
    pub space: Rc<AddrSpace>,
    /// The object's global name, and whether the C spelling needs `&`.
    pub name: String,
    pub address_of: bool,
}

/// Whether a pointer into `space` prints as a host address that has to be
/// converted back to the machine value: a word-addressed space, or a space
/// other than the default data space.
pub(crate) fn needs_machine_value(arch: &crate::architecture::Architecture, space: &Rc<AddrSpace>) -> bool {
    space.get_word_size() != 1
        || arch
            .manage()
            .get_default_data_space()
            .is_none_or(|d| d.get_index() != space.get_index())
}

/// The single named object the function takes the address of, in `required`
/// when given, else in a space that [`needs_machine_value`] accepts.
pub(crate) fn machine_base(
    fd: &Funcdata,
    arch: &crate::architecture::Architecture,
    required: Option<&Rc<AddrSpace>>,
) -> Option<MachineBase> {
    let mut found: Option<MachineBase> = None;
    for opid in fd.obank().iter_alive() {
        let Some(op) = fd.obank().get(opid) else { continue };
        if op.code() != OpCode::CPUI_PTRSUB {
            continue;
        }
        let Some(spacebase) = op.get_in(0) else { continue };
        if !fd.vbank().get(spacebase).is_some_and(|v| v.is_spacebase()) {
            continue;
        }
        let sb_spec = fd
            .vn_type_def_facing(spacebase)
            .get_ptr_to()
            .and_then(|sb| sb.spacebase_parts())
            .and_then(|(space, _)| space);
        let Some(space) = sb_spec else { continue };
        if let Some(want) = required {
            if want.get_index() != space.get_index() {
                continue;
            }
        } else if !needs_machine_value(arch, &space) {
            continue;
        }
        let Some(out) = op.get_out() else { continue };
        let Some(addr) = op
            .get_in(1)
            .and_then(|v| fd.vbank().get(v))
            .map(|v| v.get_offset())
        else {
            continue;
        };
        let byte_addr = AddrSpace::address_to_byte(addr, space.get_word_size());
        let obj_addr = kuna_base::address::Address::new(Rc::clone(&space), byte_addr);
        let Some(scope) = arch.symboltab.get_global_scope() else { continue };
        let Some(eref) = arch.symboltab.find_container(
            scope,
            &obj_addr,
            1,
            &kuna_base::address::Address::new_invalid(),
        ) else {
            continue;
        };
        let entry = arch.symboltab.entry(scope, eref);
        let start = entry.addr.get_offset().wrapping_sub(entry.offset as u64);
        let addr = AddrSpace::byte_to_address(start, space.get_word_size());
        let sym = arch.symboltab.symbol(entry.symbol);
        let name = sym.get_display_name().to_string();
        let address_of = sym.dtype.as_ref().is_none_or(|t| {
            !matches!(t.get_metatype(), type_metatype::TYPE_ARRAY | type_metatype::TYPE_CODE)
        });
        let candidate = MachineBase { vn: out, addr, space: Rc::clone(&space), name, address_of };
        match &found {
            None => found = Some(candidate),
            Some(prev) if prev.space.get_index() == space.get_index() && prev.addr == addr => {}
            Some(_) => return None,
        }
    }
    found
}

/// Whether every value `vn` can hold is a host pointer formed from `base`: the
/// walk follows copies, phis, `PTRADD` and casts between pointer types back to a
/// `PTRSUB` of `base`'s object, and fails on any other origin (a parameter, a
/// load, another object, or a pointer rebuilt from an integer, which already
/// holds a machine value), so no other pointer is measured from `base`.
pub(crate) fn derives_from(fd: &Funcdata, vn: VarnodeId, base: &MachineBase) -> bool {
    let mut pending = vec![vn];
    let mut seen = std::collections::HashSet::new();
    while let Some(cur) = pending.pop() {
        if !seen.insert(cur) {
            continue;
        }
        if seen.len() > 256 {
            return false;
        }
        let Some(def) = fd.vbank().get(cur).and_then(|v| v.get_def()).and_then(|d| fd.obank().get(d)) else {
            return false;
        };
        let first = def.get_in(0);
        match def.code() {
            OpCode::CPUI_PTRSUB => {
                let Some(inner) = first else { return false };
                if !fd.vbank().get(inner).is_some_and(|v| v.is_spacebase()) {
                    pending.push(inner);
                    continue;
                }
                let space = fd
                    .vn_type_def_facing(inner)
                    .get_ptr_to()
                    .and_then(|sb| sb.spacebase_parts())
                    .and_then(|(space, _)| space);
                let names_base = def.get_out() == Some(base.vn)
                    || space.is_some_and(|s| s.get_index() == base.space.get_index())
                        && def
                            .get_in(1)
                            .and_then(|o| fd.vbank().get(o))
                            .is_some_and(|o| o.get_offset() == base.addr);
                if !names_base {
                    return false;
                }
            }
            OpCode::CPUI_COPY | OpCode::CPUI_INDIRECT | OpCode::CPUI_PTRADD => {
                let Some(inner) = first else { return false };
                pending.push(inner);
            }
            OpCode::CPUI_CAST => {
                // Only a cast between pointer types keeps a host pointer: a
                // pointer rebuilt from an integer already holds a machine value.
                let Some(inner) = first else { return false };
                if !fd
                    .vbank()
                    .get(inner)
                    .is_some_and(|v| v.get_type().get_metatype() == type_metatype::TYPE_PTR)
                {
                    return false;
                }
                pending.push(inner);
            }
            OpCode::CPUI_MULTIEQUAL => pending.extend((0..def.num_input()).filter_map(|i| def.get_in(i))),
            _ => return false,
        }
    }
    true
}
