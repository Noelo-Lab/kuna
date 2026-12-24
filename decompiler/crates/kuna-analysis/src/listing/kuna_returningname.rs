//! (kuna `noreturn_known`) The functions whose listed name says "never returns"
//! and whose body says otherwise.
//!
//! The known-no-return lists hold names that a C library or a language runtime
//! defines. A program may define a `panic` or an `err` of its own that returns,
//! and the name rule then loses the code after every call to it. So the name of a
//! function the image defines holds only while its body does not contradict it:
//! a RETURN that the entry reaches drops the name. A body that shows none, or that
//! cannot be read to its end, keeps it.
//!
//! An import has no body to read, also where its thunk has a symbol of its own, so
//! its name holds.
//!
//! The search assumes that a call comes back unless its callee is itself held to
//! never return, and that a jump to an import comes back to the caller. It follows
//! no computed jump, and no fall-through past the function's end.

use std::collections::HashSet;

use object::{Object, ObjectSymbol, SymbolKind};

use super::kuna_armwalkmode::{ReturnSearch, RETURN_SEARCH_LIMIT};
use super::Listing;
use crate::entry::symbol_code;
use crate::loader::elfv1::Descriptors;
use crate::loader::format::{self, ImportSymKind};
use crate::loader::noreturn::is_listed_name;

/// Listed names that hold whatever the body shows, because it can hold a return that
/// is never the caller's: `exit` ends in a system call, every `longjmp` in a jump
/// through the saved address, and musl's `__stack_chk_fail` and Microsoft's
/// `_invoke_watson` in a `ret` that nothing reaches.
const BY_CONTRACT: &[&str] = &[
    "exit",
    "Exit",
    "stack_chk_fail",
    "longjmp",
    "longjmp_chk",
    "siglongjmp",
    "cxa_throw",
    "cxa_bad_cast",
    "cxa_call_unexpected",
    "Unwind_Resume",
    "CxxThrowException",
    "CxxThrowException@8",
    "invalid_parameter_noinfo_noreturn",
    "invoke_watson",
];

/// A function the image defines under a listed name.
struct Defined {
    /// Where its code starts, and its symbol's value (which has the Thumb bit).
    code: u64,
    symbol: u64,
    /// The end its symbol states, if any.
    end: Option<u64>,
}

/// The addresses, of functions and of import stubs bound to them, at which a listed
/// name does not mean "never returns". `noreturn` holds the addresses that the
/// load-time passes state to never return.
pub(crate) fn returning_names(
    file: &object::File<'_>,
    bytes: &[u8],
    listing: &Listing,
    noreturn: &[u64],
) -> Vec<u64> {
    let descriptors = Descriptors::read(file);
    let mut returning = Vec::new();
    let mut defined = defined(file, &descriptors);
    if defined.is_empty() {
        return returning;
    }
    let bound = format::detect(file).map(|f| f.local_import_targets(file, bytes)).unwrap_or_default();
    let stated = noreturn.iter().flat_map(|&at| [at, symbol_code(file, &descriptors, at)]);
    let mut held: HashSet<u64> = stated.chain(defined.iter().map(|f| f.code)).collect();
    let stubs = import_addresses(file, bytes);
    defined.retain(|f| !stubs.contains(&f.code));
    // Each name that falls lets its callers' bodies be read past the call to it.
    loop {
        let (fallen, kept): (Vec<_>, Vec<_>) =
            defined.into_iter().partition(|f| reaches_return(listing, f, &held, &stubs));
        if fallen.is_empty() {
            return returning;
        }
        for f in &fallen {
            let bound = bound.iter().filter(|(_, target)| *target == f.code);
            let at: Vec<u64> = bound.map(|&(stub, _)| stub).chain([f.code, f.symbol]).collect();
            held.retain(|a| !at.contains(a));
            returning.extend(at);
        }
        defined = kept;
    }
}

/// The address of every import stub and slot of the image.
fn import_addresses(file: &object::File<'_>, bytes: &[u8]) -> HashSet<u64> {
    let stubs = format::resolve_imports(file, bytes).into_iter();
    let stubs = stubs.filter(|p| p.kind == ImportSymKind::Import).map(|p| p.addr);
    stubs.chain(crate::loader::kuna_elfgotimports::function_slots(file).into_iter().map(|(at, _)| at)).collect()
}

/// The functions the image defines under a listed name, one per symbol.
fn defined(file: &object::File<'_>, descriptors: &Descriptors) -> Vec<Defined> {
    let mut out = Vec::new();
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        if sym.kind() != SymbolKind::Text || !sym.is_definition() {
            continue;
        }
        if !sym.name().is_ok_and(|name| is_judged(file, name)) {
            continue;
        }
        let code = symbol_code(file, descriptors, sym.address());
        let end = (sym.size() != 0).then(|| code.saturating_add(sym.size()));
        out.push(Defined { code, symbol: sym.address(), end });
    }
    out
}

/// Is `name`, raw or demangled, a listed name that does not hold by contract?
fn is_judged(file: &object::File<'_>, name: &str) -> bool {
    // A nested name is in a namespace that no list covers, so only others demangle.
    let demangled = || (!name.contains("_ZN")).then(|| crate::demangle::demangle_name(name)).flatten();
    let listed = Some(name.to_string())
        .filter(|name| is_listed_name(file.format(), name))
        .or_else(|| demangled().filter(|name| is_listed_name(file.format(), name)));
    listed.is_some_and(|name| {
        let base = name.rsplit("::").next().unwrap_or(&name);
        !BY_CONTRACT.contains(&base.trim_start_matches('_'))
    })
}

/// Does the entry of `f` reach a return, when the functions `held` never return and
/// the import `stubs` outside them do?
fn reaches_return(listing: &Listing, f: &Defined, held: &HashSet<u64>, stubs: &HashSet<u64>) -> bool {
    let mut budget = RETURN_SEARCH_LIMIT;
    ReturnSearch::default().find(f.code, &mut budget, false, |at, next| {
        if stubs.contains(&at) {
            return true;
        }
        let Some(insn) = listing.instruction_at(at) else { return false };
        if insn.flow.is_terminal {
            // `int3` lifts to a call of its handler and a RETURN, and does not come back.
            return !insn.flow.is_call;
        }
        next.extend(insn.branches().iter().copied().filter(|to| !held.contains(to)));
        let leaves = insn.calls().iter().any(|to| held.contains(to));
        next.extend(insn.fall_through.filter(|&to| !leaves && f.end != Some(to) && listing.function_at(to).is_none()));
        false
    })
}

#[cfg(test)]
mod tests;
