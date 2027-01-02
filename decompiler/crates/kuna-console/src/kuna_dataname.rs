//! `data-name <addr> <name>`: the name of program data, and nothing else of it.
//!
//! `data` names a global by declaring it, so it states a type, an extent and a
//! lock too, and each of them changes the C. A name alone changes the name: a
//! symbol that starts at the address keeps its type, its extent and its locks
//! under the new name, and an address no symbol covers gets no symbol, because
//! one of any size would split or join the accesses there. The printer gives the
//! name where it would spell the address
//! ([`kuna_decomp::architecture::Architecture::stated_data_names`]).

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_decomp::architecture::{Architecture, StatedDataName};
use kuna_decomp::database::{Database, ScopeId, SymbolId};
use kuna_decomp::varnode::varnode_flags::{namelock, typelock};

use crate::assertions::Body;
use crate::engine::ConsoleProgram;

/// Names the data at `units` `name`, or says why it cannot be so named. The
/// last name stated for an address is the one it has.
pub(crate) fn apply(prog: &mut ConsoleProgram, units: u64, name: &str) -> Result<(), String> {
    let addr = plain_data_addr(prog, units)?;
    let vma = addr.get_offset();
    check_name(prog, name)?;
    check_data(prog, vma)?;
    let symbol = match covering(&prog.arch().symboltab, &addr) {
        Some((_, first)) if first != addr => {
            let first = first.get_offset();
            return Err(format!("{vma:#x} is inside the object at {first:#x}, which has a name or a type of its own"));
        }
        covering => covering.map(|(symbol, _)| symbol),
    };
    check_free(prog, &addr, symbol, name)?;
    let arch = prog.arch_mut();
    let mut before = None;
    if let (Some(symbol), Some(global)) = (symbol, arch.symboltab.get_global_scope()) {
        let had = arch.symboltab.symbol(symbol);
        before = Some((had.scope, had.get_name().to_string()));
        respell(&mut arch.symboltab, symbol, global, name).map_err(|e| e.explain().to_string())?;
    }
    if let Some(earlier) = arch.stated_data_names.remove(&vma) {
        arch.types_impl().kuna_free_data_name(&earlier.name);
        before = earlier.before;
    }
    arch.stated_data_names.insert(vma, StatedDataName { name: name.to_string(), before });
    arch.types_impl().kuna_take_data_name(name, vma);
    Ok(())
}

/// Removes the name stated for the data at `addr`, which a declaration of the
/// data itself replaces, and returns it.
pub(crate) fn replaced(arch: &mut Architecture, addr: &Address) -> Option<StatedDataName> {
    let data = arch.manage().get_default_data_space().map(|space| space.get_index());
    if addr.get_space().map(|space| space.get_index()) != data {
        return None;
    }
    let stated = arch.stated_data_names.remove(&addr.get_offset())?;
    arch.types_impl().kuna_free_data_name(&stated.name);
    Some(stated)
}

/// Removes the name stated for the data at `addr`, where code or an import is
/// declared. A symbol there takes back the name it had before.
fn forget(prog: &mut ConsoleProgram, addr: &Address) {
    let Some(stated) = replaced(prog.arch_mut(), addr) else { return };
    let db = &mut prog.arch_mut().symboltab;
    let symbol = covering(db, addr)
        .filter(|(symbol, first)| first == addr && db.symbol(*symbol).get_name() == stated.name);
    if let (Some((symbol, _)), Some((scope, name))) = (symbol, stated.before) {
        // A symbol that cannot move keeps the stated name.
        let _ = respell(db, symbol, scope, &name);
    }
}

/// Refuses `name` for what is declared at `addr` when it is stated for data
/// elsewhere, as the data's name is refused when it is stated second.
pub(crate) fn check_unstated(arch: &Architecture, addr: &Address, name: &str) -> Result<(), String> {
    let mut stated = arch.stated_data_names.iter();
    match stated.find(|&(&vma, given)| given.name == name && vma != addr.get_offset()) {
        Some((vma, _)) => Err(format!("`{name}` is the name stated for the data at {vma:#x}")),
        None => Ok(()),
    }
}

