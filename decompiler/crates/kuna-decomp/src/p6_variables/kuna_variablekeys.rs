//! (kuna `variablekeys`) A key that names a variable without its printed name
//! (P6).
//!
//! A printed name follows the output, so `v1` of one render can be another
//! variable in the next. A [`VariableKey`] names one by where the function keeps
//! it and the lowest address of an instruction that defines it. The printer
//! keeps, beside each variable it declares, the key that names that variable and
//! no other of the function ([`of_local`], [`of_parameter`], read through
//! [`crate::kuna_syntaxtree`]), or why there is none.
//!
//! [`PlacedVariables`] indexes a function's variables by their storage, built
//! once per render, so a declaration's key costs no walk of every variable.
//! Nothing here feeds the IR or the emitted C.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::space::spacetype::IPTR_SPACEBASE;
use kuna_base::space::{AddrSpace, VarnodeStorage};
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{HighVariableId, OpId};
use crate::database::{symbol_category, SymbolId};
use crate::engine_translate::EngineTranslate;
use crate::fspec::ProtoParameter;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashMap;
use crate::kuna_syntaxtree::Home;

/// A variable named by where the function keeps it and the lowest address of
/// an instruction that defines it.
///
/// A register names a variable in exactly that register, never a wider or
/// narrower one; a stack slot one whose first byte is there. A phi node and a
/// call's possible write (`MULTIEQUAL`, `INDIRECT`) are no instruction writing
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableKey {
    /// Where the variable is kept.
    pub storage: KeyStorage,
    /// The lowest address of an instruction that writes the variable there;
    /// `None` when none does.
    pub defined_at: Option<u64>,
}

/// Where a [`VariableKey`]'s variable is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyStorage {
    /// A register, by the processor's name for it, in lower case.
    Register(String),
    /// A stack slot, by its offset from the stack pointer at entry.
    Stack(i64),
}

impl fmt::Display for KeyStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Register(register) => write!(f, "register {register}"),
            Self::Stack(offset) if *offset < 0 => {
                write!(f, "the stack slot at -{:#x}", offset.unsigned_abs())
            }
            Self::Stack(offset) => write!(f, "the stack slot at {offset:#x}"),
        }
    }
}

impl fmt::Display for VariableKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.storage.fmt(f)?;
        match self.defined_at {
            Some(address) => write!(f, " first defined at {address:#x}"),
            None => f.write_str(" that no instruction defines"),
        }
    }
}

/// One variable a [`VariableKey`] can name: a Symbol, which the naming pass
/// linked its highs to, or a printed local no Symbol backs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keyed {
    Symbol(SymbolId),
    High(HighVariableId),
}

/// The registers `name` can mean: the one spelled exactly so, else every one
/// spelled so in another case (`xmm0_qa` is x86's `XMM0_Qa`). A back end that
/// lists no registers is asked for the two one-case spellings.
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

/// The storage a key's variable must occupy.
struct KeyPlace {
    space: Rc<AddrSpace>,
    offset: u64,
    /// The register's width; `None` for a stack slot, which a key names by its
    /// first byte alone.
    size: Option<int4>,
}

impl KeyPlace {
    /// The place `storage` names, or why no variable of `fd` can be looked up
    /// there: the function's code is not addressed in bytes, the place is none the
    /// processor or the function has, or it lies in a stack object.
    fn of(fd: &Funcdata, arch: &Architecture, storage: &KeyStorage) -> Result<Self, String> {
        // A definition is the byte address an instruction has, which is the
        // address kuna prints only where code is addressed in bytes.
        if let Some(words) = fd.get_address().get_space().map(|space| space.get_word_size()).filter(|&size| size != 1) {
            return Err(format!(
                "a key names a definition by its byte address, and this function's code is addressed in words of {words} bytes"
            ));
        }
        let place = Self::find(fd, arch, storage)?;
        if place.size.is_none() {
            let object = crate::kuna_stackobjects::objects(fd).iter().find(|object| {
                object.address.get_space().is_some_and(|space| space.get_index() == place.space.get_index())
                    && place.space.wrap_offset(place.offset.wrapping_sub(object.address.get_offset()))
                        < object.size.max(0) as u64 // cast: a non-negative object size
            });
            if let Some(object) = object {
                return Err(format!(
                    "{storage} lies in the stack object {}, which a variable key does not name",
                    object.name
                ));
            }
        }
        Ok(place)
    }

