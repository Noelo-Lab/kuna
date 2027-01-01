//! Resolving a symbol-scoped directive against the name the EMITTER invented.
//!
//! `rename`/`retype` — and the `--assert name`/`type` directives that lower onto
//! them — resolve their target with `ScopeLocal::query_by_name`, so they reach
//! exactly the locals a `Symbol` backs: the stack slots and the parameters.
//! Every register-resident local kuna prints (`v6 // rax`, `v2 // al`) is a
//! HighVariable the naming pass named directly, with nothing in the scope behind
//! it, so the one plane an agent states facts through cannot name it — while
//! `kuna decompile --help` teaches `type v2 char[16]` on exactly such a name.
//!
//! Native storage uses a definition-scoped Symbol. Renumbered temporaries,
//! JOIN storage and definitions sharing one native address use the existing
//! DynamicHash machinery, checked against the selected high before binding.
//! Both kinds survive the next IR rebuild; no analysis-local id is a replay key.
//! A `name` with no type maps an unlocked Symbol only so later directives in
//! the batch can find the variable; the rebuild carries the rename as a name
//! instead (`kuna_stablenames`), since a Symbol over one definition of a merged
//! variable split it and its type lock retyped it. A `type` that keeps the
//! variable's width and kind travels the same way, as the type of the whole
//! variable.
//!
//! # The usepoint is load-bearing
//!
//! Mapping the Symbol with an INVALID usepoint — the whole-scope mapping an
//! ordinary stack local gets — is not a harmless simplification.  Its
//! `SymbolEntry::inUse` then matches every read of the register in the function,
//! the naming pass binds it to more than one high, and the printer emits the
//! storage twice: `uint8 *v6; // rax` next to a bare `uint8 v6;`, i.e. a
//! redeclaration, in a body that goes on to use both.  Measured on the witness
//! (`sub_1005350` of the `graphy` VM).  So a target carries the representative's
//! own use point, which is the address `linkSymbol` queries with.
//!
//! # A batch reads the names it was shown
//!
//! Every `name`/`type` applied between two decompiles is one batch, and each
//! one's identifier is read against the output that batch started from, not
//! against what the directives before it did.  Mapping a Symbol used to clear
//! the analysis, which emptied the HighVariables the NEXT directive resolves
//! against, so of two independent renames the second always answered `No symbol
//! named:` -- in either order.  The pass is now left intact and
//! [`Funcdata::kuna_directive_symbols`] keeps every Symbol the batch touched
//! keyed by the identifier the pass printed for it, which gives `resolve_local`
//! two readings of an identifier:
//!
//! 1. the variable the pass printed under it, whatever an earlier directive in
//!    the batch renamed it to -- so directives on different variables do not
//!    depend on their order, and `name a b` with `name b a` is a swap;
//! 2. failing that, the variable an earlier directive in the batch gave that
//!    name, so `name v1 rc` followed by `type rc unsigned int` retypes `rc`;
//! 3. when neither gives one variable, the one a print of the function
//!    declares under it, with the batch's renames given first: a name the
//!    printer suffixed (`score_1` beside a function `score`) reaches the local
//!    shown under it ([`resolve_shown`]).
//!
//! Where both readings exist and name different variables -- `name v1 v2`, then
//! `type v2 ...` -- nothing says which was meant, and the directive is rejected
//! naming both.  The one exception is a `name` whose new name the pass also
//! printed, on a variable that still carries the identifier (`name v1 v2`,
//! `name v2 v1`): the caller is permuting the names it was shown, and the first
//! reading is what makes swaps and rotations work. Different-width register
//! locals may share physical storage when unique definition witnesses select
//! separate highs. Required merges and isolation use those exact identities.
//!
//! # A key names a variable without its printed name
//!
//! A printed name follows the output, so a fact recorded against one analysis
//! cannot name a local by it in another. `name` and `type` therefore also take
//! a [`VariableKey`]: where the function keeps the variable and the lowest
//! address of an instruction that defines it (`docs/cli.md`, "A key names a local").
//! A key is resolved against the variables of the decompile the batch is
//! applied to, and binds only when exactly one matches; none or several is a
//! rejection, never a first match. A key after a directive that can split or
//! merge variables (a `type` that changes a variable's width or kind, or an
//! `isolate` of a printed local) is rejected: which variable it names is known
//! only in the next decompile.

use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::spacetype::{IPTR_CONSTANT, IPTR_INTERNAL, IPTR_JOIN, IPTR_SPACEBASE};
use kuna_base::space::{AddrSpace, VarnodeStorage};
use kuna_base::types::int4;
use kuna_decomp::architecture::Architecture;
use kuna_decomp::context::{HighVariableId, VarnodeId};
use kuna_decomp::database::{symbol_category, SymbolId};
use kuna_decomp::dtype::Datatype;
use kuna_decomp::engine_translate::EngineTranslate;
use kuna_decomp::funcdata::{DirectiveSymbol, Funcdata};
use kuna_decomp::varnode::varnode_flags;
use kuna_num::opcodes::OpCode;

/// The storage a printed local occupies, in the shape `Scope::addSymbol` takes.
pub struct PrintedLocal {
    /// Analysis-local identity, used only within this assertion batch.
    pub high: kuna_decomp::context::HighVariableId,
    /// The name representative's storage address (`%RAX`, a unique-space temp).
    pub addr: Address,
    /// The width of that storage, which a stated type has to match.
    pub size: int4,
    /// `Varnode::getUsePoint` of that representative — the def-op's address, or
    /// the entry address minus one for a function input.
    pub usepoint: Address,
    /// The type the representative carries today, so a `name` directive can
    /// rename without also restating the type.
    pub dtype: Rc<Datatype>,
    /// Dataflow identity for storage that cannot be replayed by address alone.
    pub dynamic_hash: Option<u64>,
}

/// What a `name`/`type` identifier resolved to.
pub enum LocalTarget {
    /// A Symbol: a stack slot, a parameter, or a register local an earlier
    /// directive in the batch already mapped.
    Symbol(SymbolId),
    /// A printed local no Symbol backs yet.
    Printed(PrintedLocal),
}

