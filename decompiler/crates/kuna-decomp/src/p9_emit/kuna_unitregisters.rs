//! (kuna) The registers a function's C names as variables, so a project header
//! can declare each one.
//!
//! A register the code reads or writes outside any variable prints by its
//! name: AArch64's system registers (`mpidr_el1`, `daif`, `sctlr_el3`), and
//! the stack pointer's value on entry by its storage (`Register00000008`). The
//! body declares neither, so a unit that named one did not compile. The
//! printer records each such name with the type it printed the register at
//! ([`Registers::record`]), and the header declares each name once,
//! `extern T name;` ([`header_block`]): at the type every function agrees on,
//! and otherwise as the `undefinedN` of its size, which every integer use
//! converts to.
//!
//! A type is kept only where the header can spell it without the type block:
//! a core scalar, or a pointer to one or to `void`. A register printed as a
//! record, an array or a pointer to a record is declared as its `undefinedN`,
//! so the header itself still compiles when the body's use of it does not.
//!
//! Limits:
//! - A register printed at a type the header cannot spell alone, or named at
//!   two types, is not declared where its size has no `undefinedN` spelling
//!   (9 to 15 bytes).
//! - A name that is not a C identifier, or is a C keyword, is not declared.
//! - A name the header already declares (a function, a call target, a global
//!   or a type) is not declared again.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::rc::Rc;

use crate::dtype::{type_metatype, Datatype};
use crate::printc::RealTypeCtx;

/// One register a function's C names, at the type it printed it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RegisterDecl {
    /// The printed name (`mpidr_el1`).
    pub name: String,
    /// The register's size in bytes.
    pub size: u32,
    /// The C declaration without `extern` or `;` (`unsigned long mpidr_el1`),
    /// or the `undefinedN` one where the printed type needs the type block.
    pub declaration: String,
}

/// The registers one function's C names.
#[derive(Default)]
pub struct Registers {
    entries: BTreeSet<RegisterDecl>,
    checked: BTreeSet<crate::context::HighVariableId>,
}

impl Registers {
    /// Record that the C names the register `name` of `size` bytes, printed at
    /// `ty`.
    pub fn record(&mut self, name: &str, size: i32, ty: &Rc<Datatype>, rt: RealTypeCtx) {
        let Ok(size) = u32::try_from(size) else { return };
        if !crate::kuna_unitcalls::declarable(name) {
            return;
        }
        let declaration = if i64::from(ty.get_size()) == i64::from(size) && spelled_alone(ty) {
            crate::printc::declaration_text(ty, name, rt)
        } else if let Some(ty) = undefined(size) {
            format!("{ty} {name}")
        } else {
            return;
        };
        self.entries.insert(RegisterDecl { name: name.to_owned(), size, declaration });
    }

    /// Copies can share the mapped register's printed name. Match the
    /// storage on the whole variable and use the declared type, not the
    /// type of the particular copy.
    pub(super) fn record_mapped(
        &mut self,
        fd: &crate::funcdata::Funcdata,
        arch: &crate::architecture::Architecture,
        high: crate::context::HighVariableId,
        name: &str,
        ty: &Rc<Datatype>,
        rt: &RealTypeCtx,
    ) {
        let Some(h) = fd.high_bank().get(high) else { return };
        if h.num_instances() >= 8 && !self.checked.insert(high) { return; }
        let size = ty.get_size();
        for i in 0..h.num_instances() {
            let Some(v) = fd.vbank().get(h.get_instance(i)) else { continue };
            if !v.is_persist() || v.get_size() != size { continue; }
            let addr = v.get_addr();
            if addr.get_space().is_some_and(|space| {
                arch.translate().get_register_name(space, addr.get_offset(), size) == name
            }) {
                self.record(name, size, ty, rt.clone());
                break;
            }
        }
    }

    /// The registers recorded, by name.
    pub fn declarations(&self) -> Vec<RegisterDecl> {
        self.entries.iter().cloned().collect()
    }
}

/// The header's block of the registers every function names: one
/// `extern T name;` per name, at the declaration every function agrees on, else
/// as the `undefinedN` of its widest size, skipping each name `declared` says
/// the header already declares. Empty when there is none.
pub fn header_block<'d>(registers: impl IntoIterator<Item = &'d RegisterDecl>, declared: impl Fn(&str) -> bool) -> String {
    let mut by_name: BTreeMap<&str, (u32, BTreeSet<&str>)> = BTreeMap::new();
    for register in registers {
        if declared(&register.name) {
            continue;
        }
        let (size, declarations) = by_name.entry(&register.name).or_default();
        *size = (*size).max(register.size);
        declarations.insert(&register.declaration);
    }
    let mut out = String::new();
    for (name, (size, declarations)) in by_name {
        let declaration = match (declarations.len(), undefined(size)) {
            (1, _) => declarations.into_iter().next().unwrap_or_default().to_owned(),
            (_, Some(ty)) => format!("{ty} {name}"),
            (_, None) => continue,
        };
        if out.is_empty() {
            out.push_str("\n/* the registers the code names as variables */\n");
        }
        let _ = writeln!(out, "extern {declaration};");
    }
    out
}

/// The recompile prelude's spelling of an unknown value of `size` bytes.
fn undefined(size: u32) -> Option<String> {
    matches!(size, 1..=8 | 16 | 32).then(|| format!("undefined{size}"))
}

/// Whether the header spells `ty` from the prelude alone: a core scalar of a
/// size the prelude names, or a pointer to one or to `void`.
fn spelled_alone(ty: &Rc<Datatype>) -> bool {
    use type_metatype::*;
    let scalar = |t: &Datatype| {
        t.is_core_type()
            && match t.get_metatype() {
                TYPE_INT | TYPE_UINT => matches!(t.get_size(), 1 | 2 | 4 | 8),
                TYPE_UNKNOWN => t.get_size() > 0 && undefined(t.get_size() as u32).is_some(),
                TYPE_FLOAT => matches!(t.get_size(), 4 | 8 | 10 | 16),
                TYPE_BOOL => true,
                _ => false,
            }
    };
    match ty.get_metatype() {
        TYPE_PTR => ty.get_ptr_to().is_some_and(|to| to.get_metatype() == TYPE_VOID || scalar(&to)),
        _ => scalar(ty),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str, size: u32, declaration: &str) -> RegisterDecl {
        RegisterDecl { name: name.into(), size, declaration: declaration.into() }
    }

    #[test]
    fn the_header_declares_each_register_once_at_the_type_every_function_agrees_on() {
        let registers = [
            named("mpidr_el1", 8, "unsigned long mpidr_el1"),
            named("mpidr_el1", 8, "unsigned long mpidr_el1"),
            named("daif", 8, "unsigned long daif"),
            named("daif", 8, "char *daif"),
            named("Register00000008", 8, "undefined8 Register00000008"),
            named("sub_1000", 8, "undefined8 sub_1000"),
            named("st0", 10, "float10 st0"),
            named("st0", 10, "undefined8 st0"),
        ];

        let block = header_block(&registers, |name| name == "sub_1000");

        assert_eq!(
            block,
            "\n/* the registers the code names as variables */\n\
             extern undefined8 Register00000008;\n\
             extern undefined8 daif;\n\
             extern unsigned long mpidr_el1;\n"
        );
        assert_eq!(header_block(&[], |_| false), "");
    }
}
