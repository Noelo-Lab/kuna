//! (kuna) The guard byte of an accumulator that a Carmel function is entered with, in C.
//!
//! An accumulator has eight guard bits above the long that it passes. ccarm does
//! not promise their value: an unsigned sum passed at `-O2` can leave a carry
//! there, and the halves of a `double` have whatever computed them. A body that
//! reads all 40 bits reads what its caller left, so neither zero nor the sign of
//! the long is right for every entry, and a local without a value is no better.
//! The same holds where the accumulator passes less than a long, or nothing: a store
//! that saturates reads the byte of an accumulator whose halves the body has written.
//!
//! A C argument has 32 bits, so the byte is explicit processor state like the rest
//! of what functions share: `entryGuard0`, `entryGuard1` and `entryGuard2` are the
//! guards of `a0`, `a1` and `a2` at the entry. The environment supplies the
//! ones its functions read. The body copies them ahead of its other statements, as
//! a function it calls can need other values in them.
//!
//! **Precondition:** whoever enters a function that reads one sets it first, to bits
//! 39 to 32 of that accumulator, for every entry. Only the low byte counts.
//!
//! Limits:
//! - A caller decompiled in the same run does this itself
//!   ([`crate::p4_calls::kuna_callguards`]). Any other caller has to be given it.
//! - A missing provider fails at link time. Supplying stale state is not detected.

use std::collections::BTreeSet;

use kuna_base::address::Address;
use kuna_sleigh::translate::Translate;

use super::kuna_entrysaved::Saved;
use super::kuna_widedouble::{is_guard_input, ACCUMULATOR};
use super::printc::PrintC;
use crate::architecture::Architecture;
use crate::context::{HighVariableId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;
use crate::prettyprint::{Emit, MarkupRef, SyntaxHighlight};
use crate::varnode::varnode_flags;

/// The guards of the accumulators that pass an argument, by number.
pub(crate) const INCOMPLETE: &str = "Incomplete without entry state";
pub(crate) const STATE: [&str; 3] = ["entryGuard0", "entryGuard1", "entryGuard2"];

/// Bytes of the variable: one word.
const WORD: i32 = 2;

/// How the C holds a guard byte.
#[derive(Clone, Copy, PartialEq)]
enum Form {
    Unsigned,
    Signed,
    /// Above the low 32 bits of an `undefined5`, which no reader depends on.
    Whole,
    /// Above low 32 bits that a reader uses, which the environment supplies.
    WithLow,
}

struct Guard {
    /// The accumulator that has it.
    number: usize,
    form: Form,
    high: HighVariableId,
    name: String,
}

/// What a function needs from its entry, for the one line of the TASKING dialect. The
/// functions that supply a register have its name, `entryR2()`.
#[derive(Default)]
struct Needs {
    /// Registers that the function gives back.
    kept: Vec<&'static str>,
    /// Registers that no parameter brings.
    passed: Vec<&'static str>,
    /// Variables that the caller sets.
    set: Vec<String>,
}

impl std::fmt::Display for Needs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        if !self.kept.is_empty() {
            parts.push(format!("The environment supplies the caller's {}.", self.kept.join(", ")));
        }
        if !self.passed.is_empty() {
            let who = if self.kept.is_empty() { "The environment" } else { "It also" };
            parts.push(format!("{who} supplies {}, which no parameter brings.", self.passed.join(", ")));
        }
        if !self.set.is_empty() {
            parts.push(format!("The caller sets {}.", self.set.join(", ")));
        }
        f.write_str(&parts.join(" "))
    }
}

/// The accumulator whose guard byte `addr`, `size` bytes, ends with. The value ends
/// where the accumulator does, whatever the prototype passes in it.
fn number(translate: &dyn Translate, addr: &Address, size: i32) -> Option<usize> {
    let space = addr.get_space()?.get_index();
    ["a0", "a1", "a2"].iter().position(|name| {
        translate.get_register_data(name).is_ok_and(|reg| {
            reg.space.as_ref().is_some_and(|s| s.get_index() == space)
                && addr.get_offset() + size as u64 == reg.offset + u64::from(reg.size)
        })
    })
}