/// Resolve the identifier a `name`/`type` directive names, by the two readings
/// in the module docs.  `renaming_to` is the new name of a `name` directive.
///
/// `Err` is the message the caller reports verbatim; a name nothing answers to
/// keeps the legacy `No symbol named:` wording, the one an agent has already
/// been taught to read.
fn resolve_local(
    fd: &mut Funcdata,
    name: &str,
    renaming_to: Option<&str>,
    maxduplicates: u32,
) -> Result<LocalTarget, String> {
    let touched = fd.kuna_directive_symbols().to_vec();
    let mut printed: Vec<SymbolId> =
        touched.iter().filter(|d| d.printed == name).map(|d| d.symbol).collect();
    if let Some(lm) = fd.get_scope_local() {
        printed.extend(
            lm.query_by_name(name)
                .into_iter()
                .filter(|sym| !touched.iter().any(|d| d.symbol == *sym)),
        );
    }
    if printed.len() > 1 {
        return Err(format!("More than one symbol named: {name} ({})", printed.len()));
    }
    // The name a Symbol carries now; `None` for one a bare `type` left for the
    // naming pass to number, which the caller has not renamed.
    let current = |sym: SymbolId| {
        fd.get_scope_local()
            .map(|lm| lm.database().symbol(sym))
            .filter(|symbol| !symbol.is_name_undefined())
            .map(|symbol| symbol.name.clone())
    };
    let given: Vec<&DirectiveSymbol> = touched
        .iter()
        .filter(|d| d.printed != name && current(d.symbol).as_deref() == Some(name))
        .collect();
    let printed = printed.first().copied();
    let printed_high = printed.is_none() && !printed_highs(fd, name).is_empty();
    if let Some(other) = given.first().filter(|_| printed.is_some() || printed_high) {
        let moved = printed.and_then(current).filter(|now| now != name);
        let permutes = moved.is_none()
            && renaming_to.is_some_and(|new| new != name && printed_by_pass(fd, new, &touched));
        if !permutes {
            let moved = moved.map(|now| format!(" (now {now})")).unwrap_or_default();
            return Err(format!(
                "Ambiguous name: {name} is both the local printed as {name}{moved} \
                 and the local printed as {} (now {name})",
                other.printed
            ));
        }
    }
    if let Some(sym) = printed {
        return Ok(LocalTarget::Symbol(sym));
    }
    if let Some(target) = resolve_printed_local(fd, name, &touched, maxduplicates)? {
        return Ok(LocalTarget::Printed(target));
    }
    match given.len() {
        1 if !printed_high => Ok(LocalTarget::Symbol(given[0].symbol)),
        0 | 1 => Err(format!("No symbol named: {name}")),
        n => Err(format!("More than one symbol named: {name} ({n})")),
    }
}

/// Did the pass print a local as `name`: a Symbol the batch touched under it, an
/// untouched Symbol still holding it, or a HighVariable the printer declared.
fn printed_by_pass(fd: &Funcdata, name: &str, touched: &[DirectiveSymbol]) -> bool {
    touched.iter().any(|d| d.printed == name)
        || fd.get_scope_local().is_some_and(|lm| {
            lm.query_by_name(name).iter().any(|sym| !touched.iter().any(|d| d.symbol == *sym))
        })
        || printed_highs(fd, name)
            .into_iter()
            .any(|id| fd.high_bank().get(id).is_some_and(|h| !h.kuna_global()))
}

/// The HighVariables the printer declared as `name`, a local printed under its
/// library name answering to the number it is numbered under
/// (`kuna_decomp::kuna_libcnames`).
fn printed_highs(fd: &Funcdata, name: &str) -> Vec<HighVariableId> {
    fd.high_bank()
        .iter()
        .filter(|(id, h)| kuna_decomp::kuna_libcnames::shown_number(fd, *id).or(h.kuna_name()) == Some(name))
        // A CONCAT piece shares its root's name and carries the root's in-symbol
        // offset; the root (offset -1) is the declaration and the only nameable
        // target, exactly as the printer's decl loop decides it.
        .filter(|(_, h)| h.kuna_symbol_offset() < 0)
        // A high all of whose instances are constants is a `&symbol` reference
        // the printer renders inline, not storage anything can be mapped over.
        .filter(|(_, h)| {
            (0..h.num_instances())
                .any(|i| fd.vbank().get(h.get_instance(i)).is_some_and(|v| !v.is_constant()))
        })
        .map(|(id, _)| id)
        .collect()
}

/// The number a library name (`kuna_decomp::kuna_libcnames`) stands for, so a
/// directive reaches the local by either of its names and a replay records the
/// number, whether or not this run prints library names. `None` when no local
/// has the library name `name`, or when an earlier directive in the batch gave
/// `name` to another local: that rename took the library name, which is then
/// that local's.
fn library_number(fd: &Funcdata, name: &str) -> Option<String> {
    let number = kuna_decomp::kuna_libcnames::number_for(fd, name)?;
    let lm = fd.get_scope_local()?;
    let given = fd
        .kuna_directive_symbols()
        .iter()
        .any(|d| d.printed != name && lm.database().symbol(d.symbol).name == name);
    (!given).then_some(number)
}

/// The local a print of `fd` declares as `shown` where no single local answers
/// to that name: the printer suffixes a name another identifier already holds
/// (`score_1` beside a function `score`, the second of two locals named
/// `dup`). The print first gives each local the batch renamed its new name,
/// so a name an earlier directive gave is read as the printer shows it.
/// `None` when the print declares no single local as `shown`, or declares
/// two locals the batch renamed under one line (their storage overlaps), so
/// it cannot say which the next decompile shows as `shown`; with the
/// target, the name to record the directive under.
fn resolve_shown(
    fd: &mut Funcdata,
    arch: &Architecture,
    shown: &str,
    maxduplicates: u32,
) -> Option<Result<(LocalTarget, String), String>> {
    let renamed = batch_renames(fd);
    let saved: Vec<(HighVariableId, String)> = renamed
        .iter()
        .filter_map(|(_, high, _)| Some((*high, fd.high_bank().get(*high)?.kuna_name()?.to_string())))
        .collect();
    for (_, high, name) in &renamed {
        if let Some(h) = fd.high_bank_mut().get_mut(*high).filter(|h| h.kuna_name().is_some()) {
            h.set_kuna_name(name.clone());
        }
    }
    let print = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        kuna_decomp::printc::PrintC::declarations_of(arch, fd)
    }))
    .ok();
    for (high, name) in saved.into_iter().rev() {
        if let Some(h) = fd.high_bank_mut().get_mut(high) {
            h.set_kuna_name(name);
        }
    }
    let print = print?;
    let mut found = print.declared_locals().iter().filter(|local| local.name == shown);
    let local = found.next()?.clone();
    if found.next().is_some() {
        return None;
    }
    let owner = |high: HighVariableId| print.declared_local(high).map(|local| local.high);
    let mut owners = renamed.iter().filter(|(_, high, _)| owner(*high) == Some(local.high)).map(|(sym, ..)| *sym);
    if let Some(sym) = owners.next() {
        if owners.any(|other| other != sym) {
            return None;
        }
        return Some(Ok((LocalTarget::Symbol(sym), shown.to_string())));
    }
    let h = fd.high_bank().get(local.high)?;
    let linked = h.kuna_link_symbol().or(h.kuna_ref_symbol()).filter(|sym| {
        fd.get_scope_local().is_some_and(|lm| lm.database().try_symbol(*sym).is_some_and(|s| !s.is_name_undefined()))
    });
    if let Some(sym) = linked {
        return Some(Ok((LocalTarget::Symbol(sym), shown.to_string())));
    }
    let key = fd
        .kuna_library_aliases()
        .iter()
        .find(|alias| alias.shown && alias.alias == local.base)
        .map_or_else(|| local.base.clone(), |alias| alias.number.clone());
    let shared = print.declared_locals().iter().filter(|other| other.base == local.base).count() > 1;
    let target = match printed_local(fd, local.high, shown, maxduplicates) {
        Ok(Some(target)) => target,
        Ok(None) => return None,
        Err(error) => return Some(Err(error)),
    };
    if !shared {
        return Some(Ok((LocalTarget::Printed(target), key)));
    }
    kuna_decomp::kuna_stablenames::relabel(fd, local.high, shown);
    Some(Ok((LocalTarget::Printed(target), shown.to_string())))
}