/// Removes the names stated for data in the `size` bytes at `first`, which a
/// function, an import's slot or a data `object` is declared over. Inside an
/// object, data with a symbol of its own keeps its name.
pub(crate) fn forget_under(prog: &mut ConsoleProgram, first: &Address, size: u64, object: bool) {
    let data = prog.arch().manage().get_default_data_space().map(|space| space.get_index());
    let Some(space) = first.get_space().filter(|space| Some(space.get_index()) == data).cloned() else { return };
    let start = first.get_offset();
    let stated = prog.arch().stated_data_names.range(start..start.saturating_add(size));
    let under: Vec<u64> = stated.map(|(&vma, _)| vma).collect();
    for vma in under {
        let at = Address::new(space.clone(), vma);
        let own = object && covering(&prog.arch().symboltab, &at).is_some_and(|(_, first)| first == at);
        if !own {
            forget(prog, &at);
        }
    }
}

/// Once every directive is applied: removes the names a function covers whose
/// extent no directive states, and says why of each `data-name` that no longer holds.
pub(crate) fn settle(prog: &mut ConsoleProgram) {
    let Some(space) = prog.arch().manage().get_default_data_space().cloned() else { return };
    let stated: Vec<u64> = prog.arch().stated_data_names.keys().copied().collect();
    if !stated.is_empty() {
        for (&vma, function) in stated.iter().zip(prog.entries_containing(&stated)) {
            if function.is_some() {
                forget(prog, &Address::new(space.clone(), vma));
            }
        }
    }
    let directives = prog.assertions().to_vec();
    for (slot, mut outcome) in prog.assertion_outcomes().into_iter().enumerate() {
        let Body::DataName { addr, name } = &directives[slot].body else { continue };
        let Ok(at) = crate::assertions::data_addr(prog, *addr) else { continue };
        let vma = at.get_offset();
        let now = prog.arch().stated_data_names.get(&vma).map(|stated| &stated.name);
        let db = &prog.arch().symboltab;
        // A declaration of the same name there keeps it.
        let kept = now.is_none()
            && covering(db, &at).is_some_and(|(symbol, first)| first == at && db.symbol(symbol).get_name() == name);
        if outcome.status != "applied" || now == Some(name) || kept {
            continue;
        }
        outcome.detail = Some(replaced_by(vma, now));
        prog.set_assertion_outcome(slot, outcome);
    }
}

/// Why a name stated for the data at `vma` no longer holds: its name is `now`,
/// or a declaration has the address.
pub(crate) fn replaced_by(vma: u64, now: Option<&String>) -> String {
    match now {
        Some(now) => format!("a later statement names the data at {vma:#x} `{now}`"),
        None => format!("a later declaration at or over {vma:#x} replaces this name"),
    }
}

/// Puts `symbol`, data mapped at one place, in `scope` under the name `name`,
/// with the type, the locks and the origin it has. A symbol that cannot be put there is an
/// error before it is removed.
pub(crate) fn respell(db: &mut Database, symbol: SymbolId, scope: ScopeId, name: &str) -> KunaResult<()> {
    let data = db.symbol(symbol);
    let sized = data.dtype.clone().filter(|ty| ty.get_size() > 0);
    let ([entry], Some(ty)) = (data.mapentry.as_slice(), sized) else {
        return Err(KunaError::lowlevel("the symbol there has no type or is mapped at more than one place"));
    };
    let addr = db.entry(data.scope, *entry).get_addr().clone();
    let locks = data.flags & (namelock | typelock);
    let user_declared = data.user_declared;
    db.remove_symbol(symbol);
    let (moved, _) = db.add_symbol_mapped(scope, name, ty, &addr, &Address::new_invalid())?;
    db.set_attribute(moved, locks);
    db.symbol_mut(moved).user_declared = user_declared;
    Ok(())
}

/// The address `units` names, on a target where one number names one byte of
/// code or data.
fn plain_data_addr(prog: &ConsoleProgram, units: u64) -> Result<Address, String> {
    let manage = prog.arch().manage();
    let index = manage.get_default_code_space().map(|space| space.get_index());
    let plain = manage
        .get_default_data_space()
        .is_some_and(|space| Some(space.get_index()) == index && space.get_word_size() == 1);
    if !plain {
        return Err("this target keeps data in a space of its own or addresses it by words, \
                    so the address does not say which byte is named"
            .into());
    }
    crate::assertions::data_addr(prog, units)
}