/// A declared byte at the guard register supplies it. A low long or inferred slot does not.
fn implicit_guard(fd: &Funcdata, arch: &Architecture, addr: &Address, size: i32) -> Option<usize> {
    let n = number(arch.translate(), addr, size)?;
    let proto = fd.get_func_proto();
    let explicit = size == 1 && proto.has_store() && (0..proto.num_params()).filter_map(|i| proto.get_param(i)).any(|p| {
        p.is_type_locked() && p.get_size() == size && p.get_address() == *addr
    });
    (!explicit).then_some(n)
}

/// The guard bytes that the body reads as its caller left them, also those that no
/// local of the C holds.
pub(crate) fn needed(fd: &Funcdata, arch: &Architecture) -> [bool; 3] {
    let mut needed = [false; 3];
    for vn in fd.vbank().iter_def_flag(varnode_flags::input) {
        let Some(v) = fd.vbank().get(vn).filter(|v| v.descend_iter().next().is_some()) else { continue };
        if let Some(n) = implicit_guard(fd, arch, v.get_addr(), v.get_size()) {
            needed[n] = true;
        }
    }
    needed
}

/// The value of a guard in `form`, from the word `source` with the byte in its
/// low half and, for [`Form::WithLow`], the local `low`, and the helper this calls with the size of its result.
fn value(form: Form, source: &str, low: &str) -> (String, Option<(&'static str, i32)>) {
    match form {
        Form::Unsigned => (format!("{source} & 0xff"), None),
        Form::Signed => (format!("SEXT12({source})"), Some(("SEXT12", 2))),
        Form::WithLow => (format!("CONCAT14({source},{low})"), Some(("CONCAT14", ACCUMULATOR))),
        Form::Whole => (format!("CONCAT14({source},0)"), Some(("CONCAT14", ACCUMULATOR))),
    }
}

impl PrintC {
    /// A split pop can leave the saved link as two stack inputs rather
    /// than loads through PTRSUB. Only the ABI return slots qualify.
    pub(super) fn link_inputs<'a>(
        fd: &'a Funcdata, arch: &'a Architecture,
    ) -> impl Iterator<Item = (HighVariableId, u64)> + 'a {
        fd.vbank().iter_def_flag(varnode_flags::input).filter_map(move |vn| {
            let v = fd.vbank().get(vn)?;
            if v.get_size() != WORD || v.descend_iter().next().is_none() || v.is_implied() {
                return None;
            }
            let offset = super::kuna_callerstack::saved_return(arch, fd, v.get_addr())?;
            (offset != 0).then_some((v.get_high()?, offset))
        })
    }

    /// Give each local that holds the guard byte of an accumulator, or a register the
    /// function preserves ([`super::kuna_entrysaved`]), its value, as statements ahead
    /// of the body and of [`Self::emit_word_parameters`].
    pub(super) fn emit_entry_guards(&mut self, fd: &Funcdata, arch: &Architecture) {
        if !self.prints_words() {
            return;
        }
        // Declarations first: ccarm takes none after a statement.
        let (guards, missing) = self.entry_guards(fd, arch);
        let held: Vec<HighVariableId> = guards.iter().map(|guard| guard.high).collect();
        let (saved, unknown) = self.entry_saved(fd, arch, &held);
        let low = |guard: &Guard| (guard.form == Form::WithLow).then(|| super::kuna_entrysaved::argument(guard.number));
        let taken = self.emit_entry_snapshots(fd, arch, guards.iter().filter_map(low).chain(saved.iter().flat_map(Saved::providers)));
        if arch.tasking_c {
            for (high, offset) in Self::link_inputs(fd, arch) {
                if self.declared_local(high).is_none() {
                    continue;
                }
                let Some(name) = self.emitted_high_name(fd, high) else { continue };
                let Some(stack) = self.entry_stack.as_deref() else { break };
                let value = format!("((unsigned int *){stack})[{offset}]");
                self.emit_entry_value(fd, high, &name, (value, None));
            }
        }
        let missing = (0..missing.len()).filter(|&n| missing[n]).map(|n| format!("a{n}"));
        let unknown: BTreeSet<String> = unknown.into_iter().chain(missing).collect();
        if !unknown.is_empty() {
            let names = unknown.into_iter().collect::<Vec<_>>().join(", ");
            self.emit.tag_line();
            self.emit_entry_warning(fd, &format!("The function reads {names} as its caller left it, and this C has no value for it."));
            self.unit_calls.record_sized(super::kuna_entrysaved::UNKNOWN, WORD);
            self.emit.tag_line();
            self.emit.print(super::kuna_entrysaved::UNKNOWN, SyntaxHighlight::FuncnameColor);
            self.emit.print("();", SyntaxHighlight::NoColor);
        }
        let mut values = Vec::new();
        let mut needs = Needs::default();
        for guard in guards {
            let state = STATE[guard.number];
            if let Some(ty) = arch.pipeline_register_type(state) {
                self.unit_registers.record(state, WORD, ty, self.rt_ctx.clone());
            }
            let what = match low(&guard) {
                None => format!("The caller sets {state} to bits 39 to 32 of a{} for each entry.", guard.number),
                Some(low) => format!(
                    "The caller passes a{}, which no parameter declares: it sets {state} to bits 39 to 32, and the environment \
                     supplies the rest in {}().", guard.number, low.name,
                ),
            };
            needs.set.push(format!("{state} (bits 39 to 32 of a{})", guard.number));
            if let Some(low) = low(&guard) {
                needs.passed.push(low.register);
            }
            let low = low(&guard).and_then(|low| taken.get(low.name)).map_or("", String::as_str);
            values.push((guard.high, guard.name, what, value(guard.form, state, low)));
        }
        for saved in saved {
            let names: Vec<String> = saved.providers().map(|p| format!("{}()", p.name)).collect();
            let what = if saved.preserved {
                format!("The environment supplies the caller's {} in {}.", saved.register, names.join(" and "))
            } else if saved.pending {
                format!(
                    "Only a pointer write in flight at the entry lets the caller's {} through. The environment supplies it in {}.",
                    saved.register, names.join(" and "),
                )
            } else {
                let prototype = if fd.get_func_proto().is_input_locked() { "declared" } else { "recovered" };
                format!(
                    "No parameter of the {prototype} prototype brings all of {}, which the function reads. The environment \
                     supplies what the caller leaves there in {}.", saved.register, names.join(" and "),
                )
            };
            if saved.preserved { &mut needs.kept } else { &mut needs.passed }.push(saved.register);
            let value = saved.value(&taken);
            values.push((saved.high, saved.name, what, value));
        }
        // One line says it for all of them in the TASKING dialect. The warnings of a function stay whole.
        let line = (arch.tasking_c && !values.is_empty()).then(|| format!("/* WARNING: {INCOMPLETE}. {needs} */"));
        if let Some(line) = &line {
            self.emit.tag_line();
            self.emit.print(line, SyntaxHighlight::CommentColor);
        }
        for (high, name, what, value) in values {
            match &line {
                Some(line) => self.record_entry_warning(fd, &what, line),
                None => {
                    self.emit.tag_line();
                    self.emit_entry_warning(fd, &what);
                }
            }
            self.emit_entry_value(fd, high, &name, value);
        }
    }

    /// Set the local `name` from state that the caller supplies.
    fn emit_entry_value(
        &mut self, fd: &Funcdata, high: HighVariableId, name: &str,
        (value, call): (String, Option<(&'static str, i32)>),
    ) {
        if let Some((name, size)) = call {
            self.unit_calls.record_sized(name, size);
        }
        let mut markup = MarkupRef::none();
        markup.symref = fd.kuna_high_symbol_wire_id(high);
        self.emit.tag_line();
        self.emit.tag_variable(name, SyntaxHighlight::VarColor, &markup);
        self.emit.print(&format!(" = {value};"), SyntaxHighlight::NoColor);
    }

    /// Print and record what the function needs from the entry.
    fn emit_entry_warning(&mut self, fd: &Funcdata, what: &str) {
        let message = format!("WARNING: {INCOMPLETE}. {what}");
        let token = format!("/* {message} */");
        self.emit.print(&token, SyntaxHighlight::CommentColor);
        self.record_entry_warning(fd, what, &token);
    }

    fn record_entry_warning(&mut self, fd: &Funcdata, what: &str, token: &str) {
        let message = format!("WARNING: {INCOMPLETE}. {what}");
        let address = fd.get_address().get_offset();
        self.record_warning(crate::kuna_functionwarnings::Warning::new(Some(address), &message), token);
    }

    /// The locals to set, in the order of their accumulators, and the accumulators that the
    /// body reads up to the guard byte where none of these locals holds the value.
    fn entry_guards(&self, fd: &Funcdata, arch: &Architecture) -> (Vec<Guard>, [bool; 3]) {
        let mut guards: Vec<Guard> = Vec::new();
        let mut missing = [false; 3];
        for vn in fd.vbank().iter_def_flag(varnode_flags::input) {
            let Some(v) = fd.vbank().get(vn).filter(|v| v.descend_iter().next().is_some()) else { continue };
            let Some(number) = implicit_guard(fd, arch, v.get_addr(), v.get_size()) else { continue };
            match self.entry_guard(fd, vn, number) {
                Some(guard) => guards.push(guard),
                None => missing[number] = true,
            }
        }
        guards.sort_by_key(|guard| guard.number);
        (guards, missing)
    }

    /// The local that holds the input `vn`, which ends with the guard byte of accumulator `number`.
    fn entry_guard(&self, fd: &Funcdata, vn: VarnodeId, number: usize) -> Option<Guard> {
        let v = fd.vbank().get(vn)?;
        let (size, high) = (v.get_size(), v.get_high()?);
        let form = match size {
            1 if fd.vn_type_def_facing(vn).get_metatype() == type_metatype::TYPE_INT => Form::Signed,
            1 => Form::Unsigned,
            ACCUMULATOR if is_guard_input(fd, high) => Form::Whole,
            ACCUMULATOR => Form::WithLow,
            _ => return None,
        };
        self.declared_local(high).filter(|d| d.ty.as_ref().is_none_or(|ty| ty.get_size() == size))?;
        Some(Guard { number, form, high, name: self.emitted_high_name(fd, high)? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_form_uses_only_the_low_byte_of_the_state() {
        assert_eq!(value(Form::Unsigned, STATE[0], "").0, "entryGuard0 & 0xff");
        assert_eq!(value(Form::Signed, STATE[1], ""), ("SEXT12(entryGuard1)".into(), Some(("SEXT12", 2))));
        assert_eq!(value(Form::Whole, STATE[2], ""), ("CONCAT14(entryGuard2,0)".into(), Some(("CONCAT14", 5))));
        assert_eq!(value(Form::WithLow, STATE[1], "a1AtEntry").0, "CONCAT14(entryGuard1,a1AtEntry)");
        // The helpers drop what is above the byte.
        assert!(crate::kuna_wordhelpers::definition("SEXT12").unwrap().contains("return (int)(x << 8) >> 8;"));
        assert!(crate::kuna_wideword::definition("CONCAT14").unwrap().contains("r.hi = hi & 0xff;"));
    }
}