/// Each local the batch so far renamed, by the Symbol the directive recorded,
/// with its new name: the high a directive bound, or else the highs that
/// print the Symbol (its storage, or a reference to it, as `&v2` or a stack
/// array) or the identifier the pass printed for it.
fn batch_renames(fd: &Funcdata) -> Vec<(SymbolId, HighVariableId, String)> {
    let Some(lm) = fd.get_scope_local() else { return Vec::new() };
    let mut out = Vec::new();
    for d in fd.kuna_directive_symbols() {
        let Some(symbol) = lm.database().try_symbol(d.symbol) else { continue };
        if symbol.is_name_undefined() || symbol.name.is_empty() || symbol.name == d.printed {
            continue;
        }
        let highs: Vec<HighVariableId> = match &d.bound {
            Some((_, _, high)) => vec![*high],
            None => {
                let linked: Vec<HighVariableId> = fd
                    .high_bank()
                    .iter()
                    .filter(|(_, h)| h.kuna_link_symbol() == Some(d.symbol) || h.kuna_ref_symbol() == Some(d.symbol))
                    .map(|(id, _)| id)
                    .collect();
                if linked.is_empty() { printed_highs(fd, &d.printed) } else { linked }
            }
        };
        out.extend(highs.into_iter().map(|high| (d.symbol, high, symbol.name.clone())));
    }
    out
}

/// The stack storage a local's Symbol covers, and the widths the local is
/// accessed at: its storage, its type and, for a scalar, each local the Symbol
/// names (a slot written whole and read in part prints at the whole width, the
/// widest). `None` for a parameter or a Symbol off the stack.
fn stack_storage(fd: &Funcdata, sym: SymbolId) -> Option<(Address, Vec<int4>)> {
    use kuna_decomp::dtype::type_metatype::{TYPE_ARRAY, TYPE_STRUCT, TYPE_UNION};
    let lm = fd.get_scope_local()?;
    if lm.symbol_category(sym) == symbol_category::FUNCTION_PARAMETER {
        return None;
    }
    let (addr, size) = lm
        .named_symbol_storage()
        .into_iter()
        .filter(|(s, addr, ..)| *s == sym && addr.get_space().is_some_and(|space| space.get_type() == IPTR_SPACEBASE))
        .map(|(_, addr, size, _)| (addr, size))
        .max_by_key(|(_, size)| *size)?;
    let mut widths = vec![size];
    let dtype = lm.database().symbol(sym).dtype.clone();
    if let Some(dtype) = &dtype {
        widths.push(dtype.get_size());
        if matches!(dtype.get_metatype(), TYPE_ARRAY | TYPE_STRUCT | TYPE_UNION) {
            return Some((addr, widths));
        }
    }
    for (_, h) in fd.high_bank().iter().filter(|(_, h)| h.kuna_link_symbol() == Some(sym)) {
        widths.extend((0..h.num_instances()).filter_map(|i| fd.vbank().get(h.get_instance(i)).map(|v| v.get_size())));
    }
    Some((addr, widths))
}

/// The width of the scalar a print of `fd` declares the local `sym` names as.
fn declared_scalar_width(fd: &Funcdata, arch: &Architecture, sym: SymbolId) -> Option<int4> {
    use kuna_decomp::dtype::type_metatype::{TYPE_ARRAY, TYPE_STRUCT, TYPE_UNION};
    let print = kuna_decomp::printc::PrintC::declarations_of(arch, fd);
    let declared = fd
        .high_bank()
        .iter()
        .filter(|(_, h)| h.kuna_link_symbol() == Some(sym) || h.kuna_ref_symbol() == Some(sym))
        .find_map(|(high, _)| print.declared_local(high)?.ty.clone())?;
    (!matches!(declared.get_metatype(), TYPE_ARRAY | TYPE_STRUCT | TYPE_UNION)).then(|| declared.get_size())
}

/// Refuse a type a stack local accessed at `widths` and stored from `addr`
/// cannot take whole; `Ok(true)` when it is a scalar of another width, which
/// changes the frame bytes the local owns ([`crate::kuna_resizelocal`]), or one
/// in place of an array or a structure, whose uses are of its parts. A
/// structure, union or array states the extent of the object at that address,
/// so it may grow the local over the frame (a buffer the analysis saw only the
/// start of) or narrow it, within the stack. A scalar of the width the C
/// declares changes none of them, however wide an access from there is.
fn check_stack_width(
    fd: &Funcdata,
    arch: Option<&Architecture>,
    sym: SymbolId,
    addr: &Address,
    widths: &[int4],
    ct: &Datatype,
) -> Result<bool, String> {
    use kuna_decomp::dtype::type_metatype::{TYPE_ARRAY, TYPE_STRUCT, TYPE_UNION};
    let size = widths.iter().copied().max().unwrap_or(0);
    let composite = matches!(ct.get_metatype(), TYPE_ARRAY | TYPE_STRUCT | TYPE_UNION);
    if !composite && ct.get_size() != size {
        if widths.contains(&ct.get_size())
            && arch.and_then(|arch| declared_scalar_width(fd, arch, sym)) == Some(ct.get_size())
        {
            return Ok(false);
        }
        crate::kuna_resizelocal::admit(fd, sym, addr, size, ct.get_size())?;
        crate::kuna_resizelocal::check_walk(fd, sym, addr, ct.get_size())?;
        return Ok(true);
    }
    if !composite {
        let declared = fd.get_scope_local().and_then(|lm| lm.database().symbol(sym).dtype.clone());
        let resized = declared.is_some_and(|dtype| matches!(dtype.get_metatype(), TYPE_ARRAY | TYPE_STRUCT | TYPE_UNION));
        if resized {
            crate::kuna_resizelocal::check_walk(fd, sym, addr, size)?;
        }
        return Ok(resized);
    }
    let end = (ct.get_size() as u64).checked_sub(1).and_then(|last| addr.get_offset().checked_add(last));
    if ct.get_size() > size && addr.get_space().is_some_and(|space| end.is_none_or(|end| end > space.get_highest())) {
        return Err(format!(
            "Storage is {size} bytes, the stated type is {} and runs past the end of the stack",
            ct.get_size()
        ));
    }
    Ok(false)
}

/// Independently locked locals cannot both own the same frame bytes. A single
/// aggregate or union may describe multiple views, but two C declarations would
/// lose the alias between their writes and reads.
fn check_stack_retype_overlap(
    fd: &Funcdata,
    target: SymbolId,
    address: &Address,
    size: int4,
) -> Result<(), String> {
    if !address.get_space().is_some_and(|space| space.get_type() == IPTR_SPACEBASE) {
        return Ok(());
    }
    let Some(scope) = fd.get_scope_local() else { return Ok(()) };
    // Definition-scoped bindings may describe distinct incarnations of a slot.
    // This guard concerns independent whole-frame declarations only.
    if scope.database().symbol(target).mapentry.iter().any(|&entry| {
        !scope.database().entry(scope.scope_id(), entry).uselimit.empty()
    }) {
        return Ok(());
    }
    let start = address.get_offset() as u128;
    let end = start + size.max(0) as u128;
    for directive in fd.kuna_directive_symbols() {
        if !directive.retyped || directive.symbol == target {
            continue;
        }
        for &mapping in &scope.database().symbol(directive.symbol).mapentry {
            let entry = scope.database().entry(scope.scope_id(), mapping);
            if !entry.uselimit.empty() || entry.get_offset() != 0 || entry.get_addr().is_invalid() {
                continue;
            }
            let other = entry.get_addr();
            let width = entry.get_size();
            if other.get_space().map(|space| space.get_index())
                != address.get_space().map(|space| space.get_index())
            {
                continue;
            }
            let other_start = other.get_offset() as u128;
            let other_end = other_start + width.max(0) as u128;
            if start < other_end && other_start < end {
                return Err(format!(
                    "Stack storage overlaps the independently retyped local `{}`; declare one aggregate or union covering the shared storage",
                    directive.printed
                ));
            }
        }
    }
    Ok(())
}

