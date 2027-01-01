//! Whether a `type` directive may give a stack local a scalar of another width.
//!
//! A local's Symbol owns the frame bytes from its first one, so a wider type takes the bytes
//! after it and a narrower one gives some up. [`admit`] allows it where every read and write of
//! those bytes still prints on the bytes it touches: a wider local covers whole neighbours, whose
//! accesses become accesses to part of it, and what a narrower local gives up becomes locals of
//! its own (`kuna_decomp`'s `p3_dataflow/kuna_resizedlocal.rs` cuts the values across the end).
//! Everything else is refused before anything changes: C declares the bytes twice, or a pointer
//! reaches bytes its object no longer has. What a resize that is allowed did to the other locals
//! is checked afterwards (`kuna_resizecheck.rs`).

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_decomp::database::{symbol_category, SymbolId};
use kuna_decomp::funcdata::Funcdata;
use kuna_decomp::kuna_resizedlocal::Indexed;

use crate::kuna_hightarget::StackSlot;

/// The widths a refusal to give the local in `slot` a type of `stated` bytes starts with.
pub(crate) fn widths(slot: &StackSlot, stated: int4) -> String {
    let StackSlot { owned, declared, .. } = *slot;
    if owned == declared {
        return format!("Storage is {declared} bytes, the stated type is {stated}");
    }
    format!("Storage is {owned} bytes, declared as {declared}, the stated type is {stated}")
}

/// Refuse the change of the stack local `sym` in `slot` to a scalar of `stated` bytes, with the
/// reason, or allow it. Narrower is less than the C declares, as a pointer to the local reaches
/// what it declares; wider is more than the Symbol owns, as the next byte is another local's.
pub(crate) fn admit(fd: &Funcdata, sym: SymbolId, slot: &StackSlot, stated: int4) -> Result<(), String> {
    let refuse = |why: String| Err(format!("{} and {why}", widths(slot, stated)));
    let (addr, size) = (&slot.addr, slot.declared);
    let Some(scope) = fd.get_scope_local() else { return Ok(()) };
    if scope.database().symbol(sym).mapentry.iter().any(|&entry| {
        !scope.database().entry(scope.scope_id(), entry).uselimit.empty()
    }) {
        return refuse("the local holds its slot in only part of the function".into());
    }
    if stated < size {
        if let Some(at) = kuna_decomp::kuna_resizedlocal::taken_address(fd, addr, size) {
            let whose = match scope.containing_symbol_for_storage(&at) {
                Some((other, _)) if other != sym => {
                    format!("the address of `{}` among them", scope.database().symbol(other).name)
                }
                _ => "its address".into(),
            };
            return refuse(format!(
                "{whose} is taken, so the other bytes may be reached through it; an array or a \
                 structure states the extent of such a local"
            ));
        }
        return match kuna_decomp::kuna_resizedlocal::indexed(fd, addr, size) {
            None if stated > slot.owned => admit_wider(fd, sym, slot, stated),
            None => Ok(()),
            Some(Indexed::By) => refuse("it indexes a buffer on the stack, whose extent comes from its value".into()),
            Some(Indexed::Past(base)) => refuse(format!(
                "an index from the stack address {} may reach its other bytes; an array there states \
                 the extent",
                place(&base)
            )),
        };
    }
    admit_wider(fd, sym, slot, stated)
}