/// Refuses a name C could not read as the data's: no identifier, a keyword, a
/// macro of the exported header, a type (`undefined<N>` too, which the header
/// declares) or an enumerator.
fn check_name(prog: &ConsoleProgram, name: &str) -> Result<(), String> {
    if !crate::kuna_projectfunctionnames::identifier(name) || crate::kuna_hightarget::C_KEYWORDS.contains(&name) {
        return Err(format!("`{name}` is not a C identifier"));
    }
    if kuna_decomp::kuna_callprototypes::header_macros(prog.arch()).contains(name) {
        return Err(format!("`{name}` is a macro of the exported C's header"));
    }
    let undefined = name.strip_prefix("undefined").is_some_and(|width| width.bytes().all(|c| c.is_ascii_digit()));
    if undefined || prog.arch().types().find_by_name(name).ok().flatten().is_some() {
        return Err(format!("`{name}` names a type"));
    }
    if prog.arch().types_impl().has_enumerator(name) {
        return Err(format!("`{name}` names an enumeration's constant"));
    }
    Ok(())
}

/// Refuses an address that holds no data to name: unmapped, code, or an
/// import's slot, whose name is the import's.
fn check_data(prog: &ConsoleProgram, vma: u64) -> Result<(), String> {
    if !prog.vma_is_mapped(vma) && !prog.vma_bytes_mapped(vma) {
        return Err(format!("no byte of the image is at {vma:#x}"));
    }
    if prog.is_import_slot(vma) {
        return Err(format!("{vma:#x} is an import's slot, which has the import's name (`import` states it)"));
    }
    if prog.find_entry_at(vma).is_some() {
        return Err(format!("a function starts at {vma:#x} (`function` names it)"));
    }
    match prog.entries_containing(&[vma]).pop().flatten() {
        Some(function) => Err(format!("{vma:#x} is inside the code of `{}`", function.name)),
        None => Ok(()),
    }
}

/// Refuses a name something else has: a function, data elsewhere, another
/// symbol than `own`, or the address its own spelling states.
fn check_free(prog: &ConsoleProgram, addr: &Address, own: Option<SymbolId>, name: &str) -> Result<(), String> {
    let vma = addr.get_offset();
    let db = &prog.arch().symboltab;
    let digits = name.strip_prefix("dat_").or_else(|| name.strip_prefix("DAT_"));
    let spelled = digits.and_then(|digits| u64::from_str_radix(digits, 16).ok());
    let taken = prog.has_symbol_spelled(name)
        || spelled.is_some_and(|other| other != vma)
        || check_unstated(prog.arch(), addr, name).is_err()
        || prog.names_other_data(name, vma)
        || db.get_global_scope().is_some_and(|scope| {
            db.find_by_name(scope, name).into_iter().any(|symbol| Some(symbol) != own)
        });
    if taken {
        return Err(format!("`{name}` is the name of something else in this program"));
    }
    Ok(())
}

/// The smallest data symbol over `addr` in the global scope and the namespaces
/// below it, and the address it starts at.
fn covering(db: &Database, addr: &Address) -> Option<(SymbolId, Address)> {
    let mut scopes: Vec<_> = db.get_global_scope().into_iter().collect();
    let mut entries = Vec::new();
    while let Some(scope) = scopes.pop() {
        let found = db.find_container(scope, addr, 1, &Address::new_invalid());
        entries.extend(found.map(|entry| db.entry(scope, entry)));
        scopes.extend(db.scope(scope).children.values().copied().filter(|&child| !db.scope(child).is_functional));
    }
    let entry = entries.into_iter().min_by_key(|entry| entry.get_size())?;
    Some((entry.symbol, entry.get_addr().clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpace};
    use kuna_decomp::dtype::{type_metatype, Datatype};
    use std::rc::Rc;

    #[test]
    fn a_respelled_symbol_keeps_its_origin() {
        let register =
            Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 8, 1, 1, addrspace_flags::hasphysical, 0, 0));
        let at = Address::new(register, 0xa0);
        for user in [true, false] {
            let mut db = Database::new(true);
            let global = db.find_create_scope(0, "", None, 2).unwrap();
            let ty = Rc::new(Datatype::new(8, type_metatype::TYPE_UINT));
            let (symbol, _) = db.add_symbol_mapped(global, "state", ty, &at, &Address::new_invalid()).unwrap();
            db.set_attribute(symbol, namelock | typelock);
            db.symbol_mut(symbol).user_declared = user;
            respell(&mut db, symbol, global, "mode").unwrap();
            let (moved, _) = covering(&db, &at).unwrap();
            assert_eq!(db.symbol(moved).get_name(), "mode");
            assert_eq!(db.symbol(moved).user_declared, user);
            assert_eq!(db.build_global_query().is_declared_register(&at, 8), user);
        }
    }
}