/// Apply one `name`/`type` directive to the local `name` resolves to: rename it
/// to `newname` (empty keeps the name) and, for a `type`, retype it to
/// `retype`. Returns the Symbol the directive is recorded on, if any (a stack
/// object's view has none).
pub fn apply_local(
    fd: &mut Funcdata,
    name: &str,
    newname: &str,
    retype: Option<Rc<Datatype>>,
    maxduplicates: u32,
    arch: Option<&Architecture>,
) -> Result<Option<SymbolId>, String> {
    // Mapping a Symbol of no size fails only after its old storage is gone.
    if let Some(ct) = retype.as_ref().filter(|ct| ct.get_size() <= 0) {
        return Err(format!("The type `{}` has no known size", ct.get_display_name()));
    }
    let key = VariableKey::parse(name).transpose()?;
    if let Some(key) = &key {
        // A key names a variable of the decompile the batch is applied to. A
        // directive that can split or merge variables changes which variable
        // that is only in the next decompile, so a key after it is not looked
        // up in a decompile that no longer holds.
        if let Some(earlier) = fd.kuna_directive_symbols().iter().find(|d| d.retyped && d.unit_type.is_none()) {
            return Err(format!(
                "{key} is not looked up after a directive that can split or merge variables: an \
                 earlier directive gave `{}` another width or kind, or isolated it",
                earlier.printed
            ));
        }
    }
    if newname != name {
        check_local_name(fd, newname)?;
    }
    let (target, name) = match &key {
        Some(key) => resolve_key(fd, key, maxduplicates, arch)?,
        None => {
            let number = library_number(fd, name);
            let name = number.as_deref().unwrap_or(name);
            if kuna_decomp::kuna_stackobjectasserts::apply(fd, name, newname, retype.clone())? {
                return Ok(None);
            }
            resolve_target(fd, name, retype.is_none().then_some(newname), maxduplicates, arch)?
        }
    };
    let name = name.as_str();
    let sym = match target {
        LocalTarget::Printed(target) => {
            let lock_type = retype.is_some();
            let unit_type =
                retype.as_ref().and_then(|ct| kuna_decomp::kuna_stablenames::unit_retype(&target.dtype, ct));
            let ct = retype.unwrap_or_else(|| target.dtype.clone());
            let symbol = bind_printed_local(fd, &target, newname, ct, lock_type)?;
            fd.kuna_record_directive_symbol(DirectiveSymbol {
                symbol,
                printed: name.to_string(),
                bound: Some((target.addr.clone(), target.size, target.high)),
                retyped: lock_type,
                unit_type,
                resized: None,
            });
            return Ok(Some(symbol));
        }
        LocalTarget::Symbol(sym) => sym,
    };
    let bound_size = fd
        .kuna_directive_symbols()
        .iter()
        .find(|d| d.symbol == sym)
        .and_then(|d| d.bound.as_ref().map(|(_, size, _)| *size));
    let has_instances = bound_size.is_some() || symbol_storage_has_varnodes(fd, sym);
    // A local another directive resized keeps its slot only as a Symbol, whatever type it is
    // given next.
    let mut resized = retype.is_some() && kuna_decomp::kuna_resizedlocal::is_resized(fd, sym);
    let mut width = None;
    let unit_type = fd
        .get_scope_local()
        .filter(|lm| !resized && has_instances && lm.symbol_category(sym) != symbol_category::FUNCTION_PARAMETER)
        .and_then(|lm| lm.database().symbol(sym).dtype.clone())
        .zip(retype.as_ref())
        .and_then(|(from, to)| kuna_decomp::kuna_stablenames::unit_retype(&from, to));
    if let (Some(size), Some(ct)) = (bound_size, retype.as_ref()) {
        check_width(size, ct)?;
    }
    crate::kuna_resizelocal::check_covered(fd, sym)?;
    if let (None, Some(ct)) = (bound_size, retype.as_ref()) {
        if let Some((addr, widths)) = stack_storage(fd, sym) {
            resized |= check_stack_width(fd, arch, sym, &addr, &widths, ct)?;
            width = widths.first().copied();
            check_stack_retype_overlap(fd, sym, &addr, ct.get_size())?;
        }
    }
    let retype_given = retype.is_some();
    let parameter = crate::kuna_paramasserts::prepare(fd, sym, retype.as_ref())?;
    // A parameter's storage is model-derived; locking its name or type locks the
    // input side of the prototype too (C++ `IfcRename`/`IfcRetype`).
    let lm = fd.get_scope_local().ok_or_else(|| "Function has no local scope".to_string())?;
    let current = lm.database().symbol(sym).name.clone();
    // A name the printer had to suffix (`s_1` beside the parameter `s`) is the Symbol's from here:
    // the parts of a resized local print under the Symbol's own.
    let suffixed = resized
        && newname.is_empty()
        && name != current
        && !lm.database().symbol(sym).is_name_undefined()
        && !fd.kuna_directive_symbols().iter().any(|d| d.symbol == sym && d.printed != current);
    let newname = if suffixed { name } else { newname };
    let aliased = fd.kuna_library_aliases().iter().any(|a| a.shown && a.number == current);
    if lm.symbol_category(sym) == symbol_category::FUNCTION_PARAMETER {
        fd.get_func_proto_mut().set_input_lock(true);
    }
    let lm = fd
        .get_scope_local_mut()
        .ok_or_else(|| "Function has no local scope".to_string())?;
    match retype {
        None => {
            let symbol = lm.database().symbol(sym);
            let dynamic = !symbol.mapentry.is_empty()
                && symbol.mapentry.iter().all(|entry| {
                    matches!(entry, kuna_decomp::database::EntryRef::Dynamic(_))
                });
            lm.rename_symbol(sym, newname).map_err(|e| e.explain().to_string())?;
            if bound_size.is_some() || (!dynamic && !lm.database().symbol(sym).is_type_locked()) {
                lm.set_attribute(sym, varnode_flags::namelock);
            } else if dynamic {
                lm.set_attribute(sym, varnode_flags::namelock);
                if !lm.database().symbol(sym).is_type_locked() {
                    lm.set_symbol_identity_isolated(sym);
                }
            } else {
                lm.set_attribute(sym, varnode_flags::namelock | varnode_flags::typelock);
            }
        }
        Some(ct) => {
            lm.retype_symbol(sym, ct).map_err(|e| e.explain().to_string())?;
            lm.set_attribute(sym, varnode_flags::typelock);
            if bound_size.is_some() {
                lm.set_symbol_isolated(sym, true);
            }
            if !newname.is_empty() && (newname != current || aliased) {
                lm.rename_symbol(sym, newname).map_err(|e| e.explain().to_string())?;
                lm.set_attribute(sym, varnode_flags::namelock);
            }
        }
    }
    if let Some(parameter) = parameter {
        crate::kuna_paramasserts::apply(fd, sym, parameter);
    }
    fd.kuna_record_directive_symbol(DirectiveSymbol { symbol: sym, printed: current, bound: None, retyped: false, unit_type: None, resized: None });
    if retype_given {
        fd.kuna_set_directive_retype(sym, unit_type);
    }
    if let Some(width) = width.filter(|_| resized) {
        fd.kuna_set_directive_resized(sym, width);
    }
    Ok(Some(sym))
}

