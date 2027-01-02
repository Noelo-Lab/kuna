//! `keeps <func> <register> [<register> ...]`: registers that hold after every
//! return of the function what they held when it was called.
//!
//! The engine finds this by itself where it can read the whole callee
//! ([`kuna_decomp::p4_calls::kuna_calleepreserves`]). It cannot for a routine that
//! calls through a pointer, or that lies outside the image.

use kuna_base::address::Address;
use kuna_base::types::int4;

use crate::assertions::{resolve_proto_target, Body, Directive, Outcome, ProtoTarget};
use crate::engine::ConsoleProgram;

pub(crate) fn apply(prog: &mut ConsoleProgram, func: &str, registers: &[String]) -> Result<(), String> {
    let ProtoTarget::At(entry, _) = resolve_proto_target(prog, func)? else {
        return Err(format!("no function is named {func:?}"));
    };
    let mut kept = Vec::with_capacity(registers.len());
    for name in registers {
        let loc = crate::kuna_entryregister::storage(prog.arch(), name)?;
        let Some(space) = loc.space else { continue };
        kept.push((Address::new(space, loc.offset), loc.size as int4)); // cast: the size of a register
    }
    let stated = std::rc::Rc::make_mut(&mut prog.arch_mut().stated_kept_registers).entry(entry).or_default();
    kept.retain(|register| !stated.contains(register));
    stated.extend(kept);
    prog.callwide_unavailable("stated kept registers require a new complete image proof");
    Ok(())
}

/// A line of [`crate::kuna_entryregister::file_comment`] for each function that a
/// directive names. `outcomes` are those of `directives`, in order.
pub(crate) fn listing(directives: &[Directive], outcomes: &[Outcome]) -> String {
    let mut stated: Vec<(&str, Vec<&str>)> = Vec::new();
    for (directive, _) in directives.iter().zip(outcomes).filter(|(_, outcome)| outcome.status == "applied") {
        let Body::Keeps { func, registers } = &directive.body else { continue };
        let slot = stated.iter().position(|(name, _)| name == func).unwrap_or_else(|| {
            stated.push((func, Vec::new()));
            stated.len() - 1
        });
        for register in registers {
            if !stated[slot].1.iter().any(|old| old.eq_ignore_ascii_case(register)) { stated[slot].1.push(register); }
        }
    }
    stated.iter().map(|(func, registers)| format!("   {func} returns with {} as at the call\n", registers.join(", "))).collect()
}