/// [`admit`] for the bytes past those the Symbol owns.
fn admit_wider(fd: &Funcdata, sym: SymbolId, slot: &StackSlot, stated: int4) -> Result<(), String> {
    let refuse = |why: String| Err(format!("{} and {why}", widths(slot, stated)));
    let addr = &slot.addr;
    let Some(scope) = fd.get_scope_local() else { return Ok(()) };
    let prior = fd.kuna_prior_names();
    let end = u128::from(addr.get_offset()) + stated.max(0) as u128; // cast: a non-negative size
    if addr.get_space().is_some_and(|space| end > u128::from(space.get_highest()) + 1) {
        return refuse("runs past the end of the stack".into());
    }
    for (other, at, owned, name) in scope.named_symbol_storage() {
        if other == sym || at.get_space().map(|space| space.get_index()) != addr.get_space().map(|space| space.get_index()) {
            continue;
        }
        let start = u128::from(at.get_offset());
        let width = kuna_decomp::kuna_resizedlocal::declared_width(fd, other).unwrap_or(owned).max(owned);
        let stop = start + width.max(0) as u128; // cast: a non-negative size
        // One that starts before this one is declared over it already.
        if start < u128::from(addr.get_offset()) || end <= start {
            continue;
        }
        if scope.symbol_category(other) == symbol_category::FUNCTION_PARAMETER {
            return refuse(format!("would cover the parameter `{name}`"));
        }
        let symbol = scope.database().symbol(other);
        if fd.kuna_directive_symbols().iter().any(|directive| directive.symbol == other) {
            return refuse(format!("would cover `{name}`, which another directive states"));
        }
        // An edit made before the last decompile is carried as a name or a type.
        let edited = prior.symbol_renames.contains_key(&(at.clone(), owned))
            || prior.renames.values().any(|given| *given == name)
            || prior.retypes.contains_key(&name);
        if edited || symbol.is_type_locked() || symbol.is_name_locked() {
            return refuse(format!("would cover `{name}`, which is already declared"));
        }
        if end < stop {
            return refuse(format!("would end inside `{name}`, whose {width} bytes start {} bytes in", start - u128::from(addr.get_offset())));
        }
    }
    if !scope.is_mapped_throughout(addr, stated) {
        return refuse("would cover a saved register, the return address or a call's arguments".into());
    }
    Ok(())
}

/// Refuse `stated` bytes of a scalar at `addr`, for the local `sym`, where they end with an array
/// and the C needs that array to name its end.
pub(crate) fn check_walk(fd: &Funcdata, sym: SymbolId, addr: &Address, stated: int4) -> Result<(), String> {
    use kuna_decomp::kuna_resizedlocal::ArrayEnd;
    let Some((array, end)) = kuna_decomp::kuna_resizedlocal::array_end(fd, addr, stated) else { return Ok(()) };
    let array = if array == sym { "this array" } else { "an array it would cover" };
    Err(match end {
        ArrayEnd::Walked => format!(
            "A pointer walks {array} to its end, an address only an array there can name; state the \
             element type and count instead"
        ),
        ArrayEnd::Unnamed => format!(
            "The function uses the address where {array} ends, which no other local can name; state \
             the element type and count instead"
        ),
    })
}

/// A frame address as the declarations' storage comments write it.
fn place(at: &Address) -> String {
    let bits = at.get_space().map_or(8, |space| space.get_addr_size()) * 8;
    let offset = kuna_base::address::sign_extend(at.get_offset() as i64, bits as int4 - 1); // cast: a two's complement offset
    format!("{}{:#x}", if offset < 0 { "stack - " } else { "stack + " }, offset.unsigned_abs())
}

/// Refuse a directive on `sym` where a local an earlier directive resized now holds its bytes.
pub(crate) fn check_covered(fd: &Funcdata, sym: SymbolId) -> Result<(), String> {
    let resized: Vec<_> = fd.kuna_directive_symbols().iter().filter(|d| d.resized.is_some() && d.symbol != sym).collect();
    let Some(scope) = fd.get_scope_local().filter(|_| !resized.is_empty()) else { return Ok(()) };
    let storage = scope.named_symbol_storage();
    let place = |sym: SymbolId| storage.iter().find(|(other, ..)| *other == sym);
    let Some((_, addr, size, name)) = place(sym) else { return Ok(()) };
    for by in resized {
        let Some((_, at, width, _)) = place(by.symbol) else { continue };
        if addr.overlap(0, at, *width) >= 0 || at.overlap(0, addr, *size) >= 0 {
            return Err(format!(
                "`{name}` is part of `{}` now, which an earlier directive gave {width} bytes",
                by.printed
            ));
        }
    }
    Ok(())
}