    fn find(fd: &Funcdata, arch: &Architecture, storage: &KeyStorage) -> Result<Self, String> {
        match storage {
            KeyStorage::Register(name) => {
                let found = registers_named(arch.translate(), name);
                let [register] = &found[..] else {
                    return Err(format!(
                        "the processor specification has {} register named {name} in any case",
                        if found.is_empty() { "no" } else { "more than one" }
                    ));
                };
                let space = register
                    .space
                    .clone()
                    .ok_or_else(|| format!("the processor specification gives register {name} no space"))?;
                let size = int4::try_from(register.size)
                    .map_err(|_| format!("register {name} is wider than any variable"))?;
                Ok(Self { space, offset: register.offset, size: Some(size) })
            }
            KeyStorage::Stack(offset) => {
                let space = fd
                    .get_scope_local()
                    .map(|scope| Rc::clone(scope.get_space_id()))
                    .filter(|space| space.get_type() == IPTR_SPACEBASE)
                    .ok_or_else(|| format!("the function has no stack frame to hold {storage}"))?;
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

/// The lowest address of an operation in `defs` that writes a variable: not
/// a phi node, and not a call's possible write.
fn first_definition(fd: &Funcdata, defs: impl Iterator<Item = OpId>) -> Option<u64> {
    defs.filter_map(|op| fd.obank().get(op))
        .filter(|op| !matches!(op.code(), OpCode::CPUI_MULTIEQUAL | OpCode::CPUI_INDIRECT))
        .map(|op| op.get_addr().get_offset())
        .min()
}

/// A function's variables by where they are kept: every variable a key could
/// name, whether the C prints it or not.
pub(crate) struct PlacedVariables {
    /// The highs with an instance whose first byte is at a storage, in the
    /// bank's order.
    highs: FxHashMap<(int4, u64), Vec<HighVariableId>>,
    /// The Symbols whose first entry starts at a storage, with their widths.
    symbols: FxHashMap<(int4, u64), Vec<(SymbolId, int4)>>,
    /// The highs the naming pass linked to a Symbol, the ones inside it included.
    linked: FxHashMap<SymbolId, Vec<HighVariableId>>,
    /// What [`Self::at`] found, as a register can keep thousands of variables
    /// and the printer asks once for each.
    found: RefCell<FxHashMap<(int4, u64, Option<int4>), Rc<PlacedAt>>>,
}

/// Each variable at one storage, with the first definition written there.
type PlacedAt = Vec<(Keyed, Option<u64>)>;

impl PlacedVariables {
    pub(crate) fn of(fd: &Funcdata) -> Self {
        let mut placed = Self {
            highs: FxHashMap::default(),
            symbols: FxHashMap::default(),
            linked: FxHashMap::default(),
            found: RefCell::default(),
        };
        let at = |address: &Address| {
            address.get_space().map(|space| (space.get_index(), address.get_offset()))
        };
        let symbols = fd.get_scope_local().map(|scope| scope.named_symbol_storage()).unwrap_or_default();
        let on_stack = |address: &Address| address.get_space().is_some_and(|space| space.get_type() == IPTR_SPACEBASE);
        let registers: FxHashMap<SymbolId, int4> = symbols
            .iter()
            .filter(|(_, address, _, _)| !on_stack(address))
            .map(|&(symbol, _, size, _)| (symbol, size))
            .collect();
        for (id, high) in fd.high_bank().iter() {
            let symbol = high.kuna_link_symbol();
            if let Some(symbol) = symbol {
                placed.linked.entry(symbol).or_default().push(id);
            }
            if high.kuna_global() {
                continue;
            }
            // A high linked to a Symbol is a part of it, which no key names. One
            // of a register's whole width is the variable itself, as a
            // parameter's is.
            let whole = (high.kuna_symbol_offset() == 0)
                .then(|| symbol.and_then(|symbol| registers.get(&symbol)).copied())
                .flatten();
            if high.kuna_symbol_offset() >= 0 && whole.is_none() {
                continue;
            }
            for i in 0..high.num_instances() {
                let Some(vn) = fd.vbank().get(high.get_instance(i)).filter(|vn| !vn.is_constant()) else {
                    continue;
                };
                if whole.is_some_and(|size| size != vn.get_size() || on_stack(vn.get_addr())) {
                    continue;
                }
                let Some(at) = at(vn.get_addr()) else { continue };
                let there = placed.highs.entry(at).or_default();
                if there.last() != Some(&id) {
                    there.push(id);
                }
            }
        }
        for (symbol, address, size, _) in symbols {
            if let Some(at) = at(&address) {
                placed.symbols.entry(at).or_default().push((symbol, size));
            }
        }
        placed
    }

    /// Each variable with storage at `place`, and the first definition written
    /// there: in the register, or in the stack bytes from the key's offset to the
    /// end of the widest instance that starts there. A write the variable's other
    /// storage takes is not one, as a copy kept in another register or slot is
    /// another variable to the key.
    fn at(&self, fd: &Funcdata, place: &KeyPlace) -> Rc<PlacedAt> {
        let key = (place.space.get_index(), place.offset, place.size);
        if let Some(found) = self.found.borrow().get(&key) {
            return Rc::clone(found);
        }
        let found = Rc::new(self.look(fd, place));
        self.found.borrow_mut().insert(key, Rc::clone(&found));
        found
    }

    fn look(&self, fd: &Funcdata, place: &KeyPlace) -> PlacedAt {
        let mut found: PlacedAt = Vec::new();
        let add = |found: &mut Vec<(Keyed, Option<u64>)>, keyed: Keyed, first: Option<u64>| {
            match found.iter_mut().find(|(other, _)| *other == keyed) {
                Some((_, at)) => *at = [*at, first].into_iter().flatten().min(),
                None => found.push((keyed, first)),
            }
        };
        let at = (place.space.get_index(), place.offset);
        for &id in self.highs.get(&at).into_iter().flatten() {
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
            add(&mut found, keyed, first_definition(fd, defs.into_iter()));
        }
        // A stack Symbol with no high at its first byte: a local reached through
        // its address, defined by the writes its highs take inside it.
        if place.size.is_none() {
            for &(symbol, size) in self.symbols.get(&at).into_iter().flatten() {
                if found.iter().any(|(keyed, _)| *keyed == Keyed::Symbol(symbol)) {
                    continue;
                }
                let extent = size.max(0) as u64; // cast: a non-negative size
                let defs: Vec<_> = self
                    .linked
                    .get(&symbol)
                    .into_iter()
                    .flatten()
                    .filter_map(|&id| fd.high_bank().get(id))
                    .flat_map(|h| (0..h.num_instances()).map(move |i| h.get_instance(i)))
                    .filter_map(|vn| fd.vbank().get(vn))
                    .filter(|v| v.is_written() && place.within(v.get_addr(), v.get_size(), extent))
                    .filter_map(|v| v.get_def())
                    .collect();
                add(&mut found, Keyed::Symbol(symbol), first_definition(fd, defs.into_iter()));
            }
        }
        found
    }
}

/// The key of the local the printer declares for `highs` (the declared high and
/// the highs that print as it), which lives in `homes`, or why it has none. A
/// local reached only through its address is declared for the reference to its
/// Symbol.
pub(crate) fn of_local(
    fd: &Funcdata,
    arch: &Architecture,
    placed: &PlacedVariables,
    highs: &[HighVariableId],
    homes: &[Home],
) -> Result<VariableKey, String> {
    let own: Vec<Keyed> = highs
        .iter()
        .filter_map(|&id| {
            let high = fd.high_bank().get(id)?;
            Some(high.kuna_link_symbol().or(high.kuna_ref_symbol()).map_or(Keyed::High(id), Keyed::Symbol))
        })
        .collect();
    of(fd, arch, placed, homes, &|keyed| own.contains(&keyed))
}

/// The key of parameter `slot` of `fd`'s prototype, `param`, which arrives in
/// `home`, or why it has none. The variable is the parameter's own Symbol, or
/// where the analysis made none, the one that holds the incoming value: another
/// variable can be kept in `home` too, once this one is no longer needed.
pub(crate) fn of_parameter(
    fd: &Funcdata,
    arch: &Architecture,
    placed: &PlacedVariables,
    (slot, param): (int4, &dyn ProtoParameter),
    home: Option<&Home>,
) -> Result<VariableKey, String> {
    let incoming = fd
        .vbank()
        .find_input(param.get_size(), &param.get_address())
        .and_then(|vn| fd.vbank().get(vn)?.get_high());
    of(fd, arch, placed, home.map_or(&[], std::slice::from_ref), &|keyed| match keyed {
        Keyed::Symbol(symbol) => fd.get_scope_local().is_some_and(|scope| {
            let symbol = scope.database().symbol(symbol);
            symbol.get_category() == symbol_category::FUNCTION_PARAMETER
                && int4::from(symbol.get_category_index()) == slot
        }),
        Keyed::High(id) => incoming == Some(id),
    })
}

/// The first key, in the order of `homes`, that names one variable of the
/// function, and one that is `own`.
fn of(
    fd: &Funcdata,
    arch: &Architecture,
    placed: &PlacedVariables,
    homes: &[Home],
    own: &dyn Fn(Keyed) -> bool,
) -> Result<VariableKey, String> {
    let mut refused = None;
    let mut elsewhere = None;
    for home in homes {
        let storage = match home {
            Home::Register(register) => KeyStorage::Register(register.clone()),
            Home::Stack(offset) => KeyStorage::Stack(*offset),
            Home::Other(_) => continue,
        };
        let mut key = VariableKey { storage, defined_at: None };
        let place = match KeyPlace::of(fd, arch, &key.storage) {
            Ok(place) => place,
            Err(why) => {
                refused.get_or_insert(why);
                continue;
            }
        };
        let found = placed.at(fd, &place);
        let Some(&(_, defined_at)) = found.iter().find(|(keyed, _)| own(*keyed)) else {
            // The storage note also names where a value was before kuna
            // simplified it.
            elsewhere.get_or_insert_with(|| format!("no value of it is kept in {}", key.storage));
            continue;
        };
        key.defined_at = defined_at;
        let sharing = found.iter().filter(|(_, first)| *first == defined_at).count();
        if sharing == 1 {
            return Ok(key);
        }
        refused.get_or_insert_with(|| format!("{sharing} variables of the function are {key}"));
    }
    Err(refused.or(elsewhere).unwrap_or_else(|| "it is kept in no one register or stack slot".to_string()))
}