/// The local `name` reads as ([`resolve_local`]), else the one a print of the
/// function declares under it ([`resolve_shown`]), with the name the
/// directive is recorded under.
fn resolve_target(
    fd: &mut Funcdata,
    name: &str,
    renaming_to: Option<&str>,
    maxduplicates: u32,
    arch: Option<&Architecture>,
) -> Result<(LocalTarget, String), String> {
    match resolve_local(fd, name, renaming_to, maxduplicates) {
        Ok(target) => Ok((target, name.to_string())),
        Err(error) if error.starts_with("Ambiguous name") => Err(error),
        Err(error) => match arch.and_then(|arch| resolve_shown(fd, arch, name, maxduplicates)) {
            Some(found) => found,
            None => Err(error),
        },
    }
}

/// Keep the local `name` resolves to from merging with other variables (C++
/// `IfcIsolate`, `Symbol::setIsolated`): its Symbol is isolated, which also
/// locks the type it has. A printed local no Symbol backs gets one over its
/// storage, as a `type` directive stating its present type would map. A
/// stack local or a parameter keeps the type the analysis gives it, and the
/// next decompile isolates it again by its storage
/// (`kuna_decomp::kuna_isolated`).
pub fn isolate_local(
    fd: &mut Funcdata,
    name: &str,
    maxduplicates: u32,
    arch: Option<&Architecture>,
) -> Result<SymbolId, String> {
    let number = library_number(fd, name);
    let name = number.as_deref().unwrap_or(name);
    let (target, name) = resolve_target(fd, name, None, maxduplicates, arch)?;
    match target {
        LocalTarget::Printed(target) => {
            let symbol = bind_printed_local(fd, &target, "", target.dtype.clone(), true)?;
            fd.kuna_record_directive_symbol(DirectiveSymbol {
                symbol,
                printed: name,
                bound: Some((target.addr.clone(), target.size, target.high)),
                retyped: true,
                unit_type: None,
                resized: None,
            });
            Ok(symbol)
        }
        LocalTarget::Symbol(sym) => {
            crate::kuna_resizelocal::check_covered(fd, sym)?;
            let bound = fd.kuna_directive_symbols().iter().any(|d| d.symbol == sym && d.bound.is_some());
            let lm = fd.get_scope_local_mut().ok_or_else(|| "Function has no local scope".to_string())?;
            if bound {
                lm.set_symbol_isolated(sym, true);
                return Ok(sym);
            }
            lm.set_symbol_identity_isolated(sym);
            let printed = lm.database().symbol(sym).name.clone();
            fd.kuna_record_directive_symbol(DirectiveSymbol { symbol: sym, printed, bound: None, retyped: false, unit_type: None, resized: None });
            Ok(sym)
        }
    }
}

/// Does any varnode live in `sym`'s storage? A local only ever reached
/// through its address has none, so there is no instance to carry a unit
/// retype to and its Symbol takes the type, as its storage is the variable's
/// whole identity.
fn symbol_storage_has_varnodes(fd: &Funcdata, sym: SymbolId) -> bool {
    let Some(lm) = fd.get_scope_local() else { return false };
    let storage: Vec<(Address, int4)> = lm
        .named_symbol_storage()
        .into_iter()
        .filter(|(s, ..)| *s == sym)
        .map(|(_, addr, size, _)| (addr, size))
        .collect();
    fd.vbank().iter_loc().any(|vn| {
        fd.vbank().get(vn).is_some_and(|v| {
            !v.is_constant()
                && !v.is_annotation()
                && storage.iter().any(|(addr, size)| {
                    v.get_addr().get_space().map(|s| s.get_index()) == addr.get_space().map(|s| s.get_index())
                        && v.get_addr().get_offset() < addr.get_offset().wrapping_add(*size as u64)
                        && addr.get_offset() < v.get_addr().get_offset().wrapping_add(v.get_size() as u64)
                })
        })
    })
}

/// Find the HighVariable the printer declared as `name`; `Ok(None)` when no
/// high answers to it.  `touched` is the batch so far.
fn resolve_printed_local(
    fd: &mut Funcdata,
    name: &str,
    _touched: &[DirectiveSymbol],
    maxduplicates: u32,
) -> Result<Option<PrintedLocal>, String> {
    let ids = printed_highs(fd, name);
    match ids.len() {
        0 => Ok(None),
        1 => printed_local(fd, ids[0], name, maxduplicates),
        n => Err(format!("More than one variable named: {name} ({n})")),
    }
}

/// The storage a directive binds for the printed local `high`, shown as
/// `name`; `Ok(None)` when a Symbol already owns that storage.
fn printed_local(
    fd: &mut Funcdata,
    high: HighVariableId,
    name: &str,
    maxduplicates: u32,
) -> Result<Option<PrintedLocal>, String> {
    let ids = [high];
    let rep = fd
        .high_name_representative(ids[0])
        .ok_or_else(|| format!("No storage for: {name}"))?;
    let (addr, size, dtype, written, def) = {
        let v = fd.vbank().get(rep).ok_or_else(|| format!("No storage for: {name}"))?;
        (v.get_addr().clone(), v.get_size(), v.get_type().clone(), v.is_written(), v.get_def())
    };
    let stable = addr.get_space().is_some_and(|space|
        !matches!(space.get_type(), IPTR_INTERNAL | IPTR_JOIN | IPTR_CONSTANT));
    if !stable {
        return dynamic_target(fd, ids[0], rep, addr, size, dtype, maxduplicates).map(Some);
    }
    // The replay key is storage + a native definition address, not just a
    // register. Prove this anchor names only the selected high; several p-code
    // definitions can share an instruction address, so PC alone is not always
    // sufficient. Keep those cases rejected until a richer witness exists.
    let usepoint = match def.filter(|_| written).and_then(|op| fd.obank().get(op)) {
        Some(op) => op.get_addr().clone(),
        None => &fd.get_address().clone() + -1,
    };
    let ambiguous = fd.vbank().iter_loc().any(|vn| {
        let Some(v) = fd.vbank().get(vn) else { return false };
        if v.get_addr() != &addr || v.get_size() != size || v.get_high() == Some(ids[0]) {
            return false;
        }
        let at = match v.get_def().and_then(|op| fd.obank().get(op)) {
            Some(op) if v.is_written() => op.get_addr().clone(),
            _ => &fd.get_address().clone() + -1,
        };
        at == usepoint
    });
    if ambiguous {
        return dynamic_target(fd, ids[0], rep, addr, size, dtype, maxduplicates).map(Some);
    }
    // These are already separate HighVariables; selecting them does not request
    // a merge or a split. Their logical covers can overlap after COPY
    // propagation (the earlier register value was saved elsewhere), even though
    // their native definitions select different register incarnations. The
    // unique definition anchor above, not cover interference, identifies the
    // Symbol on replay. bind_printed_local makes that Symbol isolated so later
    // merging cannot erase its identity.
    // The scope already owns this storage, so the high is a stack local or a
    // parameter the by-name query missed.  Mapping a second Symbol over storage
    // a Symbol already covers would put two entries on one stack slot, so this is
    // a miss.
    if fd
        .get_scope_local()
        .is_some_and(|lm| lm.query_container_for_link(&addr, &usepoint).is_some())
    {
        return Ok(None);
    }
    Ok(Some(PrintedLocal {
        high: ids[0],
        addr,
        size,
        usepoint,
        dtype,
        dynamic_hash: None,
    }))
}

/// A native operation plus its dataflow hash anchors storage that is renumbered.
fn dynamic_target(
    fd: &mut Funcdata,
    high: HighVariableId,
    rep: VarnodeId,
    addr: Address,
    size: int4,
    dtype: Rc<Datatype>,
    maxduplicates: u32,
) -> Result<PrintedLocal, String> {
    let (hash, usepoint) = kuna_decomp::dynamic::dynamic_unique_hash(rep, maxduplicates, fd)
        .map_err(|error| error.explain().to_string())?;
    let found = (hash != 0).then(|| {
        kuna_decomp::dynamic::DynamicHash::new().find_varnode(fd, &usepoint, hash)
    }).flatten();
    if !found.and_then(|id| fd.vbank().get(id))
        .is_some_and(|v| v.get_high() == Some(high) && v.get_size() == size)
    {
        return Err("Unable to identify the selected variable uniquely for replay".to_string());
    }
    Ok(PrintedLocal { high, addr, size, usepoint, dtype, dynamic_hash: Some(hash) })
}

/// The words C reserves, which no declaration can use as a variable's name.
pub(crate) const C_KEYWORDS: &[&str] = &[
    "alignas", "alignof", "auto", "bool", "break", "case", "char", "const", "constexpr", "continue",
    "default", "do", "double", "else", "enum", "extern", "false", "float", "for", "goto", "if",
    "inline", "int", "long", "nullptr", "register", "restrict", "return", "short", "signed",
    "sizeof", "static", "static_assert", "struct", "switch", "thread_local", "true", "typedef",
    "typeof", "typeof_unqual", "union", "unsigned", "void", "volatile", "while", "_Alignas",
    "_Alignof", "_Atomic", "_BitInt", "_Bool", "_Complex", "_Decimal128", "_Decimal32",
    "_Decimal64", "_Generic", "_Imaginary", "_Noreturn", "_Static_assert", "_Thread_local",
];

/// Refuse a new local name the declaration could not print as a name: a C
/// keyword (`int int;`) or a type the program knows by that name.
fn check_local_name(fd: &Funcdata, newname: &str) -> Result<(), String> {
    if newname.is_empty() {
        return Ok(());
    }
    if C_KEYWORDS.contains(&newname) {
        return Err(format!("`{newname}` is a C keyword, not a usable local name"));
    }
    let is_type = fd
        .get_arch()
        .types()
        .is_some_and(|types| types.find_by_name(newname).ok().flatten().is_some());
    if is_type {
        return Err(format!("`{newname}` names a type, not a usable local name"));
    }
    Ok(())
}

/// A Symbol covers `ct.get_size()` bytes from the storage address, so a type
/// wider than the target is a statement about the NEXT variable along: `type
/// v1 char *` on a 4-byte `v1 // eax` maps 8 bytes at EAX's address, i.e. RAX,
/// and comes back `applied` with `v1` untouched.  The width is the one thing
/// the caller cannot see from the C, so say it.  A local on the stack is the one
/// kind that can take another width ([`crate::kuna_resizelocal`]).
fn check_width(size: int4, ct: &Datatype) -> Result<(), String> {
    if ct.get_size() != size {
        return Err(format!(
            "Storage is {size} bytes, the stated type is {}, and only a stack local with a slot of its own can change its width",
            ct.get_size()
        ));
    }
    Ok(())
}

/// Map an isolated, locked Symbol over a printed local's storage — the mapping
/// `type varnode %REG(pc)` makes, keyed by the emitter's identifier instead of a
/// hand-written varnode specifier.
///
/// Unlike C++ `IfcTypeVarnode` this does not clear the analysis: every caller
/// decompiles again from the scope, and the pass's HighVariables are what the
/// rest of the batch resolves its identifiers against (see the module docs).
///
/// An EMPTY `name` -- what a bare `type v6 <T>` passes, since it states no
/// identifier -- leaves the Symbol for the naming pass to number, and that is
/// deliberate.  Binding the printed identifier back as a namelocked Symbol reads
/// better (the target keeps the name the caller typed) but produced INVALID C
/// when the `vN` allocator did not consult the scope: it handed the same `v5` to
/// an unrelated temporary and the printer declared `v5` twice in one body
/// (measured on the witness for `type v5 char *` and `type v7 short`).  The
/// naming pass gives it back the number its pieces had (`kuna_stablenames`),
/// and an explicit `type v6 <T> <newname>` pins a name outright.
fn bind_printed_local(
    fd: &mut Funcdata,
    target: &PrintedLocal,
    name: &str,
    ct: Rc<Datatype>,
    lock_type: bool,
) -> Result<SymbolId, String> {
    check_width(target.size, &ct)?;
    let scope = fd
        .get_scope_local_mut()
        .ok_or_else(|| "Function has no local scope".to_string())?;
    let sym = match target.dynamic_hash {
        Some(hash) => scope.add_dynamic_symbol(name, ct, &target.usepoint, hash),
        None => scope.add_symbol(name, ct, &target.addr, &target.usepoint),
    }.map_err(|error| error.explain().to_string())?;
    if lock_type {
        scope.set_attribute(sym, varnode_flags::typelock);
        scope.set_symbol_isolated(sym, true);
    }
    if !name.is_empty() {
        scope.set_attribute(sym, varnode_flags::namelock);
    }
    Ok(sym)
}

/// A variable named by where the function keeps it and the lowest address of
/// an instruction that defines it: the operand `name` and `type` take in place
/// of a printed name (`docs/cli.md`, "A key names a local").
///
/// `%<register>@<definition>` names a variable in exactly that register, never
/// a wider or narrower one; `stack<+|->0x<offset>@<definition>` one whose first
/// byte is at that offset from the stack pointer's value at the function's
/// entry. The definition is `0x<address>`, the lowest address of an
/// instruction that writes the variable in that storage, or `none` when none
/// does. A phi node and a call's possible write (`MULTIEQUAL`, `INDIRECT`) are
/// no instruction writing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableKey {
    pub storage: KeyStorage,
    pub defined_at: Option<u64>,
}

/// Where a [`VariableKey`]'s variable is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyStorage {
    /// A register, by the name the processor specification gives it, or by
    /// that name in another case when only one register answers to it.
    Register(String),
    /// A stack slot, by its offset from the stack pointer at entry.
    Stack(i64),
}

impl fmt::Display for VariableKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.storage {
            KeyStorage::Register(register) => write!(f, "register {register}"),
            KeyStorage::Stack(offset) if *offset < 0 => {
                write!(f, "the stack slot at -{:#x}", offset.unsigned_abs())
            }
            KeyStorage::Stack(offset) => write!(f, "the stack slot at {offset:#x}"),
        }?;
        match self.defined_at {
            Some(address) => write!(f, " first defined at {address:#x}"),
            None => f.write_str(" that no instruction defines"),
        }
    }
}

impl VariableKey {
    const FORMS: &'static str = "a key is %<register>@<definition> or \
        stack<+|->0x<offset>@<definition>, where the definition is 0x<address> or none";

    /// The key `text` spells, or `None` when `text` is no key: a key starts
    /// with `%`, `stack+` or `stack-`, which no C identifier does.
    pub fn parse(text: &str) -> Option<Result<Self, String>> {
        let register = text.strip_prefix('%');
        if register.is_none() && !text.starts_with("stack+") && !text.starts_with("stack-") {
            return None;
        }
        let bad = |why: &str| format!("`{text}` is not a variable key: {why}; {}", Self::FORMS);
        let Some((storage, definition)) = text.rsplit_once('@') else {
            return Some(Err(bad("it has no @<definition>")));
        };
        let defined_at = match definition {
            "none" => None,
            _ => match hex(definition) {
                Some(address) => Some(address),
                None => return Some(Err(bad("its definition is neither 0x<address> nor none"))),
            },
        };
        let storage = match register {
            Some(_) => {
                let name = &storage[1..];
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    return Some(Err(bad("its register is not a register name")));
                }
                KeyStorage::Register(name.to_string())
            }
            None => {
                let (negative, digits) = match storage.strip_prefix("stack-") {
                    Some(digits) => (true, digits),
                    None => (false, &storage["stack+".len()..]),
                };
                let magnitude = hex(digits).ok_or_else(|| bad("its offset is not 0x<offset>"));
                let offset = magnitude.and_then(|magnitude| {
                    let offset = if negative {
                        0i64.checked_sub_unsigned(magnitude)
                    } else {
                        i64::try_from(magnitude).ok()
                    };
                    offset.ok_or_else(|| bad("its offset does not fit in 64 bits"))
                });
                match offset {
                    Ok(offset) => KeyStorage::Stack(offset),
                    Err(error) => return Some(Err(error)),
                }
            }
        };
        Some(Ok(Self { storage, defined_at }))
    }
}

/// `0x` and lowercase or uppercase hexadecimal digits.
fn hex(text: &str) -> Option<u64> {
    let digits = text.strip_prefix("0x")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

/// One variable a [`VariableKey`] can name: a Symbol, which the naming pass
/// linked its highs to, or a printed local no Symbol backs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keyed {
    Symbol(SymbolId),
    High(HighVariableId),
}

/// The storage a key's variable must occupy.
struct KeyPlace {
    space: Rc<AddrSpace>,
    offset: u64,
    /// The register's width; `None` for a stack slot, which a key names by its
    /// first byte alone.
    size: Option<int4>,
}

impl KeyPlace {
    fn of(fd: &Funcdata, key: &VariableKey, arch: Option<&Architecture>) -> Result<Self, String> {
        match &key.storage {
            KeyStorage::Register(name) => {
                let arch = arch.ok_or_else(|| {
                    format!("{key} names a register, which needs the program's processor specification")
                })?;
                let found = registers_named(arch.translate(), name);
                let [storage] = &found[..] else {
                    return Err(format!(
                        "The processor specification has {} register named {name} in any case",
                        if found.is_empty() { "no" } else { "more than one" }
                    ));
                };
                let space = storage
                    .space
                    .clone()
                    .ok_or_else(|| format!("The processor specification gives register {name} no space"))?;
                let size = int4::try_from(storage.size)
                    .map_err(|_| format!("Register {name} is wider than any variable"))?;
                Ok(Self { space, offset: storage.offset, size: Some(size) })
            }
            KeyStorage::Stack(offset) => {
                let space = fd
                    .get_scope_local()
                    .map(|scope| Rc::clone(scope.get_space_id()))
                    .filter(|space| space.get_type() == IPTR_SPACEBASE)
                    .ok_or_else(|| format!("{key} names a stack slot, and the function has no stack frame"))?;
                let offset = space.wrap_offset(*offset as u64); // cast: two's complement, wrapped to the space
                Ok(Self { space, offset, size: None })
            }
        }
    }

    fn holds(&self, at: &Address, size: int4) -> bool {
        at.get_space().is_some_and(|space| space.get_index() == self.space.get_index())
            && at.get_offset() == self.offset
            && self.size.is_none_or(|width| width == size)
    }

    /// Does `size` bytes at `at` lie in the `extent` bytes from the key's place?
    fn within(&self, at: &Address, size: int4, extent: u64) -> bool {
        at.get_space().is_some_and(|space| space.get_index() == self.space.get_index())
            && self
                .space
                .wrap_offset(at.get_offset().wrapping_sub(self.offset))
                .checked_add(size.max(0) as u64) // cast: a non-negative size
                .is_some_and(|end| end <= extent)
    }
}

/// The storage of the registers `name` answers to: the one spelled so, or every
/// one spelled so in another case, as the C prints a register in lower case
/// (`xmm0_qa` is x86's `XMM0_Qa`). A back end that lists no registers is asked
/// for the two one-case spellings.
fn registers_named(translate: &dyn EngineTranslate, name: &str) -> Vec<VarnodeStorage> {
    if let Some(found) = translate.probe_register(name) {
        return vec![found];
    }
    let mut all = BTreeMap::new();
    translate.get_all_registers(&mut all);
    let mut spelled: Vec<String> =
        all.into_values().filter(|register| register.eq_ignore_ascii_case(name)).collect();
    if spelled.is_empty() {
        spelled = vec![name.to_ascii_uppercase(), name.to_ascii_lowercase()];
    }
    let mut found: Vec<VarnodeStorage> = Vec::new();
    for storage in spelled.iter().filter_map(|register| translate.probe_register(register)) {
        if !found.contains(&storage) {
            found.push(storage);
        }
    }
    found
}

/// The lowest address of an operation in `defs` that writes a variable: not
/// a phi node, and not a call's possible write.
fn first_definition(fd: &Funcdata, defs: impl Iterator<Item = kuna_decomp::context::OpId>) -> Option<u64> {
    defs.filter_map(|op| fd.obank().get(op))
        .filter(|op| !matches!(op.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT))
        .map(|op| op.get_addr().get_offset())
        .min()
}

/// The local `key` names, with the name the pass printed for it, which the
/// directive is recorded under so that the batch's later directives read it
/// as they read any other ([`resolve_local`]).
fn resolve_key(
    fd: &mut Funcdata,
    key: &VariableKey,
    maxduplicates: u32,
    arch: Option<&Architecture>,
) -> Result<(LocalTarget, String), String> {
    // The key uses the same instruction address as the listing. P-code
    // locations are byte offsets; stack displacements already count bytes.
    let defined_at = match key.defined_at {
        Some(at) => {
            let unit = fd.get_address().get_space().map_or(1, |s| s.get_word_size());
            Some(at.checked_mul(u64::from(unit)).ok_or_else(|| format!("Definition address out of range for {key}"))?)
        }
        None => None,
    };
    let place = KeyPlace::of(fd, key, arch)?;
    if place.size.is_none() {
        let object = kuna_decomp::kuna_stackobjects::objects(fd).iter().find(|object| {
            object.address.get_space().is_some_and(|space| space.get_index() == place.space.get_index())
                && place.space.wrap_offset(place.offset.wrapping_sub(object.address.get_offset()))
                    < object.size.max(0) as u64 // cast: a non-negative object size
        });
        if let Some(object) = object {
            return Err(format!(
                "{key} lies in the stack object {}, which a variable key does not name",
                object.name
            ));
        }
    }
    // Each variable with storage at the key's place, and the first
    // definition written there: in the register, or in the stack bytes from
    // the key's offset to the end of the widest instance that starts there.
    // A write the variable's other storage takes is not one, as a copy kept
    // in another register or slot is another variable to the key.
    let mut found: Vec<(Keyed, Option<u64>)> = Vec::new();
    let add = |found: &mut Vec<(Keyed, Option<u64>)>, keyed: Keyed, first: Option<u64>| {
        match found.iter_mut().find(|(other, _)| *other == keyed) {
            Some((_, at)) => *at = [*at, first].into_iter().flatten().min(),
            None => found.push((keyed, first)),
        }
    };
    // A high linked to a Symbol at an offset is a part of it, which no key
    // names. One of a register Symbol's whole width is the variable itself, as
    // a parameter's is.
    let registers: Vec<SymbolId> = fd
        .get_scope_local()
        .filter(|_| place.size.is_some())
        .map(|lm| lm.named_symbol_storage())
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, at, size, _)| place.holds(at, *size))
        .map(|(sym, ..)| sym)
        .collect();
    let highs: Vec<HighVariableId> = fd
        .high_bank()
        .iter()
        .filter(|(_, h)| {
            let whole = h.kuna_symbol_offset() == 0 && h.kuna_link_symbol().is_some_and(|sym| registers.contains(&sym));
            (h.kuna_symbol_offset() < 0 || whole) && !h.kuna_global()
        })
        .map(|(id, _)| id)
        .collect();
    for id in highs {
        let Some(h) = fd.high_bank().get(id) else { continue };
        let instances: Vec<_> = (0..h.num_instances())
            .filter_map(|i| fd.vbank().get(h.get_instance(i)))
            .filter(|v| !v.is_constant())
            .collect();
        let first_byte: Vec<_> = instances.iter().filter(|v| place.holds(v.get_addr(), v.get_size())).collect();
        if first_byte.is_empty() {
            continue;
        }
        let here: Vec<_> = match place.size {
            Some(_) => first_byte,
            None => {
                let extent = first_byte.iter().map(|v| v.get_size().max(0) as u64).max().unwrap_or(0); // cast: a non-negative size
                instances.iter().filter(|v| place.within(v.get_addr(), v.get_size(), extent)).collect()
            }
        };
        let keyed = h.kuna_link_symbol().map_or(Keyed::High(id), Keyed::Symbol);
        let defs: Vec<_> = here.iter().filter(|v| v.is_written()).filter_map(|v| v.get_def()).collect();
        let first = first_definition(fd, defs.into_iter());
        add(&mut found, keyed, first);
    }
    // A stack Symbol with no high at its first byte: a local reached through
    // its address, defined by the writes its highs take inside it.
    if place.size.is_none() {
        let symbols: Vec<(SymbolId, int4)> = fd
            .get_scope_local()
            .map(|lm| {
                lm.named_symbol_storage()
                    .into_iter()
                    .filter(|(_, at, size, _)| place.holds(at, *size))
                    .map(|(sym, _, size, _)| (sym, size))
                    .collect()
            })
            .unwrap_or_default();
        for (sym, size) in symbols {
            if found.iter().any(|(keyed, _)| *keyed == Keyed::Symbol(sym)) {
                continue;
            }
            let extent = size.max(0) as u64; // cast: a non-negative size
            let defs: Vec<_> = fd
                .high_bank()
                .iter()
                .filter(|(_, h)| h.kuna_link_symbol() == Some(sym))
                .flat_map(|(_, h)| (0..h.num_instances()).map(move |i| h.get_instance(i)))
                .filter_map(|vn| fd.vbank().get(vn))
                .filter(|v| v.is_written() && place.within(v.get_addr(), v.get_size(), extent))
                .filter_map(|v| v.get_def())
                .collect();
            let first = first_definition(fd, defs.into_iter());
            add(&mut found, Keyed::Symbol(sym), first);
        }
    }
    let matching: Vec<Keyed> =
        found.into_iter().filter(|(_, first)| *first == defined_at).map(|(keyed, _)| keyed).collect();
    let keyed = match matching[..] {
        [keyed] => keyed,
        [] => return Err(format!("No variable is {key}")),
        _ => return Err(format!("More than one variable is {key} ({})", matching.len())),
    };
    match keyed {
        Keyed::Symbol(sym) => {
            let name = fd
                .get_scope_local()
                .and_then(|lm| lm.database().try_symbol(sym).map(|symbol| symbol.name.clone()))
                .ok_or_else(|| format!("No symbol for {key}"))?;
            Ok((LocalTarget::Symbol(sym), name))
        }
        Keyed::High(high) => {
            let name = fd
                .high_bank()
                .get(high)
                .and_then(|h| kuna_decomp::kuna_libcnames::shown_number(fd, high).or(h.kuna_name()))
                .map(str::to_string)
                .ok_or_else(|| format!("{key} is printed inside an expression, not as a variable"))?;
            // An earlier directive in the batch bound it: the batch's Symbol
            // is the variable now.
            if let Some(bound) = fd
                .kuna_directive_symbols()
                .iter()
                .find(|d| d.bound.as_ref().is_some_and(|(_, _, h)| *h == high))
            {
                return Ok((LocalTarget::Symbol(bound.symbol), bound.printed.clone()));
            }
            match printed_local(fd, high, &name, maxduplicates)? {
                Some(target) => Ok((LocalTarget::Printed(target), name)),
                None => Err(format!("A Symbol the analysis did not link to {name} owns the storage of {key}")),
            }
        }
    }
}

#[cfg(test)]
mod key_tests {
    use super::{KeyStorage, VariableKey};

    fn parse(text: &str) -> Option<Result<VariableKey, String>> {
        VariableKey::parse(text)
    }

    #[test]
    fn a_key_is_a_register_or_a_stack_offset_and_the_first_definition() {
        assert_eq!(
            parse("%edi@0x1141"),
            Some(Ok(VariableKey { storage: KeyStorage::Register("edi".into()), defined_at: Some(0x1141) }))
        );
        assert_eq!(
            parse("stack-0x18@none"),
            Some(Ok(VariableKey { storage: KeyStorage::Stack(-0x18), defined_at: None }))
        );
        assert_eq!(
            parse("stack+0x8@0x401000"),
            Some(Ok(VariableKey { storage: KeyStorage::Stack(8), defined_at: Some(0x40_1000) }))
        );
        assert_eq!(
            parse("stack-0x8000000000000000@none"),
            Some(Ok(VariableKey { storage: KeyStorage::Stack(i64::MIN), defined_at: None }))
        );
        assert_eq!(
            VariableKey { storage: KeyStorage::Stack(-0x18), defined_at: Some(0x1141) }.to_string(),
            "the stack slot at -0x18 first defined at 0x1141"
        );
        assert_eq!(
            VariableKey { storage: KeyStorage::Register("edi".into()), defined_at: None }.to_string(),
            "register edi that no instruction defines"
        );
    }

    #[test]
    fn a_name_is_no_key_and_a_malformed_key_is_refused() {
        for name in ["v1", "stack", "stack_0x18", "local_18", "edi"] {
            assert_eq!(parse(name), None, "{name}");
        }
        for bad in [
            "%edi",
            "%@0x10",
            "%e-di@0x10",
            "%edi@1141",
            "%edi@0x",
            "%edi@None",
            "stack-18@none",
            "stack+0x@none",
            "stack-0x8000000000000001@none",
            "stack+0x8000000000000000@none",
        ] {
            assert!(matches!(parse(bad), Some(Err(_))), "{bad}");
        }
    }
}
