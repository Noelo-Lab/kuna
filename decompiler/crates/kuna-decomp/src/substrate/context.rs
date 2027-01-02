//! Shared IR identifiers, opcode descriptors and per-function architecture context.
//!
//! [`VarnodeId`], [`OpId`] and [`BlockId`] identify entries in the function's
//! slotmap arenas. [`HighVariableId`] identifies a high-level variable in its
//! separate bank. [`ArchContext`] shares address spaces and services with the
//! engine and carries configuration and symbol snapshots used by the IR.
//!
//! The legacy [`Cover`], [`Scope`] and [`FuncProto`] marker types remain public;
//! the function's live coverage, scope and prototype use their owning modules.

use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{AddrSpace, AddrSpaceManager};
use kuna_base::types::{int4, uint4};
use kuna_num::opcodes::OpCode;
use slotmap::new_key_type;

new_key_type! {
    /// Arena key for a `Varnode` (ADR 0001).  Generational, so a stale handle
    /// is a caught error, not a use-after-free.
    pub struct VarnodeId;

    /// Generational arena key for a [`PcodeOp`](crate::op::PcodeOp).
    pub struct OpId;

    /// Generational arena key for a [`FlowBlock`](crate::block::FlowBlock).
    pub struct BlockId;
}

/// A high-level variable's key in [`HighVariableBank`](crate::variable::HighVariableBank).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HighVariableId(pub u32);

/// Legacy coverage marker. Live Varnode coverage uses [`crate::cover::Cover`].
#[derive(Debug, Clone, Default)]
pub struct Cover;

/// Opcode, property flags and display name attached to a [`PcodeOp`](crate::op::PcodeOp).
/// Local type information comes from [`TypeOpInfo`](crate::typeop::TypeOpInfo);
/// emulation behavior is supplied separately through [`ArchContext::opbehaviors`].
#[derive(Debug, Clone)]
pub struct TypeOp {
    /// The op-code value (C++ `TypeOp::opcode`).
    pub opcode: OpCode,
    /// Cached pcode-op properties for this op-code (C++ `TypeOp::opflags`,
    /// the `PcodeOp::*` flag bits `setOpcode` ORs in).
    pub flags: uint4,
    /// Symbol denoting this operation (C++ `TypeOp::name`). Standard
    /// descriptors borrow static names. Custom descriptors can own theirs.
    pub name: std::borrow::Cow<'static, str>,
}

impl TypeOp {
    /// Construct an opcode descriptor.
    pub fn new(opcode: OpCode, flags: uint4, name: impl Into<std::borrow::Cow<'static, str>>) -> TypeOp {
        TypeOp { opcode, flags, name: name.into() }
    }

    /// Get the op-code value (C++ `TypeOp::getOpcode`).
    pub fn get_opcode(&self) -> OpCode {
        self.opcode
    }

    /// Get the properties associated with the op-code (C++ `TypeOp::getFlags`).
    pub fn get_flags(&self) -> uint4 {
        self.flags
    }

    /// Get the display name of the op-code (C++ `TypeOp::getName`).
    pub fn get_name(&self) -> &str {
        &self.name
    }
}

/// One mapped global [`SymbolEntry`](crate::database::SymbolEntry) storage record, flattened for the read-only
/// `queryProperties` walk the [`ArchHandle`] performs in
/// [`Funcdata::set_varnode_properties`](crate::funcdata::Funcdata::set_varnode_properties).
///
/// Carries exactly the fields `Scope::findContainer` / `SymbolEntry::inUse` /
/// `SymbolEntry::getAllFlags` read (`database.cc:2278-2310`, `1268-1286`); a flat
/// per-space record set rather than the live `rangemap<SymbolEntry>` because the
/// global scope is frozen by the time the `Funcdata`'s `glb` is built (every
/// `map addr` ran before `load function`).
#[derive(Debug, Clone)]
pub struct GlobalEntry {
    /// Address-space index (C++ `addr.getSpace()->getIndex()`).
    pub space_index: int4,
    /// First offset of the storage (C++ `SymbolEntry::getFirst`).
    pub first: u64,
    /// Last offset of the storage (C++ `SymbolEntry::getLast`, `uintb` wrap).
    pub last: u64,
    /// Number of bytes consumed by this storage (C++ `SymbolEntry::getSize`).
    pub size: int4,
    /// `extraflags | symbol->getFlags()` (C++ `SymbolEntry::getAllFlags`).
    pub all_flags: uint4,
    /// `(symbol->getFlags() & addrtied) != 0` — drives `SymbolEntry::inUse`'s
    /// "valid throughout scope" branch without re-deriving from `all_flags`.
    pub addrtied: bool,
    /// Code-address ranges where this storage is valid (C++ `uselimit`); empty
    /// for the address-tied `map addr` globals.
    pub uselimit: kuna_base::address::RangeList,
    /// The owning Symbol's display name (C++ `SymbolEntry::getSymbol()->getDisplayName()`),
    /// for the naming pass — `Funcdata::linkSymbol`'s reach into the global scope
    /// returns the Symbol whose display name a global-mapped HighVariable carries.
    pub symbol_name: String,
    /// Byte offset of this storage piece within the owning Symbol (C++
    /// `SymbolEntry::getOffset`), for the `getSymbolOffset` member-access render.
    pub symbol_offset: int4,
    /// The owning Symbol's data-type (C++ `SymbolEntry::getSymbol()->getType()`),
    /// for the HighVariable's symbol type after a global name binds.
    pub symbol_type: Option<std::rc::Rc<crate::dtype::Datatype>>,
    /// Display names of the owning Symbol's scope chain, innermost first, from the
    /// Symbol's own scope outward, EXCLUDING the global scope (C++ the scope chain
    /// `Symbol::getScope()` -> `getParent()` ... up to but not including global).
    /// Empty when the Symbol lives directly in the global scope.  Used by the
    /// printer's `pushSymbolScope`/`getResolutionDepth` namespace qualification
    /// (`printc.cc:203`, `database.cc:324`).
    pub scope_path: Vec<String>,
    /// Whether the owning Symbol is a `FunctionSymbol` (C++ the entry's
    /// `getSymbol()` is a `FunctionSymbol`, so `Scope::queryFunction(addr)` returns
    /// its `Funcdata`).  A bare loader function symbol carries a generic code type
    /// with NO recovered prototype, so `query_function` must still resolve it (with
    /// the default void proto) for `ActionDeindirect` to convert a CALLIND through
    /// its address into a direct CALL.
    pub is_function: bool,
    /// The owning FunctionSymbol's parked call-fixup inject id (C++
    /// `FunctionSymbol::getFunction()->getFuncProto().getInjectId()`, set by
    /// `IfcFixupApply` → `setInjectId`, which ALSO marks the proto inline).  `-1`
    /// when none / not a function.  `query_function` carries this onto the proto it
    /// hands `ActionDeindirect` so the deindirect sees an inline (inject-bearing)
    /// callee and restarts — the restart re-flows and the now-direct CALL injects.
    pub func_inject_id: int4,
    /// (kuna) The owning FunctionSymbol's no-return flag (C++
    /// `FunctionSymbol::getFunction()->getFuncProto().isNoReturn()`, set by
    /// `option noreturn <name>` or the no-return analysis pass).  `false` when not
    /// a function.  The C++ `Scope::queryFunction` hands `ActionDeindirect` the
    /// callee's live `Funcdata`, so its no-return flow effect comes for free; the
    /// kuna snapshot has to carry the bit explicitly, and without it a deindirected
    /// CALLIND to a no-return callee never schedules the restart that re-flows the
    /// now-direct CALL with an artificial halt.
    pub func_no_return: bool,
    /// The owning FunctionSymbol's parked extrapop (C++
    /// `FunctionSymbol::getFunction()->getFuncProto().getExtraPop()` after
    /// `option extrapop <n> <name>`).  `None` when unset or not a function.
    pub func_extra_pop: Option<int4>,
    /// The owning Symbol's id (C++ `SymbolEntry::getSymbol()->getId()`), for the
    /// Phase-4 `<high symref>` echo: ghidra-mode carries the REAL host database
    /// id delivered by getMappedSymbols (0 when the host sent none — the encode
    /// then omits `symref` rather than fabricate an id); the standalone console
    /// snapshot carries the internal `SYMBOL_ID_BASE`-range id, which is legal
    /// on the wire in the native-to-Java direction.
    pub symbol_id: u64,
}

/// A read-only snapshot of the global [`Scope`](crate::database::Scope)
/// sufficient to reproduce `Scope::queryProperties` (`database.cc:1268-1286`)
/// from the [`ArchHandle`] in [`Funcdata::set_varnode_properties`](crate::funcdata::Funcdata::set_varnode_properties).
///
/// The C++ `glb` is the live `Architecture`, so `localmap->queryProperties` walks
/// the parent chain up to the live global scope.  The merged kuna `glb`
/// ([`ArchContext`]) holds per-function configuration and services, and the function's
/// `localmap` owns its own detached `Database`; this snapshot is the wire that
/// reconnects the global symbol table onto `glb` so global-mapped varnodes get
/// `persist`/`addrtied` painted and survive `ActionDeadCode`.  Built once per
/// `Funcdata` at [`build_arch_handle`](crate::architecture::Architecture::build_arch_handle).
#[derive(Debug, Clone, Default)]
pub struct GlobalQuery {
    /// Every whole-and-piece mapped storage in the global scope, stably grouped
    /// by address-space index by [`GlobalQuery::new`].
    entries: Vec<GlobalEntry>,
    /// Per-space offset indexes for mapped-storage containment queries.
    space_indexes: Vec<GlobalSpaceIndex>,
    /// The global scope's owned data ranges (C++ `Scope::rangetree`), for the
    /// `inScope` discovery branch of `queryProperties`.
    owned: kuna_base::address::RangeList,
    /// The boolean-property map (C++ `Database::flagbase`), for `getProperty`.
    flagbase: kuna_base::partmap::PartMap<Address, uint4>,
    /// Both maps' answers for the spaces that hold no point of them.
    space_props: crate::kuna_spaceprops::SpaceProps,
    /// Every entry's symbol name, built on first use by [`GlobalQuery::has_symbol_name`].
    symbol_name_set: std::cell::OnceCell<std::collections::BTreeSet<Box<str>>>,
    /// The entries carrying each symbol name, built on first use by
    /// [`GlobalQuery::scope_paths_named`].
    name_entries: std::cell::OnceCell<std::collections::HashMap<Box<str>, Vec<usize>>>,
    /// Whether any entry carries a parked `func_extra_pop`.
    has_extra_pop: bool,
    /// Whether a host front-end built the entries (see [`GlobalQuery::from_host`]).
    host: bool,
    /// The space, first and last offset of each register the user declared as data.
    declared_registers: Vec<(int4, u64, u64)>,
}

/// Prototype evidence attached to an exact memory slot feeding a `CALLIND`.
///
/// A loader models an import pointer slot as a `FunctionSymbol` whose code type
/// receives separately parked prototype pieces.  An explicit data declaration
/// instead models the slot as a pointer to a prototype-bearing code type.  Keep
/// the two cases distinct so a plain `code`, integer, or pointer-to-data symbol
/// cannot borrow unrelated address-keyed function pieces.
#[derive(Debug, Clone)]
pub(crate) enum IndirectSlotType {
    /// An exact function-symbol entry with a code type.  `ActionDefaultParams`
    /// may consult the prototype pieces parked at this same address.
    FunctionCode,
    /// A pointer-to-code data symbol carrying its complete prototype.
    Prototype(Rc<crate::fspec::FuncProto>),
    /// An exact symbol exists, but its type does not prove a callable prototype.
    Untyped,
}

#[derive(Debug, Clone)]
struct GlobalSpaceIndex {
    space_index: int4,
    interval_order: Vec<usize>,
    max_last: Vec<u64>,
    leaf_base: usize,
    function_starts: std::cell::OnceCell<Vec<u64>>,
}

impl GlobalSpaceIndex {
    fn new(
        space_index: int4,
        entry_start: usize,
        entry_end: usize,
        entries: &[GlobalEntry],
    ) -> Self {
        let mut interval_order: Vec<usize> = (entry_start..entry_end).collect();
        interval_order.sort_by_key(|&entry_index| entries[entry_index].first);

        let leaf_base = interval_order.len().next_power_of_two();
        let mut max_last = vec![0; leaf_base * 2];
        for (position, &entry_index) in interval_order.iter().enumerate() {
            max_last[leaf_base + position] = entries[entry_index].last;
        }
        for node in (1..leaf_base).rev() {
            max_last[node] = max_last[node * 2].max(max_last[node * 2 + 1]);
        }

        Self {
            space_index,
            interval_order,
            max_last,
            leaf_base,
            function_starts: std::cell::OnceCell::new(),
        }
    }

    /// The entries that start exactly at `start`, in their original order.
    fn starting_at<'a>(&'a self, entries: &'a [GlobalEntry], start: u64) -> impl Iterator<Item = &'a GlobalEntry> + 'a {
        let lo = self.interval_order.partition_point(|&entry_index| entries[entry_index].first < start);
        let hi = self.interval_order.partition_point(|&entry_index| entries[entry_index].first <= start);
        self.interval_order[lo..hi].iter().map(move |&entry_index| &entries[entry_index])
    }

    fn for_each_candidate(
        &self,
        entries: &[GlobalEntry],
        start: u64,
        end: u64,
        visit: &mut impl FnMut(usize),
    ) {
        let limit = self
            .interval_order
            .partition_point(|&entry_index| entries[entry_index].first <= start);
        self.visit_candidates(1, 0, self.leaf_base, limit, end, visit);
    }

    fn visit_candidates(
        &self,
        node: usize,
        node_start: usize,
        node_end: usize,
        limit: usize,
        end: u64,
        visit: &mut impl FnMut(usize),
    ) {
        if node_start >= limit || self.max_last[node] < end {
            return;
        }
        if node_end - node_start == 1 {
            visit(self.interval_order[node_start]);
            return;
        }
        let midpoint = node_start + (node_end - node_start) / 2;
        self.visit_candidates(node * 2, node_start, midpoint, limit, end, visit);
        self.visit_candidates(node * 2 + 1, midpoint, node_end, limit, end, visit);
    }
}

impl GlobalQuery {
    /// Build a snapshot whose entries are grouped by address space while
    /// retaining their original order within each space.
    pub fn new(
        mut entries: Vec<GlobalEntry>,
        owned: kuna_base::address::RangeList,
        flagbase: kuna_base::partmap::PartMap<Address, uint4>,
    ) -> Self {
        entries.sort_by_key(|entry| entry.space_index);
        let mut space_indexes = Vec::new();
        let mut entry_start = 0;
        while entry_start < entries.len() {
            let space_index = entries[entry_start].space_index;
            let entry_end = entry_start
                + entries[entry_start..]
                    .partition_point(|entry| entry.space_index == space_index);
            space_indexes.push(GlobalSpaceIndex::new(
                space_index,
                entry_start,
                entry_end,
                &entries,
            ));
            entry_start = entry_end;
        }
        let has_extra_pop = entries.iter().any(|entry| entry.func_extra_pop.is_some());
        Self {
            entries,
            space_indexes,
            owned,
            flagbase,
            space_props: Default::default(),
            symbol_name_set: std::cell::OnceCell::new(),
            name_entries: std::cell::OnceCell::new(),
            has_extra_pop,
            host: false,
            declared_registers: Vec::new(),
        }
    }

    /// Record the registers the user declared as data, as `(space index, first, last)`.
    pub fn with_declared_registers(mut self, storage: Vec<(int4, u64, u64)>) -> Self {
        self.declared_registers = storage;
        self
    }

    /// Did the user declare one register symbol holding all of `addr:size`?
    pub fn is_declared_register(&self, addr: &Address, size: int4) -> bool {
        let Some(last) = addr.get_offset().checked_add((size.max(1) - 1) as u64) else { return false };
        addr.get_space().is_some_and(|space| {
            self.declared_registers.iter().any(|&(index, first, end)| {
                index == space.get_index() && first <= addr.get_offset() && last <= end
            })
        })
    }

    /// Mark a snapshot a host front-end built, whose import slots are external
    /// references that resolve to the import's function.
    pub fn from_host(mut self) -> Self {
        self.host = true;
        self
    }

    /// The global scope's owned data ranges.
    pub fn owned(&self) -> &kuna_base::address::RangeList {
        &self.owned
    }

    /// The boolean-property map.
    pub fn flagbase(&self) -> &kuna_base::partmap::PartMap<Address, uint4> {
        &self.flagbase
    }

    /// The boolean-property map, to change it.
    pub fn flagbase_mut(&mut self) -> &mut kuna_base::partmap::PartMap<Address, uint4> {
        self.space_props.clear();
        &mut self.flagbase
    }

    /// Clone out the flattened entry records (the remote-provider merge input:
    /// the ghidra-mode [`RemoteScope`](crate::remote_provider::RemoteScope)
    /// rebuilds its merged snapshot from the base Database snapshot's entries
    /// plus its decoded ones).
    pub(crate) fn entries_cloned(&self) -> Vec<GlobalEntry> {
        self.entries.clone()
    }

    /// Every identifier owned by the snapshotted global scope.
    ///
    /// Declaration-name allocation uses this conservative set to prevent a
    /// generated local suffix from shadowing a global reference in the same C
    /// function. Multiple mapped pieces of one Symbol may repeat a name; callers
    /// that care about uniqueness can collect these into a set.
    pub fn symbol_names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.symbol_name.as_str())
    }

    /// Whether any entry of this snapshot carries `name`. The set is built once
    /// per snapshot, so a declaration pass asks by name instead of copying every
    /// global identifier for every function it prints.
    pub fn has_symbol_name(&self, name: &str) -> bool {
        self.symbol_name_set
            .get_or_init(|| self.symbol_names().map(Box::from).collect())
            .contains(name)
    }

    /// The scope chain (innermost first) of each mapped piece of every symbol
    /// named `name`, the function symbols included.
    pub fn scope_paths_named<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a [String]> + 'a {
        let index = self.name_entries.get_or_init(|| {
            let mut index: std::collections::HashMap<Box<str>, Vec<usize>> = std::collections::HashMap::new();
            for (i, entry) in self.entries.iter().enumerate() {
                index.entry(Box::from(entry.symbol_name.as_str())).or_default().push(i);
            }
            index
        });
        index.get(name).into_iter().flatten().map(|&i| self.entries[i].scope_path.as_slice())
    }

    /// The entry of the last function symbol at or before `offset` in
    /// `space_index`: the function whose body holds `offset` as far as the
    /// symbol table can tell. The sorted entries are built on first use.
    pub fn function_entry_at_or_before(&self, space_index: int4, offset: u64) -> Option<u64> {
        let starts = self.function_starts(space_index)?;
        let after = starts.partition_point(|&start| start <= offset);
        after.checked_sub(1).map(|at| starts[at])
    }

    /// The sorted function entries of `space_index`, built on first use.
    fn function_starts(&self, space_index: int4) -> Option<&[u64]> {
        let index = self.index_for_space(space_index)?;
        Some(index.function_starts.get_or_init(|| {
            let mut starts: Vec<u64> = index
                .interval_order
                .iter()
                .map(|&entry_index| &self.entries[entry_index])
                .filter(|entry| entry.is_function)
                .map(|entry| entry.first)
                .collect();
            starts.dedup();
            starts
        }))
    }

    /// The entry of the first function symbol after `offset` in `space_index`.
    pub fn function_entry_after(&self, space_index: int4, offset: u64) -> Option<u64> {
        let starts = self.function_starts(space_index)?;
        starts.get(starts.partition_point(|&start| start <= offset)).copied()
    }

    fn index_for_space(&self, space_index: int4) -> Option<&GlobalSpaceIndex> {
        let position = self
            .space_indexes
            .partition_point(|index| index.space_index < space_index);
        self.space_indexes
            .get(position)
            .filter(|index| index.space_index == space_index)
    }

    #[cfg(test)]
    fn entries_for_space(&self, space_index: int4) -> &[GlobalEntry] {
        let start = self.entries.partition_point(|entry| entry.space_index < space_index);
        let end = self.entries.partition_point(|entry| entry.space_index <= space_index);
        &self.entries[start..end]
    }

    /// The entries of one address space whose storage starts at `start`, in
    /// snapshot order, by binary search over the space's interval order rather
    /// than a scan of the whole space.
    fn entries_starting_at(
        &self,
        space_index: int4,
        start: u64,
    ) -> impl Iterator<Item = &GlobalEntry> {
        self.index_for_space(space_index)
            .into_iter()
            .flat_map(move |index| index.starting_at(&self.entries, start))
    }

    /// C++ `Database::getProperty(addr)` (`database.hh:949`): the boolean
    /// properties (read-only/volatile) painted on a memory range.
    fn get_property(&self, addr: &Address) -> uint4 {
        self.space_props.property(addr, &self.flagbase, &self.owned)
    }

    /// C++ `Scope::findContainer` (`database.cc:2278-2310`) restricted to the
    /// global scope: the smallest mapped storage containing `[addr, addr+size-1]`
    /// that is in-use at `usepoint`.  Returns its `getAllFlags()`.
    fn find_container_flags(&self, addr: &Address, size: int4, usepoint: &Address) -> Option<uint4> {
        self.find_container_entry(addr, size, usepoint)
            .map(|entry| entry.all_flags)
    }

    /// C++ `Scope::findContainer` (`database.cc:2278-2310`) restricted to the
    /// global scope, returning the *smallest containing entry* itself (not just its
    /// flags) so the naming pass can read its Symbol.  Identical containment /
    /// `inUse` / smallest-size logic as [`find_container_flags`](Self::find_container_flags),
    /// factored out so both queries share one walk.
    fn find_container_entry(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<&GlobalEntry> {
        let space_index = addr.get_space()?.get_index();
        let index = self.index_for_space(space_index)?;
        let start = addr.get_offset();
        // end = addr + size - 1 (uintb wrap), as in find_container.
        // cast: int4 -> u64, the C++ `uintb` widening of the non-negative byte
        // count; a storage size is never negative so sign-extension is irrelevant.
        let end = start.wrapping_add(size as u64).wrapping_sub(1);
        let mut best: Option<usize> = None;
        let mut earliest_exact: Option<usize> = None;
        let mut earliest_smaller: Option<usize> = None;
        index.for_each_candidate(&self.entries, start, end, &mut |entry_index| {
            let entry = &self.entries[entry_index];
            let in_use = if entry.addrtied {
                true
            } else if usepoint.is_invalid() {
                false
            } else {
                entry.uselimit.in_range(usepoint, 1)
            };
            if !in_use {
                return;
            }

            if entry.size == size
                && earliest_exact.is_none_or(|exact_index| entry_index < exact_index)
            {
                earliest_exact = Some(entry_index);
            } else if entry.size < size
                && earliest_smaller.is_none_or(|smaller_index| entry_index < smaller_index)
            {
                earliest_smaller = Some(entry_index);
            }

            let is_better = match best {
                Some(best_index) => {
                    let best_entry = &self.entries[best_index];
                    entry.size < best_entry.size
                        || (entry.size == best_entry.size && entry_index < best_index)
                }
                None => true,
            };
            if is_better {
                best = Some(entry_index);
            }
        });
        let selected = match earliest_exact {
            Some(exact_index)
                if earliest_smaller.is_none_or(|smaller_index| exact_index < smaller_index) =>
            {
                Some(exact_index)
            }
            _ => best,
        };
        selected.map(|entry_index| &self.entries[entry_index])
    }

    /// Classify an exact global slot read by a `CALLIND` target `LOAD`.
    ///
    /// The address is never adjusted: a containing aggregate or an interior
    /// symbol piece is insufficient.  A later non-function symbol at the exact
    /// address (the assertion/data-map ordering) shadows loader function
    /// metadata even when its declared size is not the machine pointer width.
    fn indirect_slot_type(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<IndirectSlotType> {
        let space_index = addr.get_space()?.get_index();
        let start = addr.get_offset();

        let classify_data = |entry: &GlobalEntry| {
            if entry.first != start || entry.symbol_offset != 0 || entry.size != size {
                return IndirectSlotType::Untyped;
            }
            let Some(pointer) = entry.symbol_type.as_ref() else {
                return IndirectSlotType::Untyped;
            };
            if pointer.get_metatype() != crate::dtype::type_metatype::TYPE_PTR {
                return IndirectSlotType::Untyped;
            }
            let Some(code) = pointer.get_ptr_to() else {
                return IndirectSlotType::Untyped;
            };
            if code.get_metatype() != crate::dtype::type_metatype::TYPE_CODE {
                return IndirectSlotType::Untyped;
            }
            match code.get_code_prototype() {
                Some(proto) => IndirectSlotType::Prototype(Rc::clone(proto)),
                None => IndirectSlotType::Untyped,
            }
        };

        let starting_at = || self.entries_starting_at(space_index, start);
        let active = |entry: &GlobalEntry| {
            entry.addrtied
                || (!usepoint.is_invalid() && entry.uselimit.in_range(usepoint, 1))
        };
        // (kuna) A host front-end maps an import's slot as an external
        // reference and resolves the import's own function there
        // (getExternalRef): the slot is the import's, as the loader's import
        // FunctionSymbol at the slot is.
        let host_import = |entry: &GlobalEntry| {
            self.host
                && entry.all_flags & crate::varnode::varnode_flags::externref != 0
                && entry.first == start
                && starting_at().any(|e| e.is_function && e.symbol_offset == 0 && active(e))
        };
        if let Some(entry) = self.find_container_entry(addr, size, usepoint) {
            if !entry.is_function && !host_import(entry) {
                return Some(classify_data(entry));
            }
            if entry.first != start || entry.symbol_offset != 0 {
                return Some(IndirectSlotType::Untyped);
            }
        }

        let imported = starting_at().any(|entry| !entry.is_function && host_import(entry));
        if let Some(entry) =
            starting_at().filter(|entry| !entry.is_function && !host_import(entry) && active(entry)).last()
        {
            return Some(classify_data(entry));
        }

        // FunctionSymbols use the code type's one-byte storage convention even
        // when they describe an import pointer slot.  Validate the LOAD itself
        // against the address-space pointer width instead of comparing it with
        // that synthetic symbol size.
        if size != addr.get_space()?.get_addr_size() as int4 {
            return Some(IndirectSlotType::Untyped);
        }

        let entry = starting_at().find(|entry| {
            entry.symbol_offset == 0
                && entry.is_function
                && active(entry)
                && entry
                    .symbol_type
                    .as_ref()
                    .is_some_and(|ty| ty.get_metatype() == crate::dtype::type_metatype::TYPE_CODE)
        })?;
        match entry.symbol_type.as_ref().and_then(|ty| ty.get_code_prototype()) {
            Some(proto) if !imported => Some(IndirectSlotType::Prototype(Rc::clone(proto))),
            _ => Some(IndirectSlotType::FunctionCode),
        }
    }

    /// Resolve the global Symbol covering a Varnode for the naming pass — the C++
    /// `Funcdata::linkSymbol`'s reach into the global scope (`funcdata_varnode.cc:1190`
    /// `localmap->queryProperties` walks up to the global scope, returns the covering
    /// `SymbolEntry`, and `high->getSymbol()` then carries that Symbol's display name).
    ///
    /// Returns `(display_name, symbol_offset, symbol_type)` where `symbol_offset` is
    /// the byte offset of the access within the Symbol (C++ `(addr - entry_addr) +
    /// entry_offset`; 0 for a whole-symbol/scalar global, > 0 for an array/struct
    /// member).  `None` when no global Symbol covers `[addr, addr+size)`.
    pub fn name_for_varnode(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<(String, int4, Option<std::rc::Rc<crate::dtype::Datatype>>)> {
        self.name_for_varnode_scoped(addr, size, usepoint)
            .map(|(n, off, t, _)| (n, off, t))
    }

    /// Like [`name_for_varnode`](Self::name_for_varnode) but also returns the owning
    /// Symbol's scope-name chain (innermost first, global excluded) so the caller can
    /// apply the printer's namespace qualification (`pushSymbolScope`).  Empty chain
    /// for a Symbol that lives directly in the global scope.
    pub fn name_for_varnode_scoped(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<(String, int4, Option<std::rc::Rc<crate::dtype::Datatype>>, Vec<String>)> {
        if addr.is_constant() {
            return None;
        }
        let e = self.find_container_entry(addr, size, usepoint)?;
        // sym_off = (access_addr - entry_addr) + entry_offset (C++
        // ScopeLocal::name_for_varnode / SymbolEntry geometry).  `e.first` is the
        // entry's starting offset (== entry addr offset).
        let sym_off = (addr.get_offset().wrapping_sub(e.first) as int4)
            .wrapping_add(e.symbol_offset);
        Some((e.symbol_name.clone(), sym_off, e.symbol_type.clone(), e.scope_path.clone()))
    }

    /// The type-locked covering Symbol's sized geometry for a Varnode — the input
    /// to C++ `SymbolEntry::updateType`/`getSizedType` (`database.cc:136,151`).
    ///
    /// `setVarnodeProperties` (funcdata_varnode.cc:31) calls `setSymbolProperties`
    /// (varnode.cc:429) -> `entry->updateType(this)`, which type-locks the Varnode
    /// to `getSizedType(addr,size) = getExactPiece(symbol->getType(), off, size)`
    /// ONLY when `(symbol->getFlags() & typelock) != 0`.  This returns
    /// `(symbol_type, off)` for the covering entry when it is type-locked, so the
    /// caller can run `getExactPiece` against the shared `TypeFactory` and apply
    /// `Varnode::updateType(dt, lock=true, override=true)`.  `None` when no global
    /// Symbol covers `[addr, addr+size)` or its Symbol is not type-locked.
    pub fn sized_type_geometry(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<(std::rc::Rc<crate::dtype::Datatype>, int4)> {
        use crate::varnode::varnode_flags;
        if addr.is_constant() {
            return None;
        }
        let e = self.find_container_entry(addr, size, usepoint)?;
        // SymbolEntry::updateType: only a type-locked Symbol forces a type.
        if (e.all_flags & varnode_flags::typelock) == 0 {
            return None;
        }
        let ct = e.symbol_type.clone()?;
        // getSizedType: off = (inaddr - addr) + offset (non-dynamic entry).
        let off = (addr.get_offset().wrapping_sub(e.first) as int4).wrapping_add(e.symbol_offset);
        Some((ct, off))
    }

    /// C++ `Scope::queryProperties` (`database.cc:1268-1286`) for the parentless
    /// global scope: the Varnode boolean properties of the memory range, whether
    /// or not a covering Symbol exists.  Constant addresses never match (the
    /// `stackContainer` `addr.isConstant()` guard).
    pub fn query_properties(&self, addr: &Address, size: int4, usepoint: &Address) -> uint4 {
        use crate::varnode::varnode_flags;
        if addr.is_constant() {
            return 0;
        }
        if let Some(flags) = self.find_container_flags(addr, size, usepoint) {
            // res != 0: use the entry's flags.
            flags
        } else if self.space_props.in_owned(addr, size, &self.flagbase, &self.owned) {
            // finalscope != 0 (the global scope owns the range, no symbol).
            varnode_flags::mapped
                | varnode_flags::addrtied
                | varnode_flags::persist
                | self.get_property(addr)
        } else {
            // No symbol, no owning scope: just the range's boolean properties.
            self.get_property(addr)
        }
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;

/// Per-function configuration and shared services built by
/// [`Architecture::build_arch_handle`](crate::architecture::Architecture::build_arch_handle).
///
/// Address-space identities, type and loader services are shared with the engine.
/// Options and global-query data are snapshotted for the function; Ghidra-backed
/// queries can use the remote scope. [`ArchHandle`] shares this context between
/// the function and its analysis passes.
pub struct ArchContext {
    pub x87_empty_storage: Option<crate::p4_calls::kuna_x87emptyreturn::Storage>,

    pub call_mechanisms: Rc<crate::kuna_callmechanisms::Mechanisms>,
    /// (kuna) `callmechanisms` — apply compiler-spec prototype entry/return p-code.
    pub call_mechanism_effects: bool,
    /// (kuna `kernlog`) The sorted addresses of a kernel module's message literals.
    pub kernlog_literals: Rc<Vec<u64>>,
    /// (kuna) `callmechanisms auto` — only return payloads whose stored slot the next instruction
    /// reloads, forwarded into that reload when possible.
    pub call_mechanism_reload_only: bool,
    /// Shared spaces retain the pointer identities and indices used by lifted
    /// Varnodes. [`Self::new_shared`] accepts the engine's manager; [`Self::new`]
    /// wraps an owned manager for fixtures.
    pub manage: Rc<AddrSpaceManager>,
    /// Minimum Varnode size to check as a laned register (C++
    /// `Architecture::getMinimumLanedRegisterSize`).
    pub min_laned_register_size: int4,
    /// Vector registers that have preferred lane sizes (C++
    /// `Architecture::lanerecords`), built from the pspec `<register_data>`
    /// `vector_lane_sizes` attributes by `Architecture::decodeRegisterData`.
    /// Each [`LanedRegister`](crate::transform::LanedRegister) is keyed by its
    /// whole size (the records are sorted ascending by whole size, one per size),
    /// so [`ArchContext::get_laned_register`] can binary-search on size exactly
    /// as the C++ `Architecture::getLanedRegister` does.  Empty for hand-built
    /// fixtures and non-vector architectures.
    pub lanerecords: Vec<crate::transform::LanedRegister>,
    /// (kuna) The compiler spec's `<prefersplit>` rows: whole registers heritage
    /// pass 0 splits into two independent pieces.  Copied from the engine
    /// `Architecture` in `build_arch_handle`; empty when the spec states none.
    pub split_records: Vec<crate::p5_types::prefersplit::PreferSplitRecord>,
    /// (kuna) CALLOTHER ids of the operations on the separate lanes of a register
    /// pair, for a processor that splits pairs. Hexagon names them all `v...`.
    pub lane_userops: Vec<kuna_base::types::uintb>,
    /// The p-code OpBehavior emulation table (C++ `glb->inst[opc]->getBehavior()`),
    /// indexed by op-code.
    ///
    /// The C++ `Architecture` IS-A `AddrSpaceManager` and owns the `TypeOp`
    /// table (with each op's `OpBehavior`); the W3 `glb` skeleton carries the
    /// behavior slice the IR-transform passes reach — `RuleCollapseConstants`
    /// drives `PcodeOp::collapse` through it for constant folding.  Empty for
    /// hand-built fixtures (those never fold constants); the real lift+analyze
    /// path populates it from the engine's table in
    /// `Architecture::build_arch_handle`.
    pub opbehaviors: Vec<Option<Rc<dyn kuna_num::opbehavior::OpBehavior>>>,
    /// The processor's floating-point formats (C++ `glb->translate->floatformats`),
    /// shared from the real [`crate::architecture::Architecture`]'s SLEIGH engine
    /// through `build_arch_handle`.  `SubfloatFlow` reaches them off `glb` to
    /// decide the precision-trace and convert constant encodings.  Empty for
    /// hand-built fixtures (those never run float-precision narrowing).
    pub floatformats: Vec<kuna_num::float::FloatFormat>,
    /// The default prototype model (C++ `Architecture::defaultfp`), shared from
    /// the real [`crate::architecture::Architecture`] registry through
    /// `build_arch_handle`.  The proto-recovery actions read it to set the
    /// function's model when the prototype is unrecovered.  `None` for hand-built
    /// fixtures (no proto registry).
    pub defaultfp: Option<Rc<crate::fspec::ProtoModel>>,
    /// The current-evaluation prototype model (C++ `evalfp_current`); falls back
    /// to `defaultfp` when unset.  Shared from the real architecture.
    pub evalfp_current: Option<Rc<crate::fspec::ProtoModel>>,
    /// Default storage location of a function's return address (C++
    /// `Architecture::defaultReturnAddr`), carried from the real architecture's
    /// cspec `<returnaddress>` decode.  `None` (== `space == 0`) for hand-built
    /// fixtures and cspecs without a `<returnaddress>`.  Read by
    /// `Funcdata::test_for_return_address` to detect a BRANCHIND that is really a
    /// tail return through the return-address register.
    pub default_return_addr: Option<kuna_num::pcoderaw::VarnodeData>,
    /// (kuna) The prototype of a call that saves no context. See `kuna_fastcall`.
    pub fast_call_fp: Option<Rc<crate::fspec::ProtoModel>>,
    /// Entry return-address storage for a bounded indirect-transfer proof.
    /// Falls back to a register the language names `ra` when the cspec names
    /// none, which only ever withholds entry facts from the proof.
    pub indirect_return_addr: Option<kuna_num::pcoderaw::VarnodeData>,
    /// Maximum recursion depth for `Funcdata::ancestorOpUse` (C++
    /// `Architecture::trim_recurse_max`).  Drives `ActionReturnRecovery`'s
    /// ancestor-realism walk.
    pub trim_recurse_max: int4,
    /// Maximum number of references to an implied Varnode before it is forced
    /// explicit (C++ `Architecture::max_implied_ref`, default 2).  Drives
    /// `ActionMarkExplicit::baseExplicit`.
    pub max_implied_ref: int4,
    /// Maximum number of duplicating terms allowed in an implied expression
    /// before the multi-descendant Varnode is forced explicit (C++
    /// `Architecture::max_term_duplication`, default 2).  Drives
    /// `ActionMarkExplicit::processMultiplier`.
    pub max_term_duplication: int4,
    /// (kuna) GH-6990: keep only the first return register (C++ `return_single`).
    pub return_single: bool,
    /// (kuna) CALLOTHER user-op ids named in
    /// [`STATE_USEROP_NAMES`](crate::kuna_retsysreg::STATE_USEROP_NAMES), and
    /// those named in [`COP_USEROP_NAMES`](crate::kuna_retsysreg::COP_USEROP_NAMES),
    /// resolved from the program's user ops when the handle is built.
    pub retsysreg_userops: Vec<kuna_base::types::uint4>,
    pub retsysreg_cop_userops: Vec<kuna_base::types::uint4>,
    /// (kuna) The user ops that [`crate::p4_calls::kuna_restoredreturn`] reads.
    pub context_restore_userops: Vec<kuna_base::types::uint4>,
    pub context_save_userops: Vec<kuna_base::types::uint4>,
    pub context_load_userops: Vec<kuna_base::types::uint4>,
    pub context_store_userops: Vec<kuna_base::types::uint4>,
    pub exception_return_userops: Vec<kuna_base::types::uint4>,
    /// Retain register trials carrying proven stack addresses.
    pub stack_addr_arg_trial: bool,
    /// (kuna) `option calleefilledarg`.
    pub callee_filled_arg: bool,
    /// Carmel C emission only (`option carmelc tasking`).
    pub tasking_c: bool,
    /// (kuna) `option copiedconst`.
    pub copied_const: bool,
    /// (kuna) `option importtestedarg`.
    pub import_tested_arg: bool,
    /// (kuna) Optimized code on this target keeps a frame record (AArch64); see
    /// [`crate::p3_dataflow::kuna_unoptimized`].
    pub frame_record_kept: bool,
    /// (kuna) `option framelesshome`: a value homed in the frame of a function
    /// with no frame pointer calls it unoptimized; see
    /// [`crate::p3_dataflow::kuna_unoptimized`].
    pub frameless_home: bool,
    /// (kuna) `option bejoin`: when may a two-register value join with its
    /// high word in the first register where the ABI puts it?  Read by
    /// [`crate::p4_calls::kuna_bejoin::mode`].
    pub be_join: crate::kuna_bejoin::BeJoinMode,
    /// (kuna) `option bejoinpass`: how a big-endian pair a call hands back to
    /// the RETURN joins. Read by [`crate::p4_calls::kuna_bejoinpass`].
    pub be_join_pass: crate::kuna_bejoinpass::BeJoinPassMode,
    pub call_wide: bool,
    /// (kuna) `option rustabi` (0 off / 1 auto / 2 always): keep a rustc
    /// two-register `ScalarPair` return intact; read by [`crate::kuna_rustabi`].
    pub rust_abi: u8,
    /// (kuna) The source language of this image (`option sourcelang` override
    /// applied): what `option rustabi auto` tests and `option reloadarg`
    /// stands down on.  Copied from the engine `Architecture` in
    /// `build_arch_handle`.
    pub source_lang: crate::kuna_sourcelang::SourceLang,
    /// (kuna) `option fatstr` mode; read by [`crate::p5_types::kuna_fatstr`].
    /// Copied from the engine `Architecture` in `build_arch_handle`.
    pub fat_str: u8,
    /// (kuna) `option gomorestack` mode; read by
    /// [`crate::p2_lift::kuna_gomorestack`].  Copied from the engine
    /// `Architecture` in `build_arch_handle`.
    pub go_morestack: u8,
    pub rust_probestack: crate::kuna_rustprobestack::RustProbestackMode,
    /// (kuna) `option chkstkdarwin` on an AArch64 language; read by
    /// [`crate::p2_lift::kuna_chkstkdarwin`].  Copied from the engine
    /// `Architecture` in `build_arch_handle`.
    pub chkstk_darwin: bool,
    /// (kuna) The stack alignment the target's ABI keeps where the prototype
    /// model's stack slots misstate it, 0 to take the slots; read by
    /// [`crate::p3_dataflow::kuna_framealign`].
    pub stack_abi_align: u64,
    /// (kuna) The register an x86 frame realigns through besides the stack
    /// pointer, `""` for none; read by [`crate::p3_dataflow::kuna_framealign`].
    pub stack_frame_register: &'static str,
    /// (kuna) The bytes a call pushes on a target whose ABI keeps the stack
    /// 16-aligned at calls, 0 for none; read by
    /// [`crate::p3_dataflow::kuna_framealign`].
    pub stack_entry_push: u64,
    pub x86_dynamic_elf: bool,
    /// (kuna) `option typevote`; read by [`crate::p5_types::kuna_typevote`].
    pub type_vote: bool,
    /// (kuna) `option tailmerge`; read by [`crate::p8_structure::kuna_tailmerge`].
    pub tail_merge: bool,
    /// (kuna) `option tailmerge on` (not `all`); read by [`crate::p8_structure::kuna_tailmerge`].
    pub tail_merge_split: bool,
    /// (kuna) `option gobool` mode; read by [`crate::p4_calls::kuna_gobool`].
    /// Copied from the engine `Architecture` in `build_arch_handle`.
    pub go_bool: u8,
    /// (kuna) `option gowritebarrier` mode; read by
    /// [`crate::p2_lift::kuna_gowritebarrier`].  Copied from the engine
    /// `Architecture` in `build_arch_handle`.
    pub go_write_barrier: u8,
    /// (kuna) `option gonewtype`; read by [`crate::p5_types::kuna_gonewtype`].
    /// Copied from the engine `Architecture` in `build_arch_handle`.
    pub go_new_type: bool,
    /// (kuna `swifttypes`) Type Swift metadata accessor call results; read by
    /// [`crate::p5_types::kuna_swiftmetaresult`]. Copied from the engine
    /// `Architecture` in `build_arch_handle`.
    pub swift_metadata_results: bool,
    /// (kuna) The `SoftwareBreakpoint` user-op id when `option ptrauthtrap`
    /// is on; read by [`crate::p2_lift::kuna_ptrauthtrap`].
    pub ptrauth_trap_userop: Option<kuna_base::types::uint4>,
    /// (kuna) The language is arm64e's; read by
    /// [`crate::p4_calls::kuna_hiddenretarg`].
    pub arm64e: bool,
    /// (kuna) angr-style default naming: an unknown callee / global prints as
    /// `sub_<addr>` / `dat_<addr>` rather than `func_<addr>` (C++
    /// `Architecture::name_style_angr`, default-on).  Read by the call-spec
    /// printed-name resolution ([`FuncCallSpecs::fspec_printed_name`](crate::fspec::FuncCallSpecs::fspec_printed_name)).
    pub name_style_angr: bool,
    /// (kuna, Phase 3) Ghidra-convention fallback naming (`FUN_`/`DAT_`/`LAB_`),
    /// set only by the ghidra-mode registerProgram — see
    /// `Architecture::name_style_ghidra`.  Wins over `name_style_angr` in
    /// [`Self::kuna_name_style`].
    pub name_style_ghidra: bool,
    /// (kuna) Collapse local-variable declarations whose fully-rendered line is
    /// identical (the scalar analogue of the composite-symbol decl collapse).  Read
    /// by [`PrintC::emit_local_var_decls`](crate::printc); `option dedupvardecls`,
    /// default-off (angr-inspired, S9).
    pub dedup_var_decls: bool,
    /// (kuna) GH-558: present canonicalized `INT_LESS(x, c+1)` comparisons in
    /// their original `x <= c` form (C++ `present_lessequal`, DIV-2 default-on).
    /// Read by [`ActionPresentCompareForm`](crate::kuna_compareform::ActionPresentCompareForm).
    pub present_lessequal: bool,
    /// Keep mapped global array bases separate from negative element offsets.
    pub global_array_anchor: bool,
    /// Fold comparisons proven constant for every input (`opaquepredicate`).
    pub opaque_predicate: crate::kuna_opaquepredicate::OpaquePredicateMode,
    pub deobfuscate_mba: bool,
    /// (kuna `bytestorewidth`) Mirror of `Architecture::byte_store_width`.
    pub byte_store_width: bool,
    /// (kuna `boolbranch`) Mirror of `Architecture::bool_branch_keep`.
    pub bool_branch_keep: bool,
    /// (kuna `boolbranch return`) Mirror of `Architecture::bool_ret`, in C output only.
    pub bool_ret: bool,
    /// (kuna `flaghoist`) Mirror of `Architecture::flag_hoist`.
    pub flag_hoist: bool,
    /// (kuna `boolbranch tree`) Mirror of `Architecture::bool_ret_tree`, in C output only.
    pub bool_ret_tree: bool,
    /// (kuna `tailjoin`) Mirror of `Architecture::tail_join`.
    pub tail_join: bool,
    /// (kuna `retbranch`) Mirror of `Architecture::ret_branch`.
    pub ret_branch: bool,
    /// (kuna) refuse to split a shared RETURN block that stores to GLOBALS
    /// (`retsplitglobal`).  Read by
    /// [`Funcdata::return_split_is_splittable`](crate::funcdata::Funcdata),
    /// the predicate both `ActionReturnSplit` and `ActionReturnDup` consult.
    pub ret_split_global: bool,
    /// (kuna) `retsplitlimit`, read by `Funcdata::return_split_apply`.
    pub ret_split_limit: Option<u64>,

    /// (kuna) CALLOTHER user-op ids the architecture registered under a byte
    /// shuffle name ([`SHUFFLE_USEROP_NAMES`](crate::kuna_simdlane::SHUFFLE_USEROP_NAMES)),
    /// resolved once per program in `Architecture::build_arch_handle` so
    /// [`RuleSimdShuffleLane`](crate::kuna_simdlane::RuleSimdShuffleLane) can
    /// name a CALLOTHER without reaching the full `Architecture`.
    pub simd_shuffle_userops: Vec<kuna_base::types::uint4>,
    /// (kuna) CALLOTHER ids of the x87 integer conversions read by
    /// [`RuleX87Truncate`](crate::kuna_x87truncate::RuleX87Truncate).
    pub x87_float_to_int_userops: Vec<kuna_base::types::uint4>,
    /// (kuna) CALLOTHER ids of the partial operations read by
    /// [`RuleHexFloat`](crate::kuna_hexfloat::RuleHexFloat), or none of them.
    pub hexagon_float_userops: Vec<kuna_base::types::uint4>,
    /// SLEIGH FIST/FISTP conversion userops and their signed output widths.
    /// Resolved by name once when building the architecture snapshot.
    pub x87_integer_userops: Vec<(kuna_base::types::uint4, int4)>,
    /// (kuna) CALLOTHER ids of the float roundings p-code has no operator for
    /// ([`USEROP_NAMES`](crate::kuna_roundingops::USEROP_NAMES)), typed float in
    /// and out by [`kuna_roundingops`](crate::kuna_roundingops).
    pub float_rounding_userops: Vec<kuna_base::types::uint4>,
    /// The native AArch64 vector byte-count query, resolved from the loaded language.
    pub sve_cntb_userop: Option<kuna_base::types::uint4>,
    /// The native AArch64 scalar word broadcast, resolved from the loaded language.
    pub sve_dup_s_userop: Option<kuna_base::types::uint4>,
    /// (kuna) `returnbranch`, default-on: a RETURN whose target the entry
    /// prefix proves constant flows as an indirect branch
    /// ([`crate::kuna_returnbranch`]). Off keeps the spec's RETURN.
    pub return_branch: bool,
    /// (kuna) GH-8724: re-express a strided-induction offset as counter*stride
    /// (C++ `recover_array_stride`, DIV-3 default-on).  Read by
    /// [`RuleArrayStride`](crate::kuna_arraystride::RuleArrayStride).
    pub recover_array_stride: bool,
    /// (kuna) GH-9230/1537: recover constant-fill store/copy runs as
    /// `builtin_memset` (C++ `memset_recover`, DIV-2 default-on).  Read by
    /// [`RuleMemsetCopy`](crate::kuna_memsetsequence::RuleMemsetCopy).
    pub memset_recover: bool,
    /// (kuna `rodatastring`) Collapse a read-only string block copy into
    /// `builtin_strncpy`.  Read by
    /// [`RuleRodataStringCopy`](crate::kuna_rodatastring::RuleRodataStringCopy).
    pub rodata_string: bool,
    /// (kuna `heaprodatastring`) Collapse a heap-destination read-only block
    /// copy (wide overlapping STOREs) into `builtin_strncpy`.  Read by
    /// [`RuleHeapRodataString`](crate::kuna_heaprodatastring::RuleHeapRodataString).
    pub heap_rodata_string: bool,
    /// (kuna `ptrdepthcap`) Refuse to deepen an already unsatisfiable pointer
    /// equation while propagating types: a candidate `ptr(ptr(ptr(..)))` collapses
    /// to `ptr(undefined<N>)`, which is a fixed point.  Read by
    /// `ActionInferTypes::propagateTypeEdge` (`coreaction_infertypes`); the
    /// mechanism lives in `kuna_ptrdepth`.
    pub ptrdepthcap: bool,
    /// (kuna `ptrptr`) Let a LOAD or STORE type its address `T **` when the
    /// value moved is a `T *` and the address family is an array of pointers.
    /// Read by `propagate_load_store` (`coreaction_infertypes`); the rule lives
    /// in `kuna_ptrptr`.
    pub ptr_ptr: bool,
    /// (kuna `framepointee`) Keep a frame object's element type off pointers
    /// that only address other storage; the rule lives in `kuna_framepointee`.
    pub frame_pointee: bool,
    /// (kuna `calltargettype`) Give an indirect call's target the
    /// function-pointer type the call states; set only when `ctypes` is on too.
    /// Read by
    /// [`ActionCallTargetType`](crate::kuna_calltargettype::ActionCallTargetType).
    pub call_target_type: bool,
    /// (kuna `calltargettype`) C output: a parameter or global takes the call's
    /// type too, and a target whose uses disagree is cast at each call. The
    /// Rust speller spells every pointer to code `*const ()`, so neither changes
    /// anything there. Read by
    /// [`retype_call_targets`](crate::kuna_calltargettype::retype_call_targets).
    pub call_target_c: bool,
    /// (kuna `signedness`) How the sign of a result is chosen. Read by
    /// [`result_type`](crate::kuna_resultsign::result_type).
    pub signedness: crate::kuna_typeround::SignPolicy,
    /// (kuna `signedness`) [`Architecture::signedness_floor`](crate::architecture::Architecture::signedness_floor).
    pub signedness_floor: kuna_base::types::int4,
    /// (kuna `callrettype`) The output language is C, which converts a `void *`
    /// to or from a pointer to an object on assignment, so a refused call result
    /// assigned across that pair needs no cast. Read by
    /// [`refused_token`](crate::kuna_callrettype::refused_token).
    pub call_ret_void_c: bool,
    /// (kuna `floatglobals`) The globals the program only moves through float
    /// registers, once the scan has run; read by
    /// [`float_only`](crate::kuna_floatglobals::float_only).
    pub float_globals: Option<Rc<crate::kuna_floatglobals::FloatGlobals>>,
    /// (kuna `floatglobals`) The option is on and the scan can run but has not.
    pub float_globals_pending: bool,
    /// (kuna `floatglobals`) A vote asked while the scan was pending.
    pub float_globals_wanted: std::cell::Cell<bool>,
    /// (kuna `boolbyte`) Offer `bool` as a `getLocalType` candidate for a byte
    /// whose every read is a truth test.  Mirror of
    /// [`Architecture::bool_byte`](crate::architecture::Architecture); the walk
    /// lives in [`kuna_boolbyte`](crate::p5_types::kuna_boolbyte).
    pub bool_byte: bool,
    /// (kuna) The printer spells a residual one-byte TYPE_UNKNOWN as C `char`
    /// (`realtypes` on, C output), so its promotion sign-extends.  Read by
    /// [`kuna_truncarg`](crate::p9_emit::kuna_truncarg).
    pub unknown_byte_is_char: bool,
    /// (kuna) The printer spells residual TYPE_UNKNOWN bytes as an integer
    /// (`realtypes` on, or an output language with no unknown-bytes type), so a
    /// float assigned into them reads as a numeric conversion.  Read by
    /// [`kuna_floatstore`](crate::p9_emit::kuna_floatstore).
    pub unknown_is_integer: bool,
    /// (kuna) The output language promotes a sub-`int` argument to `int`
    /// (`LangCaps::integer_promotion`).  Read by
    /// [`kuna_truncarg`](crate::p9_emit::kuna_truncarg).
    pub int_promotion: bool,
    /// (kuna `charbyte`) Keep `char` for a byte loaded through a `char *`.
    /// Mirror of [`Architecture::char_byte`](crate::architecture::Architecture);
    /// the rule lives in [`kuna_charbyte`](crate::p5_types::kuna_charbyte).
    pub char_byte: bool,
    /// (kuna `castarith`) Mirror of
    /// [`Architecture::cast_arith`](crate::architecture::Architecture), on only for
    /// C output; read by [`kuna_castarith`](crate::p9_emit::kuna_castarith).
    pub cast_arith: bool,
    /// (kuna `castindex`) Mirror of
    /// [`Architecture::cast_index`](crate::architecture::Architecture), on only for
    /// C output; read by [`kuna_castarith`](crate::p9_emit::kuna_castarith).
    pub cast_index: bool,

    /// (kuna `ptrfromuse`) Type a function input whose only memory role is to be a
    /// LOAD/STORE base as a pointer; mirrors
    /// [`Architecture::ptr_from_use`](crate::architecture::Architecture).  Read by
    /// `ActionInferTypes::buildLocaltypes` (`coreaction_infertypes`); the mechanism
    /// lives in [`kuna_ptrfromuse`](crate::p5_types::kuna_ptrfromuse).
    pub ptr_from_use: crate::p5_types::kuna_ptrfromuse::PtrFromUseMode,
    /// (kuna `charptr`) Commit a pointer used only on characters to `char *`;
    /// option `charptr on|off`.  Copied from
    /// [`Architecture::char_ptr`](crate::architecture::Architecture).  The rule
    /// lives in [`kuna_charptr`](crate::p5_types::kuna_charptr).
    pub char_ptr: bool,
    /// (kuna `valuewitness`) Type a Swift value witness table loaded through
    /// type metadata. Copied from
    /// [`Architecture::analysis_valuewitness`](crate::architecture::Architecture).
    pub analysis_valuewitness: bool,
    /// Android ELF with the NDK JNI type declarations installed.
    pub android_jni: bool,
    pub android_calls: Rc<crate::kuna_androidcalls::AndroidCalls>,
    /// (kuna `elemptr`) Declare a pointer used only as an array of one element
    /// type as that pointer; option `elemptr on|off`.  Copied from
    /// [`Architecture::elem_ptr`](crate::architecture::Architecture).  The rule
    /// lives in [`kuna_elemptr`](crate::p5_types::kuna_elemptr).
    pub elem_ptr: bool,
    /// (kuna `elemptr`, `ptrfromuse`) The sections a program's data objects live
    /// in, sorted and inclusive; the `globalref` ranges, copied from the
    /// Architecture.
    pub elem_ptr_ranges: std::rc::Rc<Vec<(u64, u64)>>,
    /// (kuna `ptrfromuse`) The image has a section table, so an empty
    /// [`Self::elem_ptr_ranges`] means it holds no data objects.  Copied from
    /// [`Architecture::section_table`](crate::architecture::Architecture).
    pub section_table: bool,
    /// (kuna `libctypes`) The named libc aggregate tables are on.  Copied from
    /// [`Architecture::analysis_libctypes`](crate::architecture::Architecture);
    /// read by [`kuna_libcfit`](crate::p5_types::kuna_libcfit), which holds a
    /// named libc pointer vote to what the caller does through it.
    pub libctypes: bool,
    /// (kuna `wintypes`) The load built types from the Windows API table, whose
    /// records answer to the same rules as the laid-out libc records.
    pub sdk_types: bool,
    /// (kuna `wintypes`) The Windows API table, for the pointer a
    /// `GetProcAddress` of a tabled name returns ([`crate::kuna_procaddress`]).
    pub sdk_api: Option<Rc<crate::kuna_procaddress::SdkApi>>,
    /// (kuna) reconstruct a compiler-lowered comparison cascade into a switch
    /// (C++ `recover_lowered_switch`, default-on).  Read by the
    /// [`crate::kuna_loweredswitch`] detect/install actions.
    pub recover_lowered_switch: bool,
    /// (kuna) an unread zero element right after an open stack character array
    /// is its terminator (`nulterminator`).  Read by
    /// [`Funcdata::gather_varnodes`](crate::funcdata_spacebase) for
    /// [`crate::p6_variables::kuna_nulterminator::close_at_terminator`].
    pub nul_terminator: bool,
    /// (kuna) a stack pointer walk's one-past-the-end bound is expressed on the
    /// walked buffer, which is recovered as one array (`endptrbound`).  Read by
    /// [`crate::p6_variables::kuna_endptrbound::gather_walks`].
    pub end_ptr_bound: bool,
    /// (kuna) a frame object whose address only fills declared `T *` parameters
    /// is declared `T` (`castobject`).  Read by
    /// [`crate::p6_variables::kuna_castobject::declare_out_params`].
    pub cast_object: bool,
    /// (kuna `msvcbyval`) The declarations with a by-value class of unstated
    /// size, by entry; snapshotted from the architecture at `build_arch_handle`.
    pub msvc_byval_decls: Rc<crate::p4_calls::kuna_msvcbyval::ByvalDecls>,
    /// (kuna `msvcbyval`) The entries an MSVC name declares as building an
    /// object at an address they are handed.
    pub msvc_builders: Rc<crate::p4_calls::kuna_msvcbyval::Builders>,
    /// (kuna) drop a trailing register argument a previous call's clobber put
    /// there (`argclobber`).  Read by
    /// [`crate::p4_calls::kuna_argclobber::drop_clobber_tail_arg`]; off by
    /// default, so the fixture seam carries `false`.
    pub arg_clobber: bool,
    /// (kuna) a register forwarded untouched to a callee whose recovered
    /// prototype reads it becomes a parameter (`passthrough`).  Read by
    /// [`crate::p4_calls::kuna_passthrough`]; it needs a prototype `protoorder`
    /// parked, which no fixture has, so the seam carries the shipped default.
    pub pass_through: bool,
    /// (kuna) Option `passthrough` `on` (not `bodies`): a declared import
    /// result an exported wrapper hands back is its return value.
    pub pass_through_imports: bool,
    /// (kuna) Option `vcallthis`: an indirect call through the table of the
    /// object in the first argument register passes that object
    /// ([`crate::p4_calls::kuna_vcallthis`]).
    pub vcall_this: bool,
    /// (kuna) `mixedtailret`: a value returned beside a claimed tail-call
    /// result is returned too.  Read by [`crate::p4_calls::kuna_mixedtailret`].
    pub mixed_tail_ret: bool,
    /// (kuna) `cachereturn`: a return register holding one memory cell's value
    /// on every path is returned.  Read by [`crate::p4_calls::kuna_cachereturn`].
    pub cache_return: bool,
    /// (kuna) `pairleftover`: a pair whose upper word is a leftover returns its
    /// lower register.  Read by [`crate::p4_calls::kuna_pairleftover`].
    pub pair_leftover: bool,
    /// (kuna) `armfloatreturn` is on and the image states the ARM VFP calling
    /// convention.  Read by [`crate::p4_calls::kuna_armfloatreturn`].
    pub arm_float_return: bool,
    /// (kuna) `armfloatargs` is on and the image states the ARM VFP calling
    /// convention.  Read by [`crate::p4_calls::kuna_armfloatargs`].
    pub arm_float_args: bool,
    /// (kuna) The default model before `armfloatreturn` widens it, kept for the
    /// AEABI helpers that use the base standard in every image.  Read by
    /// [`crate::p4_calls::kuna_armfloatreturn::helper_model`].
    pub arm_base_model: Option<Rc<crate::fspec::ProtoModel>>,
    /// (kuna) The core-register (soft-float) model a declared AEABI helper
    /// prototype is laid out under while `armfloatreturn` applies.  Read by
    /// [`crate::p4_calls::kuna_armfloatreturn::declared_helper_model`].
    pub arm_helper_model: Option<Rc<crate::fspec::ProtoModel>>,
    /// What the image says about floating-point arguments (`Some(false)`: they
    /// travel in integer registers).  Read by [`crate::p4_calls::kuna_typedcallabi`].
    pub float_arg_registers: Option<bool>,
    /// The spec's soft-float model on a soft-float image, if it has one.
    pub soft_float_model: Option<Rc<crate::fspec::ProtoModel>>,
    /// (kuna) The soft-float model a declaration that names no convention is
    /// laid out under, on an image without floating-point hardware.  Read by
    /// [`crate::p4_calls::kuna_typedcallabi::undeclared_model`].
    pub soft_float_declarations: Option<Rc<crate::fspec::ProtoModel>>,
    /// (kuna) The image is ARM and states the VFP variant, where a variadic
    /// declaration returns under the base standard.  Read by
    /// [`crate::p4_calls::kuna_typedcallabi::undeclared_model`].
    pub vfp_variadic: bool,
    /// The default model with the variadic return rules, derived on first use.
    pub variadic_declarations: std::cell::OnceCell<Option<Rc<crate::fspec::ProtoModel>>>,
    /// The narrowest return value, in bytes, that the caller rather than the
    /// callee extends to its register (`i32::MAX`: none).  Read by
    /// [`crate::p4_calls::kuna_typedcallabi`].
    pub caller_extends_returns_from: i32,
    /// (kuna) How the image passes a floating-point value in the variadic part
    /// of a call.  Read by [`crate::p4_calls::kuna_varargretreg`].
    pub vararg_floats: crate::p4_calls::kuna_varargretreg::VarargFloats,
    /// (kuna) how a narrow integer argument or return value fills its register
    /// (`narrowext`).  Read by [`crate::p4_calls::kuna_narrowext`].
    pub narrow_ext: crate::kuna_narrowext::Rules,
    /// (kuna) `readonlycalls`, read by `Heritage::guard_calls`: the guard count
    /// at which a pass leaves read-only ranges unguarded, `None` when off.
    pub readonly_calls: Option<u64>,
    /// (kuna) `persistcalls`, read by `Heritage::guard_calls`: the guard count at
    /// which a pass guards a persistent global only next to its accesses, `None`
    /// when off.
    pub persist_calls: Option<u64>,
    /// (kuna `calleereginputs custom`) Per-callee-entry input-register key, and
    /// the model for each key: so a function's own evaluation prints the same
    /// custom register parameters its callers pass. Copied from the global
    /// architecture per function; empty unless the whole-image rule decided one.
    pub kuna_custom_reg_callers: Rc<std::collections::HashMap<u64, u16>>,
    pub kuna_custom_reg_models: Rc<std::collections::HashMap<u16, Rc<crate::fspec::ProtoModel>>>,
    /// (kuna) narrow a register parameter to the low part its uses consume
    /// (`narrowargs`). Read by [`crate::kuna_narrowargs`].
    pub narrow_args: bool,
    /// (kuna) narrow a register-local web whose values fit a low part
    /// (`regnarrow`). Read by [`crate::kuna_regnarrow`].
    pub narrow_locals: bool,
    /// (kuna) a call reads the narrow value its callee returns zero-extended
    /// (`narrowret`). Read by [`crate::kuna_narrowret`].
    pub narrow_ret: bool,
    /// (kuna) also narrow a register-local web of sign extensions
    /// (`regsigned`). Read by [`crate::kuna_regnarrow`].
    pub narrow_signed: bool,
    /// (kuna) keep a register flag tested at full width at that width
    /// (`flagwidth`). Read by [`crate::kuna_flagwidth`].
    pub flag_width: bool,
    /// (kuna) keep a counted variadic double that also feeds an earlier
    /// argument (`varargsharedfloat`).  Read by
    /// [`crate::p4_calls::kuna_varargsharedfloat::feeds_earlier_argument`].
    pub vararg_shared_float: bool,

    /// (kuna) completion level for the two upstream partial-range call-overlap
    /// guards (`calloverlap`): off (what kuna shipped before the option), auto
    /// (the default: both guards for a narrow scalar slot in a wide register),
    /// in (`Heritage::guardCallOverlappingInput` for every contained slot) or
    /// full (that plus `Heritage::tryOutputOverlapGuard`, i.e. upstream Ghidra).  Read by
    /// [`Heritage::guard_calls`](crate::p3_dataflow::heritage::Heritage) at both
    /// `ContainedBy` arms; the level vocabulary lives in
    /// [`crate::p3_dataflow::kuna_calloverlap`].
    pub call_overlap: int4,
    /// (kuna) predicate strength for tolerating a caller-save spill among a
    /// trial Varnode's descendants (`spillargtrial`): `0` = upstream, every
    /// `CPUI_STORE` rejects, `1` = the same, then a call through a pointer takes
    /// back what the others through it pass, `2` = tolerate a store that is one
    /// half of a spill/reload pair, `3` = tolerate any caller-frame store.
    /// Read by [`Funcdata::only_op_use`](crate::funcdata::Funcdata) through
    /// [`crate::p4_calls::kuna_spillargtrial::store_is_caller_save_spill`].
    pub spill_arg_trial: int4,
    /// (kuna) `option indexaliasguard off|load|global|full`: how much of the
    /// upstream index-alias arm at the end of `Heritage::guard`
    /// (`heritage.cc:1194`, the `highPtrPossible` gate) runs — `load` puts an
    /// `addrforce` `CPUI_COPY` read of the range before every indexed-stack LOAD
    /// it intersects (`Heritage::guardLoads`, heritage.cc:1570), `global` adds
    /// the `CPUI_INDIRECT` on a global range across every STORE into its space
    /// and a `CPUI_COPY` read of it before every LOAD that may read it,
    /// `full` adds the `CPUI_INDIRECT` across every STORE that can reach any range
    /// (`Heritage::guardStores`, heritage.cc:1538).  `off` leaves both arms
    /// unreached, so a stack slot only ever read through an indexed pointer has
    /// no reader at all and its initializing store dies to `ActionDeadCode`.
    /// Levels in [`crate::p3_dataflow::kuna_indexaliasguard`]; read by
    /// [`Heritage::guard`](crate::p3_dataflow::heritage::Heritage).
    pub index_alias_guard: int4,
    /// (kuna) `option arrayextent off|bound|on`: how far the open range at an
    /// indexed stack base reaches past upstream's four elements. Levels in
    /// [`crate::p6_variables::kuna_arrayextent`]; read by `gather_open`.
    pub array_extent: int4,
    /// (kuna) `option countedwalk`: a stack pointer walk a counter ends gets
    /// room for what it may touch ([`crate::p6_variables::kuna_countedwalk`]).
    pub counted_walk: bool,
    /// (kuna) `option arraysize off|on|calls`: end an escaped stack buffer at
    /// the byte count its calls state. Levels in
    /// [`crate::p6_variables::kuna_arraysize`]; read by `restructure`.
    pub array_size: int4,
    /// Keep physical frame writes live when conservative stack aliasing is requested.
    pub stack_alias_deadstore: bool,
    /// For this pipeline only the registers marked global carry state in C
    /// across calls (`Architecture::pipeline_registers`).
    pub private_registers: bool,
    /// (kuna) C reads and writes CODE by calls, not through a pointer: see
    /// [`crate::kuna_codespace`].
    pub code_calls: bool,
    /// A PIECE no wider than this is a partial write of a general register, not a
    /// join of lanes ([`crate::p4_calls::kuna_laneglue`]).
    pub lane_join_width: int4,
    /// Operation-specific typed views over shared physical frame storage.
    pub stack_views: bool,
    /// Opt-in dynamic stack allocation.
    pub stack_alloc: bool,
    /// C output can represent proved native restoration with a lexical VLA scope.
    pub stack_alloc_scopes: bool,
    /// The target passes every variadic argument on the stack (Apple arm64),
    /// so a variadic tail stored through a lowered allocation starts at the
    /// call's stack pointer. Read by `stackalloc`.
    pub stack_alloc_stacked_varargs: bool,
    /// (kuna `libcnames`) Name locals from the library calls they meet.
    /// See [`crate::kuna_libcnames`].
    pub libc_names: bool,
    /// Opt-in frame-bounded arrays for call-escaped integer storage.
    pub call_array_extent: bool,
    /// (kuna `stackstruct`) Lay out an address-taken frame record as one structure.
    pub stack_struct: bool,
    /// (kuna) `devectorize` — re-roll a vectorized reduction into its scalar loop.
    pub devectorize_reduction: bool,
    /// (kuna) `strlenscan` — collapse an inline `repnz scasb` length into `strlen`.
    pub strlen_scan: bool,
    /// (kuna) `divsteps` — collapse TriCore divide steps into a division.
    pub div_steps: int4,
    /// (kuna) `stdiomacro` — print glibc's inlined stdio fast paths as the call.
    pub stdio_macro: bool,
    /// (kuna) `repstring` — collapse an x86 `rep movs`/`rep stos`/`repz cmpsb` loop
    /// into a copy, fill or compare builtin.
    pub rep_string: bool,
    /// (kuna) `repstring frame` — also one into the function's own frame.
    pub rep_string_frame: bool,
    /// (kuna) `stringcalls` — print an inlined string or memory routine as the
    /// library call, resolved against the compiler model.
    pub string_calls: bool,
    /// (kuna) `stringcalls` — the C runtime is Microsoft's, whose `strcmp`
    /// returns exactly -1, 0 or 1.
    pub string_calls_exact: bool,
    /// (kuna) region-based (Phoenix/SAILR) structurer: structure the CFG by
    /// walking the [`KunaRegionIdentifier`](crate::p7_regions::kuna_regionid)
    /// region tree and matching Phoenix acyclic schemas instead of running
    /// Ghidra's `CollapseStructure` (`region_structure`, DIV-12 default-on: the
    /// primary structuring path; falls back to `CollapseStructure` on irreducible code).
    /// Read by [`ActionBlockStructure`](crate::blockaction::ActionBlockStructure).
    pub region_structure: bool,
    /// (kuna) source-layout tie-break for `ruleBlockIfNoExit`'s clause arm
    /// (`guard_arm`, option `guardarm`).  Where it applies and BOTH out-arms
    /// are eligible clauses, the earlier-addressed arm becomes the `if` clause
    /// instead of out-index 0.  Read by
    /// [`ActionBlockStructure`](crate::blockaction::ActionBlockStructure).
    pub guard_arm: crate::p8_structure::kuna_ifnoexit::GuardArmMode,
    /// (kuna) which exit of a loop the structurers keep (`loop_cond_hoist`,
    /// option `loopcondhoist`).  Read by
    /// [`ActionBlockStructure`](crate::blockaction::ActionBlockStructure) and
    /// [`ActionReturnSplit`](crate::blockaction::ActionReturnSplit).
    pub loop_cond_hoist: crate::p8_structure::kuna_loopcond::LoopCondHoist,
    /// Preserve secondary natural-loop latches as continues (`loopcontinue`).
    pub loop_continue: bool,
    /// (kuna) `loopcontinue auto` — the recorded jump statements keep their
    /// tests apart in an unoptimized function ([`crate::p8_structure::kuna_o0jumps`]).
    pub loop_continue_record: bool,
    /// (kuna) `loopcontinue auto` (not `autolatch`) — tests into a loop head
    /// stay apart too.
    pub loop_continue_heads: bool,
    /// (kuna `loopcontinue`) The output language's do-while runs its test on
    /// `continue;`: C `do..while` and Go's `for` post statement do, Rust's
    /// `loop { ..; if !(c) { break; } }` restarts the body instead.
    pub do_while_continue: bool,
    /// (kuna `gotonext`) Re-derive switch fall-thru chains before the case sort.
    pub goto_next: bool,
    /// (kuna `postinc`) A pointer step after its dereference prints as `*p++`.
    pub post_increment: bool,
    /// (kuna) region structurer cyclic loop-successor refinement
    /// (`region_loop_refine`, opt-in default-off).  When set (and
    /// `region_structure` is on), multi-exit / multi-latch / mid-entry loops are
    /// refined (secondary exits & latches virtualized to break/continue gotos) so
    /// they fold into structured loops instead of falling back to
    /// `CollapseStructure`.  Read by
    /// [`crate::p8_structure::region_structurer::run_region_structurer`].
    pub region_loop_refine: bool,
    /// (kuna) region structurer last-resort edge-virtualization ORDERING (SAILR P2,
    /// `region_edge_order`, opt-in default-off).  When set (and `region_structure`
    /// is on), the structurer orders the edges it virtualizes to gotos via angr's
    /// dominance-tiered bucketing (crossing / secondary / other) + the H2 post-
    /// dominator heuristic (capped), instead of the flat H1/H3 + address ordering.
    /// Only changes WHICH goto is chosen when virtualizing, so OFF is byte-identical.
    /// Read by [`crate::p8_structure::region_structurer::run_region_structurer`].
    pub region_edge_order: bool,
    /// (kuna) region structurer false-clause if-then arm (`region_false_clause`,
    /// opt-in default-off; Ghidra `ruleBlockIf` `i == 0`).  When set (and
    /// `region_structure` is on), the ITE schema also folds the false-edge clause
    /// after `negateCondition`; OFF is byte-identical to the base schema.  Read by
    /// [`crate::p8_structure::region_structurer::run_region_structurer`].
    pub region_false_clause: bool,
    /// (kuna) short-circuit condition folding across a COMPLEX sibling block
    /// (`cond_fold`, option `condfold`, opt-in default-off).  When set, the
    /// short-circuit schema of BOTH structurers accepts a *complex* sibling
    /// condition block when it fits the level's printed-width budget AND either
    /// admission rule takes it — Rule A, a `BlockCopy` of one branch-free,
    /// comment-free `BlockBasic` with at most one statement-root call; or Rule B, the
    /// statement-shape allowlist, which also admits a nested `BlockCondition` so a
    /// guard cascade can fold.  The absorbed statements then render inside the
    /// `&&`/`||` operand as a C comma expression (angr Phoenix's
    /// `MultiStatementExpression`).  Read by
    /// [`crate::p8_structure::kuna_condfold::compute_condfold_sets`] at both
    /// precompute sites.  The value is the shared printed-width budget, which
    /// doubles as the option's on/off sentinel: `0` = off, `5` = `on` (angr
    /// parity), `9` = `wide`.
    /// (kuna) `outline` region spec (empty = off), option `outline`.
    pub outline_spec: String,
    /// (kuna) `option cleanupcode`: delete the Rust drop/deallocate call sites
    /// (`core::ptr::drop_in_place`, `<T as core::ops::drop::Drop>::drop`,
    /// `alloc::raw_vec::RawVecInner::deallocate`, `__rust_dealloc`) from the
    /// pre-SSA op graph.  Read by
    /// [`ActionRemoveCleanupCode`](crate::p2_lift::kuna_cleanupcode::ActionRemoveCleanupCode).
    pub remove_cleanup_code: bool,
    /// (kuna) `option varargsave`: fold the x86-64 System V variadic
    /// register-save prologue (`p4_calls/kuna_varargsave.rs`).
    pub vararg_save: bool,
    /// (kuna) The language is AArch64's, under no Windows compiler spec, and the
    /// image is not Apple's, whose variadic arguments go on the stack: Windows
    /// spills all eight argument registers. `varargsave` folds the AAPCS64
    /// register-save prologue there.
    pub vararg_save_aapcs64: bool,
    /// (kuna `varargsave`) The first function name in the export that
    /// `<stdarg.h>` defines (`Architecture::kuna_stdarg_clash`).
    pub kuna_stdarg_clash: Option<String>,
    /// (kuna) The language is x86-64 under a Windows compiler spec, whose
    /// argument registers have home slots (`p4_calls/kuna_homespill.rs`).
    pub win64_home_slots: bool,
    /// (kuna) Record how callers fill the argument registers of locked calls
    /// (`p4_calls/kuna_lockedcallargs.rs`); set while a prototype is asserted.
    pub kuna_locked_call_audit: bool,
    /// (kuna) `option linuxsyscall`: rewrite a 32-bit Linux `int 0x80` from an
    /// indirect call through the `swi` userop into a named call on the syscall
    /// the number in `EAX` selects.  Read by
    /// [`ActionLinuxSyscall`](crate::p2_lift::kuna_linuxsyscall::ActionLinuxSyscall).
    pub linux_syscall: bool,
    /// (kuna) `option msvcstrappend`: collapse inlined MSVC `std::string`
    /// appends into one call.  Read by
    /// [`ActionMsvcStrAppend`](crate::p2_lift::kuna_msvcstrappend::ActionMsvcStrAppend).
    pub msvc_str_append: bool,
    /// (kuna) `option x64syscall`: what register effects the x86-64 `SYSCALL`
    /// user-op carries.  Read by
    /// [`ActionX64Syscall`](crate::p2_lift::kuna_x64syscall::ActionX64Syscall).
    pub x64_syscall: crate::p2_lift::kuna_x64syscall::X64SyscallMode,
    /// Exact GCC AMD64 target supporting the ordinary SysV stack model.
    pub x64_syscall_memory_target: bool,
    /// (kuna) The language is x86-64, whose float return is the low lane of
    /// `xmm0` (`p4_calls/kuna_floatlane.rs`).
    pub x64_float_lane: bool,
    /// (kuna) The language is x86-32, where callee pops decide whether a GCC
    /// frame's outgoing slots line up (`p4_calls/kuna_varargstale.rs`).
    pub x86_32_slots: bool,
    /// (kuna) The language is x86-64 or AArch64, where every write of a
    /// general register's low 32 bits zeroes the rest
    /// (`p4_calls/kuna_wordreturn.rs`).
    pub zext_word_writes: bool,
    /// (kuna) The target passes a stack argument only as a register it stores
    /// (`p4_calls/kuna_passthrough.rs`, `stores_registers_as_arguments`).
    pub stack_args_from_registers: bool,
    /// (kuna) The user-op indices the `SYSCALL` constructor emits, resolved once
    /// per program because the boundary `ArchContext` carries no userop table.
    /// A user-op a compiler spec specialized with its own `<callotherfixup>` is
    /// left out, so a spec-declared model always wins.  Read by
    /// [`ActionX64Syscall`](crate::p2_lift::kuna_x64syscall::ActionX64Syscall).
    pub x64_syscall_userops: Vec<kuna_base::types::uint4>,
    /// (kuna `slotbarrier`) Where an escaped stack slot is guarded besides at calls.
    pub slot_barrier: crate::p3_dataflow::kuna_slotbarrier::SlotBarrierMode,
    /// The barrier user operations the language declares; empty under `off`.
    pub slot_barrier_userops: Vec<(kuna_base::types::uint4, crate::p3_dataflow::kuna_slotbarrier::Barrier)>,
    /// (kuna `octeoneffects`) Which Octeon user operations guard memory.
    pub octeon_effects: crate::kuna_octeoneffects::OcteonEffectsMode,
    /// The execution hazard barrier preserves register values during bounded
    /// return-target recovery, independently of the memory guard mode.
    pub octeon_ehb: Option<u32>,
    /// The Octeon atomic, system, reservation and ordering operations the language
    /// declares, resolved under [`Self::octeon_effects`]. Under `off` only a
    /// load-linked or store-conditional left without its upstream fixup (ghidra
    /// mode) remains; see `kuna_octeoneffects::userop_ids`.
    pub octeon_memory_userops: Vec<(u32, crate::kuna_octeoneffects::Effect)>,
    /// The Carmel ABI reserves the word at entry SP for the callee.
    pub(crate) carmel_entry_word: bool,
    /// (kuna) The operations that close and open Carmel's interrupt mask.
    pub carmel_mask_userops: Vec<u32>,
    /// (kuna) Unresolved Carmel call results (`kuna_callguards.rs`).
    pub(crate) carmel_call_guards: [Option<u32>; crate::p4_calls::kuna_callguards::BEHIND_CALL.len()],
    /// (kuna) The processor's segment operations by address-space index (C++
    /// `userops.segmentop`); empty when the spec declares none.
    pub segment_ops: Vec<Option<Rc<crate::kuna_segmentize::SegmentDef>>>,
    /// (kuna) `option syscallregs`, resolved against the loader's user-space
    /// fact: does the ARM/AArch64/RISC-V/MIPS/PowerPC system-call user-op read
    /// its setup registers and write its result?  Read by
    /// [`ActionSyscallRegs`](crate::p2_lift::kuna_syscallregs::ActionSyscallRegs).
    pub syscall_regs: bool,
    /// Horizon service lookup for an AArch64 NSO, keyed by the SVC immediate.
    pub horizon_svc: Option<crate::kuna_syscallregs::HorizonLookup>,
    /// (kuna) The processor family of the loaded language, when `syscallregs`
    /// models it.
    pub syscall_regs_family: Option<crate::p2_lift::kuna_syscallregs::SyscallFamily>,
    /// (kuna) The family's system-call user-op ids, minus any a compiler spec
    /// specialized with its own `<callotherfixup>`.
    pub syscall_regs_userops: Vec<kuna_base::types::uint4>,
    /// (kuna) `option pebnames`, resolved against the compiler spec and the
    /// loader's user-mode-PE fact: does
    /// [`ActionPebNames`](crate::p5_types::kuna_pebnames::ActionPebNames) act?
    pub peb_names: bool,
    /// (kuna) `option structsynth`: over which bases may
    /// [`ActionStructSynth`](crate::p5_types::kuna_structsynth::ActionStructSynth)
    /// synthesize a structure from constant-offset dereferences?
    pub struct_synth: crate::p5_types::kuna_structsynth::StructSynthMode,
    /// (kuna `structsynth`) The engine Architecture's `--jobs` worker ledger hook,
    /// shared: `None` outside a worker.
    pub struct_synth_shard: Option<crate::p5_types::kuna_structsynth::shard::ShardHandle>,
    /// (kuna) `option structmerge`: may a synthesized record take in the claims
    /// of a sibling reader of the same record?
    pub struct_merge: crate::p5_types::kuna_structmerge::StructMergeMode,
    /// (kuna) `option structheadless`: may a closed function's parameter be a
    /// record read only past its start?
    pub struct_headless: crate::p5_types::kuna_structheadless::StructHeadlessMode,
    /// (kuna) `option fieldtype`: is a synthesized field some access holds as a
    /// pointer declared as that pointer?  See
    /// [`kuna_fieldtype`](crate::p5_types::kuna_fieldtype).
    pub field_type: bool,
    /// (kuna) `option switchselector`: refuse a recovered lowered-switch record
    /// whose synthesized BRANCHIND would not get the switch value as its
    /// selector. Checked during [`lowered-switch detection`](crate::kuna_loweredswitch::ActionLowerSwitchDetect::detect).
    pub switch_selector_guard: bool,
    /// (kuna) `loweredswitch linear|all` — linear equality chains re-roll too.
    pub lowered_switch_linear: bool,
    /// (kuna) `loweredswitch tree|all` — compare trees re-roll from 2 to 64 cases.
    pub lowered_switch_tree: bool,
    /// (kuna) `loweredswitch auto` — unoptimized functions decide by the compiled tests.
    pub lowered_switch_compiled: bool,
    pub cond_fold: int4,
    /// (kuna `condfold noreturn|auto`) Which chains of tests into one shared
    /// block fold.  See [`crate::p8_structure::kuna_fatalchain`].
    pub cond_fold_chain: crate::p8_structure::kuna_fatalchain::ChainFold,
    /// (kuna) `condstmts`: most statements a folded condition operand may print
    /// before its test; negative = off.  See [`crate::p8_structure::kuna_condstmts`].
    pub cond_stmts: int4,
    /// (kuna `condstmts nest`) See [`crate::p8_structure::kuna_condstmts`].
    pub cond_stmts_nest: bool,
    /// (kuna `gotoreduce`) Which small return tails are duplicated into a `goto`
    /// source.  See [`crate::p8_structure::kuna_gotoreduce`].
    pub goto_reduce: crate::p8_structure::kuna_gotoreduce::GotoReduceMode,
    /// (kuna) angr `IfElseFlattener`: drop the `else` arm of a terminating-if
    /// 3-component `if` (`flatten_ifelse`, opt-in default-off).  Read by
    /// [`crate::p8_structure::kuna_ifelseflatten`]'s `ActionIfElseFlatten`.
    pub flatten_ifelse: bool,
    /// (kuna) angr SAILR `CrossJumpReverter`: duplicate a small *non-return*
    /// cross-jump tail into the `goto` source (`revert_cross_jumps`, opt-in
    /// default-off).  Read by
    /// [`crate::p8_structure::kuna_crossjumpreverter`]'s `ActionCrossJumpReverter`.
    pub revert_cross_jumps: bool,
    /// (kuna) angr structurer ITE region-dedup: merge a duplicated `if/else` tail
    /// (shared prefix/suffix across both arms) by hoisting the shared blocks out of
    /// the `if` — the inverse of the SAILR duplication passes (`dedup_ite_tail`,
    /// opt-in default-off).  Read by
    /// [`crate::p8_structure::kuna_dedupitetail`]'s `ActionDedupIteTail`.
    pub dedup_ite_tail: bool,
    /// (kuna) join duplicated loop latches (`dedupitetail latch`).
    pub latch_join: bool,
    /// (kuna) put back a threaded latch test first (`dedupitetail thread`).
    pub latch_thread: bool,
    /// (kuna) also put back a test whose skipping latch closes an inner loop (`dedupitetail threadall`).
    pub latch_thread_inner: bool,
    /// (kuna) run a loop latch's statements ahead of its exit test (`testsink`).
    pub test_sink: bool,
    /// (kuna) `threadguard` -- see `Architecture::thread_guard`.
    pub thread_guard: bool,
    /// (kuna) `nestedexit` -- see `Architecture::nested_exit`.
    pub nested_exit: bool,
    /// (kuna `volatileshape`) The shaping passes read a volatile read or write as a
    /// load or store; see [`crate::p8_structure::kuna_volatileshape`].
    pub volatile_shape: bool,
    /// (kuna) run a latch statement the loop entry shares at the loop top (`headsink`).
    pub head_sink: bool,
    /// (kuna) join two copies of a conditional test (`testjoin`).
    pub test_join: bool,
    /// (kuna) `testjoin entry`: join through same-register loads, drop emptied copies.
    pub test_join_entry: bool,
    /// (kuna) test a counter's stepped value where the latch tests it before the step (`testsink step`).
    pub test_step: bool,
    /// (kuna) angr `ITERegionConverter`: rewrite a two-arm assignment *diamond*
    /// (`if (c) v = A; else v = B;`) to a `?:` ternary (`v = c ? A : B;`)
    /// (`iteregion`, opt-in default-off — a **runtime choice**: matches source only
    /// when the source used a ternary).  Read by
    /// [`crate::p8_structure::kuna_iteregion`]'s `ActionIteRegion`.
    pub iteregion: bool,
    /// (kuna) `iteregion auto` -- the recorded conditional values decide an
    /// unoptimized function ([`crate::p8_structure::kuna_o0select`]).
    pub iteregion_record: bool,
    /// (kuna) `nullelse`: a null default set before a test prints as the
    /// test's `else` arm ([`crate::p8_structure::kuna_nullelse`]).
    pub null_else: bool,
    /// (kuna) `iteexpr`: extend iteregion to computed-expression diamond arms (see
    /// `Architecture::iteexpr`).  Per-function snapshot copy.
    pub iteexpr: bool,
    /// (kuna) `iteboolean`: re-roll a short-circuit `0`/`1` select diamond into a
    /// single boolean assignment (`x = a && b;`) — see `Architecture::iteboolean`.
    /// Read by [`crate::p8_structure::kuna_iteboolean`]'s `ActionIteBoolean`.
    pub iteboolean: bool,
    /// (kuna) `storesink`: a select whose only reader is a store the function
    /// returns after prints as that store in both arms
    /// ([`crate::p8_structure::kuna_storesink`]).
    pub store_sink: bool,
    /// (kuna) `rettriangle`: decline a `returndup` split at the join of a
    /// one-block `if` -- see `Architecture::returndup_triangle`.  Read by
    /// `Funcdata::returndup_apply`.
    pub returndup_triangle: bool,
    /// (kuna) `exitjoin` -- see `Architecture::exit_join`.
    pub exit_join: crate::p8_structure::kuna_exitjoin::ExitJoin,
    /// (kuna) `exitthread` -- see `Architecture::exit_thread`.
    pub exit_thread: bool,
    /// (kuna) `tailform`: the function-tail form policy, `None` when off -- see
    /// `Architecture::tail_form`.
    pub tail_form: Option<crate::p8_structure::kuna_tailform::TailFormPolicy>,
    /// (kuna) `returndup auto` in optimized functions -- see `Architecture::ret_shape`.
    pub ret_shape: crate::p8_structure::kuna_retshape::RetShapePolicy,
    /// (kuna) `paramcopyhoist`: anchor an unmodified incoming parameter's trim COPY
    /// in the entry block rather than at the MULTIEQUAL slot's predecessor tail —
    /// see `Architecture::param_copy_hoist`.  Read by
    /// [`crate::p6_variables::kuna_paramcopyhoist`]'s `hoist_target`.
    pub param_copy_hoist: bool,
    /// (kuna) angr SAILR gotoless `ReturnDuplicatorHigh`: duplicate a shared
    /// **bare-epilogue** RETURN block into each predecessor but one so a
    /// `if (c) { body; return X; } return Y;` guard shape structures as per-predecessor
    /// early returns (`duplicate_shared_returns`, opt-in default-off).  Read by
    /// [`crate::p8_structure::kuna_returndup`]'s `ActionReturnDup`.
    pub duplicate_shared_returns: bool,
    /// (kuna) `returndup calls` — also split a cross-jumped call tail per
    /// predecessor ([`crate::p8_structure::kuna_returndupcalls`]).
    pub duplicate_call_returns: bool,
    /// (kuna) `returndup auto` — the recorded return statements decide the
    /// splits in an unoptimized function ([`crate::p8_structure::kuna_o0returns`]).
    pub returndup_record: bool,
    /// (kuna) hoist a leading const-guard into an early return by peeling only the
    /// CONSTANT arm of a mixed return phi (`early_return`, opt-in default-off).  Read by
    /// [`crate::p8_structure::kuna_earlyreturn`]'s `ActionEarlyReturn`.
    pub early_return: bool,
    /// (kuna) continuation of `early_return` to the WIDE multi-way switch-phi return: peel
    /// each constant case arm to per-case `return K` past earlyreturn's 16-in-edge cap
    /// (`switch_return`, opt-in default-off).  Read by
    /// [`crate::p8_structure::kuna_switchreturn`]'s `ActionSwitchReturn`.
    pub switch_return: bool,
    /// (kuna) lower loop-exit `goto <successor>` edges to structured `break;`
    /// (a port of Ghidra `BlockGraph::scopeBreak`, DIV-10 default-on).  Read by
    /// [`ActionFinalStructure`](crate::blockaction::ActionFinalStructure) to gate
    /// [`crate::kuna_loopbreak_recovery::kuna_scope_break`].
    pub recover_loop_break: bool,
    /// (kuna) fold an order-safe single-use call return into its use site
    /// (`fold_call_returns`, DIV-14 default-on).  Read by `base_explicit`
    /// (`ActionMarkExplicit`) via [`crate::kuna_callretfold::call_output_foldable`].
    pub fold_call_returns: bool,
    /// (kuna) Run `Funcdata::markIndirectOnly` instead of the inert stub
    /// (option `indirectonly`, opt-in default-off).  Read by
    /// `ActionMarkIndirectOnly`.
    pub mark_indirect_only: bool,
    /// (kuna) Which variables of one data-type `ActionMergeType` joins
    /// (option `typemerge`, default evident).
    pub type_merge: crate::kuna_typemerge::TypeMerge,
    /// (kuna) strip the glibc -fstack-protector canary epilogue (C++
    /// `strip_stack_guard`, opt-in default-off).  Read by
    /// [`crate::kuna_stackguard`]'s `ActionStripStackGuard`.
    pub strip_stack_guard: bool,
    /// (kuna) `option stackguard fold`: remove only the epilogue comparison
    /// and `__stack_chk_fail` block (IDA-style elision); the C printer folds
    /// the TLS base and keeps the prologue cookie init.
    pub stack_guard_fold: bool,
    /// (kuna) strip rustc's bounds / slice / divide-by-zero panic branches
    /// (kuna) Strip the MSVC `/GS` frame-cookie boilerplate (option
    /// `msvcstackguard`, default-off).  Read by
    /// [`crate::kuna_msvcstackguard`]'s `ActionStripMsvcStackGuard`.
    pub strip_msvc_stack_guard: bool,
    /// (option `securitycheck`, DIV-82 default-on).  Read by
    /// [`crate::kuna_securitycheck`]'s `ActionRemoveSecurityCheck`.
    pub strip_security_check: bool,
    /// Fold Go compiler bounds/division panic arms (option gobounds).
    pub go_bounds: bool,
    /// AArch64 integer division returns zero for a zero divisor.
    pub go_keep_divide_checks: bool,
    /// (kuna) flip negated-guard if/else branches for linearity (option
    /// `branchflip`, opt-in default-off).  Read by
    /// [`ActionBranchFlip`](crate::blockaction::ActionBranchFlip).
    pub branch_flip: bool,
    /// Attempt conversion of `whiledo` loops to `for` loops (C++
    /// `Architecture::analyze_for_loops`, default-on).  Read by
    /// `Funcdata::finalize_forloop_transform` (the BlockWhileDo for-loop reroll).
    pub analyze_for_loops: bool,
    /// Ignore NaN operations entirely, assuming `nan()` always returns false
    /// (C++ `Architecture::nan_ignore_all`, default-off).  Read by
    /// [`RuleIgnoreNan`](crate::ruleaction_7::RuleIgnoreNan); set via the
    /// `nanignore all` option and shared from the real
    /// [`crate::architecture::Architecture`] through `build_arch_handle`.
    pub nan_ignore_all: bool,
    /// Ignore NaN effects around comparisons (C++ `nan_ignore_compare`; the
    /// shipped `nanignore compare` default). Also lets a floating round trip
    /// drop its signaling-NaN quieting
    /// ([`crate::p3_dataflow::kuna_floatquiet`]); fixtures default to off.
    pub nan_ignore_compare: bool,
    /// (kuna) A NaN test is an instruction of its own (MIPS `c.un`), never part of an
    /// ordered comparison's lift, so `nanignore compare` keeps it.
    pub nan_test_explicit: bool,
    /// The data-type factory (C++ `glb->types`), shared from the real
    /// [`crate::architecture::Architecture`] through `build_arch_handle`.
    /// `ActionInferTypes` reaches `getBase`/`getTypePointer`/`down_chain` through
    /// it.  `None` for hand-built fixtures (no type factory registry).
    pub types: Option<Rc<crate::dtype::TypeFactoryImpl>>,
    /// The decoded-string manager (C++ `glb->stringManager`), shared from the
    /// real [`crate::architecture::Architecture`] through `build_arch_handle`.
    /// `Funcdata::getInternalString` (the `RuleStringStore`/`RuleStringCopy`
    /// transform) registers the assembled byte-array as an internal string here;
    /// the printer reads it back through the same shared instance on the real
    /// architecture.  `None` for hand-built fixtures (no internal strings).
    pub internal_strings:
        Option<Rc<std::cell::RefCell<crate::stringmanage::StringManagerUnicode>>>,
    /// Maximum number of entries in a single JumpTable (C++
    /// `Architecture::max_jumptable_size`), shared from the real architecture.
    /// Read by `JumpTable::recoverModel`.  `0` for hand-built fixtures.
    pub max_jumptable_size: uint4,
    /// Aliases blocked by 0=none,1=struct,2=array,3=all (C++
    /// `Architecture::alias_block_level`), shared from the real architecture.
    /// Read by `ScopeLocal::markUnaliased`.  Defaults to 2 (block structs and
    /// arrays), matching the real architecture's startup default.
    pub alias_block_level: int4,
    /// How many low bits of a recovered function pointer are forced to zero (C++
    /// `Architecture::funcptr_align`), shared from the real architecture.  Read
    /// by `JumpBasic::buildAddresses` to align recovered targets.  `0` (no
    /// alignment) for hand-built fixtures.
    pub funcptr_align: int4,
    /// (kuna) Bound a LOAD-table jumptable by a modulo/and-mask on its index when
    /// the basic model fails to bound it (C++ `Architecture::switch_modulo_bound`,
    /// flipped by `option switchmodbound`, GH-9191), shared from the real
    /// architecture.  Read by `JumpBasic::recoverModel` before
    /// `kunaTryModuloBoundTable`.  `false` (default off / upstream byte-identical).
    pub switch_modulo_bound: bool,
    /// (kuna) End a jump table no range check bounds at the next jump table
    /// its function dispatches through (`option switchextent`,
    /// `p2_lift/kuna_switchextent.rs`), shared from the real architecture.
    pub switch_extent: bool,
    /// PPC64 SysV input registers can carry extended word arguments.
    pub ppc64_switch: bool,
    /// (kuna `lazyfuncs`) The entry starts the commit installed as names only,
    /// sorted, so the run-on cut (`kuna_switchrunon`) sees the same functions
    /// with the option on.
    pub lazy_entry_starts: Rc<Vec<u64>>,
    /// (kuna) Recover a `BRANCHIND` whose destination is a select over constant
    /// addresses (`option constselectjump`, `p2_lift/kuna_constselectjump.rs`).
    pub const_select_jump: crate::kuna_constselectjump::ConstSelectMode,
    /// (kuna) Bound a LOAD-table jumptable by an out-of-band CBRANCH range guard
    /// when the basic model's guard analysis could not (C++
    /// `Architecture::switch_guard_bound`, flipped by `option switchguardbound`,
    /// angr `test_decompiling_missing_function_call`), shared from the real
    /// architecture.  Read by `JumpBasic::recoverModel` before
    /// `kuna_try_guard_bound_table`.  `false` (default off / upstream byte-identical).
    pub switch_guard_bound: bool,
    /// Match complete high-byte slices to equivalent logical shifts.
    pub highslice_guard: bool,
    /// (kuna) Recover a GCC PIC relative-offset jump table whose base register is a
    /// loop-carried MULTIEQUAL, so the path-meld collapses and the CBRANCH range
    /// guard on the load index never bounds the table (C++
    /// `Architecture::switch_shared_case`, flipped by `option switchsharedcase`,
    /// angr `test_switch_case_shared_case_nodes_b2sum_digest`), shared from the
    /// real architecture.  Read by `JumpBasic::recoverModel` before
    /// `kuna_try_loop_carried_guard_table`.  `false` (default off / upstream
    /// byte-identical).
    pub switch_shared_case: bool,
    /// (kuna) Recover an image-base-relative jump table whose bound guard is
    /// "unrolled" / duplicated across multiple predecessors of the dispatch
    /// block (the `BRANCHIND` parent has `sizeIn() > 1`) (C++
    /// `Architecture::switch_multi_pred`, flipped by `option switchmultipred`,
    /// angr `test_decompiling_abnormal_switch_case_case3`), shared from the real
    /// architecture.  Read by `JumpBasic::checkUnrolledGuard` to gate the
    /// multi-predecessor unrolled-guard walk.  `false` (default off / upstream
    /// byte-identical).
    pub switch_multi_pred: bool,
    /// (kuna) Recover the interleaved jump tables of an MSVC optimized
    /// memcpy/memmove by making the jump-table-recovery partial clone's
    /// `collect_edges` SKIP a recovered sibling table's case-target edge whose
    /// op was not decoded into this partial's `visited` (C++
    /// `Architecture::unrolled_guard`, flipped by `option unrolledguard`, angr
    /// `test_decompiling_optimized_memcpy`), shared from the real architecture.
    /// Read by `FlowInfo::collectEdges`.  `false` (default off / upstream
    /// byte-identical).
    pub unrolled_guard: bool,
    /// (kuna) Share ONE jump-table partial sub-decompilation across every table
    /// recovered in a single `FlowInfo::recoverJumpTables` batch instead of
    /// re-cloning and re-analysing the function per table (C++
    /// `Funcdata::stageJumpTable`'s `if (!partial.isJumptableRecoveryOn())`
    /// guard), flipped by `option jtsharepartial`, shared from the real
    /// architecture.  Read by `Funcdata::stage_jump_table`.
    pub jumptable_share_partial: bool,
    /// (kuna `deadcascade`) After this many passes of one run of a rule pool
    /// (`None` = never), dead-op removal also removes the dead chain behind the
    /// removed op; shared from the real architecture. Read by `ActionPool`.
    pub dead_cascade: Option<u32>,
    /// (kuna `rulecache`) Keep the declines of a long rule-pool run's
    /// subvariable traces; shared from the real architecture. Read by
    /// `Funcdata::start_rule_pass`.
    pub rulecache: bool,
    /// The program load image (C++ `Architecture::loader`), shared from the
    /// engine through `build_arch_handle`.  Read by jump-table emulation
    /// (`EmulateFunction::executeLoad` -> `get_load_image_value`) to fetch the
    /// read-only switch table.  `None` for hand-built fixtures (no loader).
    pub loader: Option<Rc<std::cell::RefCell<Box<dyn kuna_sleigh::loadimage::LoadImage>>>>,
    /// Treat read-only values as constants (C++ `Architecture::readonlypropagate`,
    /// flipped by `option readonly`), carried into the per-function `glb` so
    /// `ActionVarnodeProps::apply` reaches `glb->readonlypropagate` to gate
    /// [`Funcdata::fillin_read_only`](crate::funcdata::Funcdata::fillin_read_only).
    /// `false` by default (C++ `Architecture::resetDefaults`).
    pub readonlypropagate: bool,
    /// (kuna `dynrelocs`) `[start, stop]` (inclusive) offsets whose read-only
    /// contents are foldable even with [`Self::readonlypropagate`] off: the
    /// dynamic-relocation slots the loader filled in that `PT_GNU_RELRO` freezes.
    /// The value is the linker's, the memory is `mprotect`ed read-only before
    /// `main`, and folding it is what turns a call through a GOT slot back into a
    /// named call — but `option readonly` is a program-wide switch, so these
    /// ranges carry the exception. Sorted ascending, disjoint, and EMPTY for
    /// every hand-built fixture and every XML `<binaryimage>` load, which is why
    /// the datatest parity oracle cannot see this field.
    pub dynreloc_const: Rc<Vec<(u64, u64)>>,
    /// (kuna `litpoolconst`, `ptrfromuse`) `[start, stop]` (inclusive) offsets of
    /// the image's executable, non-writable, file-backed regions — the
    /// instruction stream, and so the literal pools embedded in it. A read
    /// entirely inside one is foldable with [`Self::readonlypropagate`] off.
    /// Sorted ascending, disjoint, and EMPTY for every hand-built fixture and every
    /// XML `<binaryimage>` load, which is why the datatest parity oracle cannot see
    /// this field.
    pub litpool_const: Rc<Vec<(u64, u64)>>,
    /// (kuna) Which entries a call reaches, read once per image by
    /// [`crate::kuna_framealign`]; shared from the real architecture.
    pub kuna_call_entries: Rc<std::cell::OnceCell<crate::kuna_framealign::CallEntries>>,
    /// (kuna) The unwind table's stack pointer inside a function; shared from
    /// [`crate::architecture::Architecture::kuna_stated_stack`].
    pub kuna_stated_stack: Option<crate::kuna_framealign::StatedStack>,
    /// (kuna) The `(address, size)` of each sized function symbol, sorted;
    /// shared from [`crate::architecture::Architecture::func_sizes`].
    pub func_sizes: Rc<Vec<(u64, u64)>>,
    /// Whether the volatile read/write userops display \e functionally (C++
    /// `VolatileReadOp`/`VolatileWriteOp` ctor `functional` flag — the `<volatile
    /// format="functional">` spec attribute).  Drives the `setHoldOutput` branch
    /// in [`Funcdata::replace_volatile`](crate::funcdata::Funcdata::replace_volatile):
    /// `getDisplay() != 0` is equivalent to `!functional` for the volatile-read op.
    /// `false` (non-functional) by default, matching the unconfigured `glb`.
    pub volatile_display_functional: bool,
    /// Data-type-splitting toggle bits (C++ `Architecture::split_datatype_config`,
    /// `option_struct`/`option_array`/`option_pointer`), carried into the
    /// per-function `glb` so [`SplitDatatype`](crate::subflow::SplitDatatype) and
    /// the `RuleSplit{Copy,Load,Store}` rules reach `glb->split_datatype_config`.
    /// Default `struct|array|pointer` (C++ `Architecture::resetDefaults`).
    pub split_datatype_config: uint4,
    /// Read-only snapshot of the global symbol table (C++ `glb->symboltab`'s
    /// global scope + property map), the wire for `localmap->queryProperties`'s
    /// walk up to the global scope.  Built at `build_arch_handle` (after every
    /// `map addr`); read by [`Funcdata::set_varnode_properties`](crate::funcdata::Funcdata::set_varnode_properties) to paint `persist`/`addrtied` on
    /// global-mapped varnodes so their stores survive `ActionDeadCode`.  `None`
    /// for hand-built fixtures (no symbol table).
    pub global_query: Option<Rc<GlobalQuery>>,
    /// (kuna, Phase 3) The ghidra-mode lazy symbol provider
    /// ([`RemoteScope`](crate::remote_provider::RemoteScope)); when installed,
    /// every global-scope read below queries through it (fetching unresolved
    /// addresses from the host) instead of the frozen `global_query`/
    /// `callee_protos` snapshots.  `None` on the standalone path, which stays
    /// byte-identical.
    pub remote_scope: Option<Rc<crate::remote_provider::RemoteScope>>,
    /// Infer pointers from likely-address constants (C++ `glb->infer_pointers`),
    /// shared from the real [`crate::architecture::Architecture`] through
    /// `build_arch_handle`.  Read by [`ActionConstantPtr`](crate::coreaction_render::ActionConstantPtr)'s `isPointer`/`checkCopy` (coreaction.cc:1056-1144) to gate
    /// the various pointer-inference arms.  Default-on (C++ `resetDefaults`); `false`
    /// for hand-built fixtures (no constant-pointer recovery exercised).
    pub infer_pointers: bool,
    /// (kuna `blobs`) The first address of each embedded image or archive,
    /// shared from the real architecture; empty for fixtures.
    pub blob_entries: Rc<std::collections::BTreeSet<u64>>,
    /// Ordered list of address spaces in which a constant pointer can be inferred
    /// (C++ `Architecture::inferPtrSpaces`, built by `cacheAddrSpaceProperties` +
    /// the cspec `<global>` push), shared from the real architecture through
    /// `build_arch_handle`.  Iterated by `ActionConstantPtr::selectInferSpace`
    /// (coreaction.cc:1020-1047).  Empty for hand-built fixtures.
    pub infer_ptr_spaces: Vec<Rc<AddrSpace>>,
    /// Source-declared callee prototypes, keyed by `(space_index, entry_offset)`
    /// (C++ the callee `Funcdata`'s lazily-built locked `FuncProto`).  Snapshotted
    /// from the global FunctionSymbols at `build_arch_handle`; read back by
    /// `ActionDefaultParams::apply` via [`Self::callee_proto_pieces`] to
    /// `fc->copy(otherfunc->getFuncProto())` (`coreaction.cc:2385`).  Empty for
    /// hand-built fixtures and undeclared callees.  Shared behind an `Rc`
    /// because `build_arch_handle` hands the same snapshot to every function of
    /// a run.
    pub callee_protos: Rc<Vec<(int4, kuna_base::types::uintb, crate::fspec::PrototypePieces)>>,
    /// Loader-proven tail transfers, flowed as a call and return; explicit
    /// per-function flow overrides take precedence.
    pub loader_transfer_sites: Rc<std::collections::BTreeSet<Address>>,
    /// MIPS GOT import entries identified by the loader, never ordinary definitions.
    pub loader_mips_imports: Rc<std::collections::BTreeSet<Address>>,
    /// The entries of an ELF image's imports (`Architecture::loader_call_imports`).
    pub loader_call_imports: Rc<std::collections::BTreeSet<Address>>,
    /// `Architecture::stated_kept_registers`.
    pub stated_kept_registers: Rc<std::collections::BTreeMap<Address, Vec<(Address, int4)>>>,
    /// `Architecture::kept_at_calls`.
    pub kept_at_calls: Rc<std::collections::BTreeMap<Address, Vec<(Address, int4)>>>,
    /// The [`Self::loader_mips_imports`] whose symbol version binds them to glibc,
    /// with the versioned symbol's name.
    pub loader_glibc_imports: Rc<std::collections::BTreeMap<Address, String>>,
    pub nullable_relocations: Rc<std::collections::BTreeMap<u64, Vec<crate::kuna_nullable_reloc::NullableRelocation>>>,
    pub nullable_literal_values: Rc<std::collections::BTreeSet<u64>>,
    /// The calling convention each declared callee was declared under, keyed the
    /// same way [`Self::callee_protos`] is.  Snapshotted at `build_arch_handle`
    /// from the architecture's declared-convention map and read back by
    /// [`Self::callee_proto_model`], so `ActionDefaultParams` seeds the locked
    /// callee pieces under the declared convention rather than `defaultfp`.
    /// Empty when no declaration named a convention.
    pub callee_proto_models:
        Vec<(int4, kuna_base::types::uintb, Rc<crate::fspec::ProtoModel>)>,
    /// (kuna) The calling convention bound to a function with no declared
    /// signature, by entry `(space index, offset)`: the analysis tier's
    /// model-only facts ([`crate::Architecture::loader_proto_models`]). The
    /// function's own decompile recovers its parameters under it, and a call
    /// to it does the same at the call site.
    pub bound_proto_models:
        Rc<std::collections::BTreeMap<(int4, kuna_base::types::uintb), Rc<crate::fspec::ProtoModel>>>,
    /// (kuna `entrymainproto`) The functions whose prototype states what the
    /// platform passes, by entry `(space index, offset)`
    /// ([`crate::Architecture::set_stated_entry_prototype_at`]).
    pub stated_entries: Rc<std::collections::BTreeSet<(int4, kuna_base::types::uintb)>>,
    /// (kuna `swiftcall`) The Swift registers and the throwing model, when the
    /// image binds the Swift convention ([`crate::kuna_swiftcall`]).
    pub swift_abi: Option<Rc<crate::kuna_swiftcall::SwiftAbi>>,
    /// (kuna `vftableshape`) The recovered vftables
    /// ([`crate::kuna_vftabletype`]). `None` unless one was recovered.
    pub vftables: Option<Rc<crate::kuna_vftabletype::VftableTypes>>,
    /// (kuna `swiftmetadata`) Each local Swift enum's case count by its
    /// metadata accessor's entry offset (`p2_lift/kuna_switchextent.rs`).
    pub swift_enum_cases: Rc<std::collections::BTreeMap<u64, u32>>,
    /// (kuna) The image is read under `x86delphi.cspec`
    /// ([`crate::p4_calls::kuna_delphiregister`]).
    pub delphi_register: bool,
    /// (kuna `calleereginputs`) The `__thiscall` model, the ECX storage a
    /// virtual call reads its `this` from and EAX's, when the option applies.
    pub virtual_this: Option<(Rc<crate::fspec::ProtoModel>, kuna_base::address::Address, int4, kuna_base::address::Address)>,
    /// Snapshot of the engine's tracked-register database (C++ `glb->context`'s
    /// track base, populated by `set track <reg> <val> [start end]`).  The
    /// per-function `glb` skeleton does not hold the `ContextDatabase`, so
    /// `build_arch_handle` clones the part-map here; [`ActionConstbase`](crate::coreaction_early::ActionConstbase) queries it for the entry address to emit
    /// the `COPY #val -> reg` ops (`coreaction.cc:707`).  Empty for hand-built
    /// fixtures and when no register is tracked.
    pub tracked_sets: kuna_base::partmap::PartMap<Address, kuna_sleigh::globalcontext::TrackedSet>,
    /// (kuna) The values of [`Self::tracked_sets`] a caller stated for the entry of the
    /// function this handle was built for ([`crate::kuna_entryregister`]).
    pub entry_registers: kuna_sleigh::globalcontext::TrackedSet,
}

impl ArchContext {
    /// Construct a context from an owned [`AddrSpaceManager`].
    ///
    /// Used by hand-built test fixtures; the real path shares the engine's
    /// manager through [`Self::new_shared`].
    pub fn new(manage: AddrSpaceManager) -> ArchContext {
        ArchContext::new_shared(Rc::new(manage))
    }

    /// Construct the skeleton sharing the engine's single [`AddrSpaceManager`]
    /// (LOSS-132 keystone).  The `Rc` is the one the SLEIGH translator
    /// populated (with fspec/iop/join inserted by `Architecture::restoreFromSpec`),
    /// so the lifted varnodes and the analysis passes see the same spaces.
    pub fn new_shared(manage: Rc<AddrSpaceManager>) -> ArchContext {
        // C++ default: getMinimumLanedRegisterSize() returns the configured
        // minimum; the upstream default when unset is 4.
        ArchContext {
            call_mechanisms: Rc::default(),
            call_mechanism_effects: false,
            kernlog_literals: Rc::default(),
            call_mechanism_reload_only: false,
            manage,
            min_laned_register_size: 4,
            x87_empty_storage: None,
            lanerecords: Vec::new(),
            split_records: Vec::new(),
            lane_userops: Vec::new(),
            opbehaviors: Vec::new(),
            floatformats: Vec::new(),
            callee_proto_models: Vec::new(),
            bound_proto_models: Rc::default(),
            stated_entries: Rc::default(),
            swift_abi: None,
            vftables: None,
            swift_enum_cases: Rc::default(),
            delphi_register: false,
            virtual_this: None,
            defaultfp: None,
            evalfp_current: None,
            default_return_addr: None,
            fast_call_fp: None,
            indirect_return_addr: None,
            // C++ Architecture default: trim_recurse_max = 5 (resetDefaults).
            trim_recurse_max: 5,
            // C++ Architecture default: max_implied_ref = 2 (resetDefaults).
            max_implied_ref: 2,
            // C++ Architecture default: max_term_duplication = 2 (resetDefaults).
            max_term_duplication: 2,
            return_single: false,
            retsysreg_userops: Vec::new(),
            retsysreg_cop_userops: Vec::new(),
            context_restore_userops: Vec::new(),
            context_save_userops: Vec::new(),
            context_load_userops: Vec::new(),
            context_store_userops: Vec::new(),
            exception_return_userops: Vec::new(),
            stack_addr_arg_trial: false,
            callee_filled_arg: true,
            tasking_c: false,
            copied_const: true,
            import_tested_arg: false,
            frame_record_kept: false,
            frameless_home: false, // framelesshome
            // (kuna) `option bejoin`; the real value is copied from the engine
            // Architecture in `build_arch_handle`.
            be_join: crate::kuna_bejoin::BeJoinMode::Off,
            be_join_pass: crate::kuna_bejoinpass::BeJoinPassMode::Off,
            call_wide: false,
            // (kuna) `option rustabi` default-off; the real value is copied from
            // the engine Architecture in `build_arch_handle`.
            rust_abi: 0,
            source_lang: Default::default(),
            // (kuna) `option fatstr` default auto; the real value is copied
            // from the engine Architecture in `build_arch_handle`.
            fat_str: 1,
            // (kuna) `option gomorestack` default auto; the real value is
            // copied from the engine Architecture in `build_arch_handle`.
            go_morestack: 1,
            rust_probestack: crate::kuna_rustprobestack::RustProbestackMode::Off,
            x86_dynamic_elf: false,
            chkstk_darwin: false,
            stack_abi_align: 0,
            stack_frame_register: "",
            stack_entry_push: 0,
            type_vote: false,
            tail_merge: false,
            tail_merge_split: false,
            // (kuna) `option gobool` default auto; copied the same way.
            go_bool: 1,
            // (kuna) `option gowritebarrier` default auto; the real value is
            // copied from the engine Architecture in `build_arch_handle`.
            go_write_barrier: 1,
            // (kuna) `option gonewtype` default on; copied the same way.
            go_new_type: true,
            swift_metadata_results: false,
            ptrauth_trap_userop: None,
            arm64e: false,
            // (kuna) angr-style default naming is default-on (Architecture::reset).
            name_style_angr: true,
            // (kuna, Phase 3) ghidra-mode-only; never set on the standalone path.
            name_style_ghidra: false,
            // (kuna) default-off opt-in; the real value is copied from the engine
            // Architecture in `build_arch_handle` (`option dedupvardecls`).
            dedup_var_decls: false,
            // (kuna) DIV-2 default-on (GH-558): resetDefaults sets present_lessequal=true.
            present_lessequal: true,
            // (kuna) the real arch overwrites each of these in `build_arch_handle`;
            // hand-built fixtures (no `build_arch_handle`) get `false`, so a rule
            // registered `enabled=false` is inert there — matching the gate-off
            // unit tests.
            global_array_anchor: false,
            opaque_predicate: crate::kuna_opaquepredicate::OpaquePredicateMode::Off,
            deobfuscate_mba: false,
            byte_store_width: false,
            bool_branch_keep: false,
            bool_ret: false,
            flag_hoist: false,
            bool_ret_tree: false,
            tail_join: false,
            ret_branch: false,
            ret_split_global: false,     // retsplitglobal (the ArchSeam carries the real default)
            ret_split_limit: None,       // retsplitlimit (the ArchSeam carries the real default)
            simd_shuffle_userops: Vec::new(),
            x87_float_to_int_userops: Vec::new(),
            hexagon_float_userops: Vec::new(),
            x87_integer_userops: Vec::new(),
            float_rounding_userops: Vec::new(),
            sve_cntb_userop: None,
            sve_dup_s_userop: None,
            return_branch: false,        // returnbranch
            recover_array_stride: false, // GH-8724 arraystride
            memset_recover: false,       // GH-9230/1537 memsetrecover
            rodata_string: false,        // (kuna) rodatastring
            heap_rodata_string: true,    // (kuna) heaprodatastring; default on after sweep evidence
            ptrdepthcap: false,          // (kuna) option ptrdepthcap
            ptr_ptr: false,              // (kuna) option ptrptr
            frame_pointee: false,        // (kuna) option framepointee
            call_target_type: false,     // (kuna) option calltargettype
            call_target_c: false,        // (kuna) option calltargettype, C output
            signedness: crate::kuna_typeround::SignPolicy::Upstream, // (kuna) option signedness
            signedness_floor: 4,         // (kuna) option signedness
            call_ret_void_c: false,      // (kuna) option callrettype, C output
            float_globals: None,         // (kuna) option floatglobals
            float_globals_pending: false,
            float_globals_wanted: std::cell::Cell::new(false),
            struct_synth: crate::p5_types::kuna_structsynth::StructSynthMode::Locals, // (kuna) option structsynth, default `locals`; the real value is copied from the engine Architecture in `build_arch_handle`
            struct_synth_shard: None,
            struct_merge: crate::p5_types::kuna_structmerge::StructMergeMode::Off, // (kuna) option structmerge, default `off`; the real value is copied from the engine Architecture in `build_arch_handle`
            struct_headless: crate::p5_types::kuna_structheadless::StructHeadlessMode::Off, // (kuna) option structheadless, default `any`; the real value is copied from the engine Architecture in `build_arch_handle`
            field_type: false, // (kuna) option fieldtype, copied from Architecture
            bool_byte: true, // (kuna) option boolbyte (default on)
            unknown_byte_is_char: false, // (kuna) realtypes + C output
            unknown_is_integer: false, // (kuna) realtypes, or not C output
            int_promotion: true,         // (kuna) LangCaps::integer_promotion (C)
            char_byte: true, // (kuna) option charbyte
            cast_arith: false, // (kuna) option castarith
            cast_index: false, // (kuna) option castindex
            ptr_from_use: crate::p5_types::kuna_ptrfromuse::PtrFromUseMode::Void, // (kuna) option ptrfromuse (default void)
            char_ptr: false, // (kuna) option charptr (default off)
            android_jni: false,
            android_calls: Rc::default(),
            analysis_valuewitness: true, // (kuna) option valuewitness
            elem_ptr: false, // (kuna) option elemptr, copied from Architecture
            elem_ptr_ranges: std::rc::Rc::new(Vec::new()), // (kuna) elemptr
            section_table: false, // (kuna) ptrfromuse
            libctypes: false, // (kuna) option libctypes, copied from Architecture
            sdk_types: false, // (kuna) wintypes, copied from Architecture
            sdk_api: None,
            recover_lowered_switch: false, // loweredswitch
            nul_terminator: false,
            // endptrbound only re-expresses an address the walk already compares
            // against, so the fixture seam carries the real default.
            end_ptr_bound: true,
            // castobject only re-types a slot whose readers agree, so the fixture
            // seam carries the shipped default.
            cast_object: true,
            msvc_byval_decls: Rc::new(Default::default()),
            msvc_builders: Rc::new(Default::default()),
            // argclobber only drops a trailing argument the callee's own
            // recovered prototype says it never reads, and declines outright
            // when there is no callee to ask, so the fixture seam carries the
            // shipped default.
            arg_clobber: true, // (kuna) option argclobber (default on)
            arm_float_args: false, // (kuna) option armfloatargs (default off)
            arm_float_return: false, // (kuna) option armfloatreturn (default off)
            arm_base_model: None,
            arm_helper_model: None,
            float_arg_registers: None,
            soft_float_model: None,
            soft_float_declarations: None,
            vfp_variadic: false,
            variadic_declarations: std::cell::OnceCell::new(),
            caller_extends_returns_from: i32::MAX,
            vararg_floats: Default::default(),
            narrow_ext: crate::kuna_narrowext::Rules::default(),
            pass_through: true, // (kuna) option passthrough (default on)
            vcall_this: true, // (kuna) option vcallthis (default on)
            pass_through_imports: false, // (kuna) option passthrough `bodies` (default), not `on`
            mixed_tail_ret: false, // (kuna) option mixedtailret (default off)
            pair_leftover: true,
            cache_return: true, // (kuna) option cachereturn (default on)
            readonly_calls: Some(crate::p3_dataflow::heritage::READONLY_CROSS_PRODUCT),
            persist_calls: Some(crate::p3_dataflow::heritage::PERSIST_CROSS_PRODUCT),
            kuna_custom_reg_callers: Rc::default(),
            kuna_custom_reg_models: Rc::default(),
            narrow_args: true,
            narrow_locals: true,
            narrow_ret: true,
            narrow_signed: false,
            flag_width: true,
            vararg_shared_float: false,  // varargsharedfloat (default-off)
            call_overlap: crate::kuna_calloverlap::LEVEL_AUTO, // calloverlap (default auto)
            spill_arg_trial: 0,          // spillargtrial (0 = upstream: every STORE rejects)
            index_alias_guard: 2,        // indexaliasguard (global; Architecture::reset_defaults sets the shipped default)
            call_array_extent: false,
            stack_struct: false,
            array_extent: 0,             // arrayextent (Architecture::reset_defaults sets the shipped default)
            counted_walk: false,         // countedwalk (Architecture::reset_defaults sets the shipped default)
            array_size: 0,               // arraysize (Architecture::reset_defaults sets the shipped default)
            stack_alias_deadstore: false,
            private_registers: false,
            code_calls: false,
            lane_join_width: crate::p4_calls::kuna_laneglue::GENERAL_WIDTH,
            stack_views: false, // stackviews (opt-in)
            stack_alloc: false, // stackalloc (opt-in)
            stack_alloc_scopes: false,
            stack_alloc_stacked_varargs: false,
            libc_names: false, // libcnames; set from the Architecture
            devectorize_reduction: false, // devectorize (opt-in default-off)
            strlen_scan: false, // strlenscan (live value copied from the Architecture)
            div_steps: 0, // divsteps (live value copied from the Architecture)
            stdio_macro: false, // stdiomacro (live value copied from the Architecture)
            rep_string: false, // repstring (live value copied from the Architecture)
            rep_string_frame: false, // repstring frame (live value copied from the Architecture)
            string_calls: false, // stringcalls (live value copied from the Architecture)
            string_calls_exact: false,
            region_structure: false,     // regionstructure (opt-in default-off)
            guard_arm: crate::p8_structure::kuna_ifnoexit::GuardArmMode::Off, // guardarm
            loop_continue: true,
            loop_continue_record: false, // loopcontinue auto
            loop_continue_heads: false, // loopcontinue auto
            do_while_continue: true,
            goto_next: false,
            post_increment: false,
            loop_cond_hoist: crate::p8_structure::kuna_loopcond::LoopCondHoist::Off, // loopcondhoist
            region_loop_refine: false,   // regionlooprefine (opt-in default-off)
            region_edge_order: false,    // regionedgeorder (opt-in default-off)
            region_false_clause: false,   // regionfalseclause (opt-in default-off)
            outline_spec: String::new(), // outline (opt-in default-off; empty = off)
            remove_cleanup_code: true,   // cleanupcode (DIV-81 default-on; inert on a non-Rust binary)
            vararg_save: true, // varargsave (default-on; x86-64 System V and AAPCS64)
            vararg_save_aapcs64: false, // set from the language in `build_arch_handle`
            kuna_stdarg_clash: None,
            win64_home_slots: false,
            kuna_locked_call_audit: false,
            linux_syscall: false,        // linuxsyscall (the mode resolves against the Linux-ELF fact in build_arch_handle)
            msvc_str_append: false,      // msvcstrappend (opt-in default-off)
            x64_syscall: crate::p2_lift::kuna_x64syscall::X64SyscallMode::Off, // x64syscall (Architecture::reset_defaults sets the shipped default: on)
            x64_syscall_memory_target: false,
            x64_float_lane: false,
            x86_32_slots: false,
            zext_word_writes: false,
            stack_args_from_registers: false,
            x64_syscall_userops: Vec::new(),
            slot_barrier: crate::p3_dataflow::kuna_slotbarrier::SlotBarrierMode::Off,
            slot_barrier_userops: Vec::new(),
            octeon_effects: crate::kuna_octeoneffects::OcteonEffectsMode::Off,
            octeon_ehb: None,
            octeon_memory_userops: Vec::new(),
            carmel_entry_word: false,
            carmel_mask_userops: Vec::new(),
            carmel_call_guards: Default::default(),
            segment_ops: Vec::new(),
            syscall_regs: false,
            horizon_svc: None,
            syscall_regs_family: None,
            syscall_regs_userops: Vec::new(),
            peb_names: false,
            switch_selector_guard: false, // switchselector (opt-in default-off)
            lowered_switch_linear: false, // loweredswitch linear|all
            lowered_switch_tree: false, // loweredswitch tree|all
            lowered_switch_compiled: false, // loweredswitch auto
            cond_fold: 0,                // condfold (opt-in default-off; 0 = off)
            cond_fold_chain: crate::p8_structure::kuna_fatalchain::ChainFold::Off, // condfold noreturn|auto
            cond_stmts: -1,              // condstmts (-1 = off)
            cond_stmts_nest: false,      // condstmts nest
            goto_reduce: crate::p8_structure::kuna_gotoreduce::GotoReduceMode::Off, // gotoreduce
            flatten_ifelse: false,  // ifelseflatten (opt-in default-off)
            revert_cross_jumps: false,   // crossjumprevert (opt-in default-off)
            dedup_ite_tail: false,        // dedupitetail (opt-in default-off)
            latch_join: false,            // dedupitetail latch
            latch_thread: false,          // dedupitetail thread
            latch_thread_inner: false,    // dedupitetail threadall
            test_sink: false,             // testsink
            thread_guard: false,          // threadguard
            nested_exit: false,           // nestedexit
            volatile_shape: false,        // volatileshape
            head_sink: false,             // headsink
            test_join: false,             // testjoin
            test_join_entry: false,       // testjoin entry
            test_step: false,             // testsink step
            iteregion: false,             // iteregion (opt-in default-off, runtime-choice)
            iteregion_record: false,      // iteregion auto
            null_else: false,             // nullelse
            iteexpr: false,               // iteexpr (computed-arm ?: extension)
            iteboolean: false,            // iteboolean (0/1 select -> boolean assignment)
            store_sink: false,            // storesink
            param_copy_hoist: false,      // paramcopyhoist (parameter copy-shadow -> entry block)
            returndup_triangle: false,    // rettriangle (one-block-if join, copied from the Architecture)
            exit_join: crate::p8_structure::kuna_exitjoin::ExitJoin::Off, // exitjoin (copied from the Architecture)
            exit_thread: false, // exitthread (copied from the Architecture)
            tail_form: None,              // tailform (copied from the Architecture)
            ret_shape: crate::p8_structure::kuna_retshape::RetShapePolicy::off(), // returndup auto (copied from the Architecture)
            duplicate_shared_returns: false, // returndup (opt-in default-off)
            duplicate_call_returns: false, // returndup calls
            returndup_record: false, // returndup auto
            early_return: false, // earlyreturn (opt-in default-off)
            switch_return: false, // switchreturn (opt-in default-off)
            recover_loop_break: false,   // loopbreak_recovery (opt-in default-off)
            fold_call_returns: false, // foldcallret (Architecture::reset_defaults sets the shipped default: on)
            mark_indirect_only: false, // indirectonly (opt-in default-off)
            type_merge: crate::kuna_typemerge::TypeMerge::Evident, // typemerge (default evident)
            strip_stack_guard: false,    // stackguard (opt-in default-off)
            stack_guard_fold: false,     // stackguard fold (IDA-style epilogue elision)
            strip_msvc_stack_guard: true, // msvcstackguard (the live gate rides build_arch_handle)
            go_bounds: true,
            go_keep_divide_checks: false,
            strip_security_check: false, // securitycheck (fixture default-off; the live gate rides build_arch_handle)
            branch_flip: false,          // branchflip (opt-in default-off)
            // C++ Architecture default: analyze_for_loops = true (architecture.cc).
            analyze_for_loops: true,
            // C++ Architecture default: nan_ignore_all = false (architecture.cc:1453);
            // only `nanignore all` flips it. nan_ignore_compare drives the rule's
            // enabled state at registration, not this flag.
            nan_ignore_all: false,
            nan_ignore_compare: false,
            nan_test_explicit: false,
            types: None,
            internal_strings: None,
            max_jumptable_size: 0,
            alias_block_level: 2, // Architecture default: block structs and arrays
            funcptr_align: 0,
            switch_modulo_bound: false, // (kuna) GH-9191 default off (upstream byte-identical)
            switch_extent: false, // (kuna) option switchextent; the real architecture carries the shipped default
            ppc64_switch: false,
            lazy_entry_starts: Rc::default(),
            const_select_jump: crate::kuna_constselectjump::ConstSelectMode::Off, // (kuna) constant-select indirect branch; reset_defaults sets the shipped default
            highslice_guard: false,
            switch_guard_bound: false, // (kuna) angr opt-in default off (upstream byte-identical)
            switch_shared_case: false, // (kuna) angr opt-in default off (upstream byte-identical)
            switch_multi_pred: false, // (kuna) angr opt-in default off (upstream byte-identical)
            unrolled_guard: false, // (kuna) angr opt-in default off (upstream byte-identical)
            jumptable_share_partial: true, // (kuna) DIV: upstream stageJumpTable shape
            dead_cascade: Some(crate::p3_dataflow::kuna_deadcascade::DEFAULT_PASSES),
            rulecache: true,
            loader: None,
            // C++ Architecture default: readonlypropagate = false (resetDefaults);
            // `option readonly` flips it before the per-function build_arch_handle.
            readonlypropagate: false,
            // (kuna) No dynamic-relocation const slots until a real ELF load
            // installs them (see `Architecture::dynreloc_const`).
            dynreloc_const: Rc::new(Vec::new()),
            // (kuna) No executable read-only ranges until a real object load
            // installs them (see `Architecture::litpool_const`).
            litpool_const: Rc::new(Vec::new()),
            kuna_call_entries: Rc::default(),
            kuna_stated_stack: None,
            func_sizes: Rc::default(),
            // Default volatile ops are non-functional (`getDisplay() != 0`), so the
            // volatile-read op's output is held; matches the unconfigured glb.
            volatile_display_functional: false,
            // C++ Architecture default: struct|array|pointer (resetDefaults).
            split_datatype_config: crate::options::split_datatype::OPTION_STRUCT
                | crate::options::split_datatype::OPTION_ARRAY
                | crate::options::split_datatype::OPTION_POINTER,
            global_query: None,
            remote_scope: None,
            // C++ Architecture default: infer_pointers = true (resetDefaults);
            // a hand-built fixture never exercises constant-pointer recovery, but
            // the real lift+analyze path overwrites this from the real arch.
            infer_pointers: false,
            blob_entries: Rc::default(),
            // No inferable spaces until cacheAddrSpaceProperties runs on the real
            // arch and build_arch_handle shares the result.
            infer_ptr_spaces: Vec::new(),
            // No declared callee prototypes until build_arch_handle snapshots them.
            callee_protos: Rc::new(Vec::new()),
            loader_transfer_sites: Rc::default(),
            loader_mips_imports: Rc::default(),
            loader_call_imports: Rc::default(),
            stated_kept_registers: Rc::default(),
            kept_at_calls: Rc::default(),
            loader_glibc_imports: Rc::default(),
            nullable_relocations: Rc::default(),
            nullable_literal_values: Rc::default(),
            // No tracked registers until build_arch_handle snapshots the context DB.
            tracked_sets: kuna_base::partmap::PartMap::default(),
            entry_registers: Vec::new(),
        }
    }

    /// (kuna, Phase 3) The active fallback naming vocabulary (see
    /// [`KunaNameStyle`](crate::database::KunaNameStyle)): `Ghidra` wins over
    /// `Angr` wins over the upstream `Func` default.
    pub fn kuna_name_style(&self) -> crate::database::KunaNameStyle {
        if self.name_style_ghidra {
            crate::database::KunaNameStyle::Ghidra
        } else if self.name_style_angr {
            crate::database::KunaNameStyle::Angr
        } else {
            crate::database::KunaNameStyle::Func
        }
    }

    /// Tracked-register values valid at `addr` (C++ `glb->context->getTrackedSet`).
    /// Reads the [`tracked_sets`](Self::tracked_sets) snapshot taken at
    /// `build_arch_handle`.
    pub fn get_tracked_set(&self, addr: &Address) -> &kuna_sleigh::globalcontext::TrackedSet {
        self.tracked_sets.get_value(addr)
    }

    /// Read exactly the `sz` bytes a jump-table LOAD needs. Unlike C++
    /// `EmulatePcodeOp::getLoadImageValue` (`emulateutil.cc:30`), do not
    /// require a full `uintb` before a hole or the end of a data space.
    pub fn get_load_image_value(&self, addr: &Address, sz: int4) -> KunaResult<u64> {
        self.loader
            .as_ref()
            .ok_or_else(|| KunaError::lowlevel("getLoadImageValue: no load image shared"))?
            .borrow_mut()
            .load_value(addr, sz)
    }

    /// Can a jump lead to `addr`? As for C++ `JumpBasic::sanityCheck`, only
    /// the first byte must be mapped, and zero-filled memory counts: code can
    /// be copied there. The decoder checks the rest of the instruction. This
    /// states nothing about the value there; read that with
    /// [`Self::get_load_image_value`].
    pub(crate) fn is_mapped_target(&self, addr: &Address) -> bool {
        self.loader.as_ref().is_some_and(|loader| {
            let mut loader = loader.borrow_mut();
            loader.mapped_bytes(addr, 1)
                .unwrap_or_else(|| loader.load_fill(&mut [0], addr).is_ok())
        })
    }

    /// Borrow the data-type factory (C++ `glb->types`), if shared.
    /// Whether read-only values are treated as constants (C++
    /// `glb->readonlypropagate`).  Gates `ActionVarnodeProps`'s call into
    /// `Funcdata::fillinReadOnly`.
    pub fn readonly_propagate(&self) -> bool {
        self.readonlypropagate
    }

    /// (kuna `dynrelocs`) Whether `offset` lies in a dynamic-relocation slot that
    /// `PT_GNU_RELRO` freezes, so a read-only varnode there may be folded to its
    /// relocated value even with global read-only propagation off. Binary search
    /// over the sorted, disjoint [`Self::dynreloc_const`]; a plain `false` when
    /// that list is empty, which is every non-ELF path.
    pub fn dynreloc_const_contains(&self, offset: u64) -> bool {
        let r = &self.dynreloc_const;
        match r.binary_search_by(|(lo, _)| lo.cmp(&offset)) {
            Ok(_) => true,
            Err(0) => false,
            Err(i) => offset <= r[i - 1].1,
        }
    }

    /// (kuna `litpoolconst`) Whether the `size`-byte read at `offset` lies
    /// entirely inside the image's executable read-only memory, so a read-only
    /// varnode there may be folded to the constant it holds even with global
    /// read-only propagation off. A plain `false` when the range list is empty,
    /// which is every non-object path.
    pub fn litpool_const_contains(&self, offset: u64, size: u32) -> bool {
        crate::kuna_litpoolconst::contains(&self.litpool_const, offset, size)
    }

    /// Whether the volatile-read op's output must be held (C++
    /// `vr_op->getDisplay() != 0`).  For the default (non-functional) volatile
    /// read this is `true`, so `replaceVolatile` calls `setHoldOutput`.
    pub fn volatile_read_holds_output(&self) -> bool {
        !self.volatile_display_functional
    }

    /// Read `sz` bytes out of the program load image at `addr` into `buf`,
    /// mirroring C++ `glb->loader->loadFill(bytes, sz, addr)`.  Returns an error
    /// (the C++ `DataUnavailError` analogue) when no loader is shared or the
    /// region is unavailable.  Used by [`Funcdata::fillin_read_only`](crate::funcdata::Funcdata::fillin_read_only) to fetch a read-only Varnode's value.
    pub fn loader_fill(&self, buf: &mut [u8], addr: &Address) -> KunaResult<()> {
        let loader = self
            .loader
            .as_ref()
            .ok_or_else(|| KunaError::lowlevel("loadFill: no load image shared"))?;
        loader.borrow_mut().load_fill(buf, addr)
    }

    pub fn types(&self) -> Option<&dyn crate::dtype::TypeFactory> {
        self.types.as_deref().map(|t| t as &dyn crate::dtype::TypeFactory)
    }

    /// Get the floating-point format for the given size in bytes, or `None` if
    /// the processor has no format of that size (C++
    /// `glb->translate->getFloatFormat`).  Reads the [`floatformats`](Self::floatformats)
    /// table shared in `build_arch_handle`.
    pub fn get_float_format(&self, size: int4) -> Option<&kuna_num::float::FloatFormat> {
        self.floatformats.iter().find(|fmt| fmt.get_size() == size)
    }

    /// Borrow the concrete data-type factory (for the `TypeFactoryImpl`-only
    /// builders, e.g. `down_chain`, the type-propagation engine needs).
    pub fn types_impl(&self) -> Option<&crate::dtype::TypeFactoryImpl> {
        self.types.as_deref()
    }

    /// Clone the shared data-type factory `Rc` (so a caller can hold a type
    /// factory handle across a `&mut Funcdata`/`&mut ScopeLocal` borrow that
    /// would otherwise alias the `&self` arch read).
    pub fn types_rc(&self) -> Option<Rc<crate::dtype::TypeFactoryImpl>> {
        self.types.clone()
    }

    /// The default prototype model (C++ `glb->defaultfp`), or `None`.
    pub fn default_fp(&self) -> Option<&Rc<crate::fspec::ProtoModel>> {
        self.defaultfp.as_ref()
    }

    /// The source-declared prototype pieces for the callee whose entry is `addr`
    /// (C++ the callee `Funcdata`'s locked `FuncProto`), or `None` if that callee
    /// had no `parse line extern` declaration.  Read by `ActionDefaultParams::apply`
    /// to copy the locked callee prototype into the call site.  Matched by
    /// `(space_index, offset)` — the ArchContext carries no `Rc<AddrSpace>` identities for
    /// the global scope, only the snapshotted indices.
    /// The prototype MODEL a locked callee signature was declared under — the
    /// model `ActionDefaultParams` seeds the locked pieces under instead of
    /// `defaultfp`.  Two sources: ghidra-mode's host `<prototype model=…>`
    /// (Phase 3), and a standalone declaration that named a calling convention
    /// (`--assert 'prototype f void * __stdcall f(...)'`).  `None` when the
    /// declaration named none, which keeps the default-model seed.
    pub fn callee_proto_model(
        &self,
        addr: &Address,
    ) -> Option<std::rc::Rc<crate::fspec::ProtoModel>> {
        if let Some(remote) = &self.remote_scope {
            return remote.callee_model_at(addr);
        }
        let space_index = addr.get_space()?.get_index();
        let offset = addr.get_offset();
        self.callee_proto_models
            .iter()
            .find(|(sp, off, _)| *sp == space_index && *off == offset)
            .map(|(_, _, m)| std::rc::Rc::clone(m))
            .or_else(|| self.bound_proto_model(addr))
    }

    /// The model-only binding of the function at `addr` (see
    /// [`Self::bound_proto_models`]).
    pub fn bound_proto_model(&self, addr: &Address) -> Option<std::rc::Rc<crate::fspec::ProtoModel>> {
        let key = (addr.get_space()?.get_index(), addr.get_offset());
        self.bound_proto_models.get(&key).cloned()
    }

    /// Is the prototype parked on the callee at `addr` what the platform passes
    /// it ([`Self::stated_entries`])?
    pub fn is_stated_entry(&self, addr: &Address) -> bool {
        !self.stated_entries.is_empty()
            && addr.get_space().is_some_and(|s| self.stated_entries.contains(&(s.get_index(), addr.get_offset())))
    }

    /// (kuna `wintypes`) The table name and parameter count of the library
    /// declaration parked on the callee at `addr`, without copying it.
    pub fn callee_library_declaration(&self, addr: &Address) -> Option<(&str, usize)> {
        if self.remote_scope.is_some() {
            return None;
        }
        let space_index = addr.get_space()?.get_index();
        let offset = addr.get_offset();
        self.callee_protos
            .iter()
            .find(|(si, off, _)| *si == space_index && *off == offset)
            .map(|(_, _, pieces)| pieces)
            .filter(|pieces| pieces.kuna_library_table && !pieces.name.is_empty())
            .map(|pieces| (pieces.name.as_str(), pieces.intypes.len()))
    }

    /// (kuna `libcnames`) The library names the prototype parked on the
    /// callee at `addr` carries, without copying the prototype.
    pub fn callee_library_names(&self, addr: &Address) -> Option<&'static crate::kuna_libcnames::LibraryNames> {
        if self.remote_scope.is_some() {
            return None;
        }
        let space_index = addr.get_space()?.get_index();
        let offset = addr.get_offset();
        self.callee_protos
            .iter()
            .find(|(si, off, _)| *si == space_index && *off == offset)
            .and_then(|(_, _, pieces)| pieces.kuna_library_names)
    }

    pub fn callee_proto_pieces(&self, addr: &Address) -> Option<crate::fspec::PrototypePieces> {
        if let Some(remote) = &self.remote_scope {
            // (kuna, Phase 3) ghidra-mode: the locked callee signatures decoded
            // from getMappedSymbols answers (query-through).
            return remote.callee_pieces_at(addr);
        }
        let space_index = addr.get_space()?.get_index();
        let offset = addr.get_offset();
        self.callee_protos
            .iter()
            .find(|(si, off, _)| *si == space_index && *off == offset)
            .map(|(_, _, pieces)| pieces.clone())
    }

    /// The current-evaluation model (C++ `glb->evalfp_current`), falling back to
    /// `defaultfp` when unset.
    pub fn eval_fp_current(&self) -> Option<&Rc<crate::fspec::ProtoModel>> {
        self.evalfp_current.as_ref().or(self.defaultfp.as_ref())
    }

    /// The called-function evaluation model (C++ `glb->evalfp_called`), falling
    /// back to `defaultfp` when unset (`ActionStackPtrFlow::analyzeExtraPop` reads
    /// `evalfp_called ?: defaultfp`).  The merged arch-handle carries no distinct
    /// `evalfp_called` field; absent that it is the same as `defaultfp`, which is
    /// the C++ fallback the `?:` would take anyway.
    pub fn eval_fp_called(&self) -> Option<&Rc<crate::fspec::ProtoModel>> {
        self.defaultfp.as_ref()
    }

    /// Resolve an op-code to its emulation [`OpBehavior`](kuna_num::opbehavior::OpBehavior),
    /// or `None` (C++ `glb->inst[opc]->getBehavior()`).
    ///
    /// Drives `PcodeOp::collapse` (`RuleCollapseConstants`).  `None` for
    /// hand-built fixtures (empty table) or op-codes with no registered behavior.
    pub fn op_behavior(
        &self,
        opc: kuna_num::opcodes::OpCode,
    ) -> Option<&Rc<dyn kuna_num::opbehavior::OpBehavior>> {
        self.opbehaviors.get(opc as usize).and_then(|o| o.as_ref())
    }

    /// Borrow the address-space manager (C++ `glb` viewed as an
    /// `AddrSpaceManager`).
    pub fn manage(&self) -> &AddrSpaceManager {
        &self.manage
    }

    /// Query the global symbol table for the Varnode boolean properties of a
    /// storage range (C++ `localmap->queryProperties`'s reach into the global
    /// scope, `database.cc:1268-1286`).  Returns `0` when no global symbol table
    /// is shared (hand-built fixtures) or the range carries no global property.
    ///
    /// This is the global-scope half of `Funcdata::setVarnodeProperties`: a
    /// global-mapped Varnode picks up `mapped | addrtied | persist` (and any
    /// `readonly`/`volatile` on the range) here, so `ActionDeadCode` keeps its
    /// store alive.
    pub fn query_global_properties(&self, addr: &Address, size: int4, usepoint: &Address) -> uint4 {
        match self.effective_global_query(addr) {
            Some(gq) => gq.query_properties(addr, size, usepoint),
            None => 0,
        }
    }

    /// Memory-range properties without a covering symbol's inherited flags.
    pub(crate) fn query_global_range_properties(&self, addr: &Address) -> uint4 {
        self.effective_global_query(addr)
            .map_or(0, |gq| gq.get_property(addr))
    }

    /// The global-scope snapshot local-name allocation checks identifiers
    /// against. In remote mode this is the merged cache accumulated while
    /// resolving the function; standalone mode reads the frozen per-function
    /// Database snapshot.
    pub fn global_name_scope(&self) -> Option<Rc<GlobalQuery>> {
        self.remote_scope
            .as_ref()
            .map(|remote| remote.snapshot())
            .or_else(|| self.global_query.clone())
    }

    /// The global-scope read source for one address: the ghidra-mode
    /// [`RemoteScope`](crate::remote_provider::RemoteScope) (query-through +
    /// merged snapshot) when installed, else the frozen per-function
    /// [`GlobalQuery`] snapshot.  Every global read below resolves through
    /// this, so the remote seam is exactly the C++ `ScopeGhidra` overriding of
    /// the base `Scope` lookups.
    fn effective_global_query(&self, addr: &Address) -> Option<Rc<GlobalQuery>> {
        if let Some(remote) = &self.remote_scope {
            return Some(remote.query_snapshot(addr));
        }
        self.global_query.clone()
    }

    /// Resolve the global Symbol covering a storage range for the naming pass (C++
    /// `Funcdata::linkSymbol`'s reach into the global scope; see
    /// [`GlobalQuery::name_for_varnode`]).  Returns `(display_name, symbol_offset,
    /// symbol_type)`, or `None` when no global symbol table is shared (hand-built
    /// fixtures) or no global Symbol covers the range.
    pub fn name_for_global_varnode(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<(String, int4, Option<std::rc::Rc<crate::dtype::Datatype>>)> {
        self.effective_global_query(addr)
            .and_then(|gq| gq.name_for_varnode(addr, size, usepoint))
    }

    /// Did the user declare one register symbol holding all of `addr:size`?
    pub(crate) fn is_declared_register(&self, addr: &Address, size: int4) -> bool {
        self.effective_global_query(addr).is_some_and(|gq| gq.is_declared_register(addr, size))
    }

    /// The first offset and size of the smallest global Symbol whose storage
    /// holds `addr`, if any.
    pub(crate) fn global_symbol_extent(&self, addr: &Address) -> Option<(u64, int4)> {
        self.effective_global_query(addr)
            .and_then(|gq| gq.find_container_entry(addr, 1, &Address::default()).map(|e| (e.first, e.size)))
    }

    /// Like [`name_for_global_varnode`](Self::name_for_global_varnode) but also
    /// returns the owning Symbol's scope-name chain (innermost first, global
    /// excluded) for namespace-qualified rendering (`PrintC::pushSymbolScope`).
    pub fn name_for_global_varnode_scoped(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<(String, int4, Option<std::rc::Rc<crate::dtype::Datatype>>, Vec<String>)> {
        self.effective_global_query(addr)
            .and_then(|gq| gq.name_for_varnode_scoped(addr, size, usepoint))
    }

    /// The type-locked covering global Symbol's `(symbol_type, in_symbol_offset)`
    /// for a Varnode storage range — the geometry C++ `SymbolEntry::getSizedType`
    /// (`database.cc:151`) feeds `getExactPiece`.  Drives the type-force half of
    /// `Funcdata::setVarnodeProperties` -> `Varnode::setSymbolProperties` ->
    /// `entry->updateType` (varnode.cc:429, database.cc:136): a global-mapped store
    /// to a type-locked Symbol (`map addr r0x301018 octint4 globaloct`) picks up
    /// that Symbol's data-type, so `ActionInferTypes` seeds the store + its COPY
    /// input from it and the forced display format (`oct`) reaches the constant.
    /// `None` when no global symbol table is shared or the covering Symbol is not
    /// type-locked.
    pub fn sized_type_for_global_varnode(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<(std::rc::Rc<crate::dtype::Datatype>, int4)> {
        self.effective_global_query(addr)
            .and_then(|gq| gq.sized_type_geometry(addr, size, usepoint))
    }

    /// Get the minimum laned-register size (C++
    /// `Architecture::getMinimumLanedRegisterSize`).
    pub fn get_minimum_laned_register_size(&self) -> int4 {
        self.min_laned_register_size
    }

    /// Look up the laned-register record for a storage location (C++
    /// `Architecture::getLanedRegister`, `architecture.cc:291`).
    ///
    /// As in the C++, the record is associated only with the *size* of the
    /// storage, not its address; `loc` is accepted to match the signature but is
    /// unused.  The records are sorted ascending by whole size, so this is a
    /// faithful transcription of the C++ binary search; returns `None` for the
    /// C++ `(const LanedRegister *)0` when no record matches the size.
    pub fn get_laned_register(
        &self,
        _loc: &Address,
        size: int4,
    ) -> Option<&crate::transform::LanedRegister> {
        let mut min: int4 = 0;
        let mut max: int4 = self.lanerecords.len() as int4 - 1;
        while min <= max {
            let mid = (min + max) / 2;
            let sz = self.lanerecords[mid as usize].get_whole_size();
            if sz < size {
                min = mid + 1;
            } else if size < sz {
                max = mid - 1;
            } else {
                return Some(&self.lanerecords[mid as usize]);
            }
        }
        None
    }

    /// Create a constant Varnode storage address in the constant space
    /// (C++ `AddrSpaceManager::getConstant`).
    pub fn get_constant(&self, val: u64) -> Address {
        self.manage.get_constant(val)
    }

    /// Infer pointers from likely-address constants (C++ `glb->infer_pointers`).
    /// Read by `ActionConstantPtr::isPointer`/`checkCopy`.
    pub fn infer_pointers(&self) -> bool {
        self.infer_pointers
    }


    /// The ordered inferable-pointer spaces (C++ `glb->inferPtrSpaces`), iterated
    /// by `ActionConstantPtr::selectInferSpace`.
    pub fn infer_ptr_spaces(&self) -> &[Rc<AddrSpace>] {
        &self.infer_ptr_spaces
    }

    /// Interpret a constant as a pointer into `spc` (C++ `glb->resolveConstant`,
    /// `AddrSpaceManager::resolveConstant`, `space.cc`).  A thin wrapper over the
    /// shared manager: for an un-segmented space it is just
    /// `Address(spc, byteToAddress(wrap(val)))` with `fullEncoding = val`; a
    /// near-pointer space routes through its registered `SegmentedResolver`.
    pub fn resolve_constant(
        &self,
        spc: &Rc<AddrSpace>,
        val: u64,
        sz: int4,
        point: &Address,
        full_encoding: &mut u64,
    ) -> KunaResult<Address> {
        if let Some(seg) = self.get_segment_op(spc.get_index()) {
            return Ok(seg.resolve(val, sz, point, full_encoding, |mem, at| self.get_tracked_value(mem, at)));
        }
        self.manage.resolve_constant(spc, val, sz, point, full_encoding)
    }

    /// Number of segment operations supported (C++ `userops.numSegmentOps`).
    pub fn num_segment_ops(&self) -> int4 {
        self.segment_ops.len() as int4
    }

    /// The segment operation for the space with index `i` (C++
    /// `userops.getSegmentOp`).
    pub fn get_segment_op(&self, i: int4) -> Option<&Rc<crate::kuna_segmentize::SegmentDef>> {
        usize::try_from(i).ok().and_then(|i| self.segment_ops.get(i)).and_then(|s| s.as_ref())
    }

    /// The tracked value of `mem` at `point` (C++ `glb->context->getTrackedValue`).
    pub fn get_tracked_value(&self, mem: &kuna_num::pcoderaw::VarnodeData, point: &Address) -> u64 {
        kuna_sleigh::globalcontext::tracked_value(self.get_tracked_set(point), mem)
    }

    /// C++ `data.getScopeLocal()->getParent()->queryContainer(addr,size,usepoint)`
    /// restricted to the global scope (the merged kuna `glb` carries the global
    /// scope as the read-only [`GlobalQuery`] snapshot, not a live `Database`
    /// parent chain).  Returns the smallest covering Symbol's
    /// [`GlobalContainer`] (its data-type, entry address, and `getAllFlags()`), or
    /// `None` when no global symbol table is shared (hand-built fixtures) or no
    /// global Symbol covers `[addr, addr+size)`.
    ///
    /// This is the routing wire `ActionConstantPtr::isPointer` (coreaction.cc:1167)
    /// needs: the entry's `getSymbol()->getType()` (`symbol_type`), `getAddr()`
    /// (`entry_addr`), and — for `spacebase_constant`'s `sym->isTypeLocked()` —
    /// the `typelock` bit in `all_flags`.
    pub fn query_container_global(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<GlobalContainer> {
        let gq = self.effective_global_query(addr)?;
        let e = gq.find_container_entry(addr, size, usepoint)?;
        let space = addr.get_space()?;
        Some(GlobalContainer {
            symbol_type: e.symbol_type.clone(),
            entry_addr: Address::new(Rc::clone(space), e.first),
            all_flags: e.all_flags,
            symbol_offset: e.symbol_offset,
            symbol_id: e.symbol_id,
        })
    }

    /// C++ `data.getScopeLocal()->getParent()->queryFunction(entry)->getFuncProto()`
    /// restricted to the global-scope snapshot: resolve the callee's recovered
    /// prototype for a direct-call entry address.
    ///
    /// The frozen [`GlobalQuery`] carries every global SymbolEntry's `symbol_type`;
    /// for a FunctionSymbol that is a `TypeCode` whose `getPrototype()` returns the
    /// `FuncProto` the callee body would expose (a declared callee parks the locked
    /// signature there — `TypeFactory::getTypeCode(PrototypePieces)`).  We match the
    /// entry whose storage *starts* at `entry` (an exact function-entry hit) and
    /// borrow its code prototype.  Generic over the callee signature: keyed only by
    /// address, no name/value keying.  `None` when no global symbol table is shared
    /// (hand-built fixtures), no entry starts at `entry`, or the entry's type is not
    /// a code type with a prototype (an unknown callee).  The prototype carries the
    /// function's own extrapop where one is set ([`Self::query_function_extra_pop`]),
    /// as the callee's `getFuncProto()` does.
    pub fn query_callee_proto(
        &self,
        entry: &Address,
    ) -> Option<std::rc::Rc<crate::fspec::FuncProto>> {
        let gq = self.effective_global_query(entry)?;
        let space_index = entry.get_space()?.get_index();
        let start = entry.get_offset();
        let proto = gq.entries_starting_at(space_index, start).find_map(|e| {
            e.symbol_type.as_ref().and_then(|ct| ct.get_code_prototype()).map(std::rc::Rc::clone)
        })?;
        let Some(expop) = self.query_function_extra_pop(entry) else {
            return Some(proto);
        };
        let mut popped = crate::fspec::FuncProto::new();
        popped.copy(&proto);
        self.apply_function_extra_pop(&mut popped, expop);
        Some(std::rc::Rc::new(popped))
    }

    /// Give `proto` the extrapop [`Self::query_function_extra_pop`] found. One
    /// a host front-end sent is marked unconfirmed
    /// ([`crate::p4_calls::kuna_hostpop`]); `option extrapop` is the user's.
    pub fn apply_function_extra_pop(&self, proto: &mut crate::fspec::FuncProto, expop: int4) {
        if self.remote_scope.is_some() {
            proto.set_host_extra_pop(expop);
        } else {
            proto.set_extra_pop(expop);
        }
    }

    /// The extrapop parked on the FunctionSymbol starting at `entry` (C++
    /// `queryFunction(entry)->getFuncProto().getExtraPop()` after
    /// `option extrapop <n> <name>`), or `None` when unset.
    pub fn query_function_extra_pop(&self, entry: &Address) -> Option<int4> {
        let gq = self.effective_global_query(entry).filter(|gq| gq.has_extra_pop)?;
        let space_index = entry.get_space()?.get_index();
        let extra_pop = gq
            .entries_starting_at(space_index, entry.get_offset())
            .find(|e| e.is_function)
            .and_then(|e| e.func_extra_pop);
        extra_pop
    }

    /// Return the callable type attached to the exact global slot loaded as an
    /// indirect-call target.  See [`GlobalQuery::indirect_slot_type`].
    pub(crate) fn query_indirect_slot_type(
        &self,
        addr: &Address,
        size: int4,
        usepoint: &Address,
    ) -> Option<IndirectSlotType> {
        self.effective_global_query(addr)?
            .indirect_slot_type(addr, size, usepoint)
    }

    /// (kuna `switchrunon`) A lookup of the known function entry at or before
    /// an offset in `addr`'s space, over one global-scope snapshot and the
    /// entries `lazyfuncs` left as names.
    pub fn function_owner(&self, addr: &Address) -> Option<impl Fn(u64) -> Option<u64>> {
        let query = self.effective_global_query(addr)?;
        let space_index = addr.get_space()?.get_index();
        let parked = Rc::clone(&self.lazy_entry_starts);
        Some(move |offset| {
            let named = query.function_entry_at_or_before(space_index, offset);
            let after = parked.partition_point(|&start| start <= offset);
            named.max(after.checked_sub(1).map(|at| parked[at]))
        })
    }

    /// (kuna `loweredswitch`) True when a global symbol or a known function
    /// starts at `addr`: a constant equal to it prints as the symbol's name.
    pub fn symbol_starts_at(&self, addr: &Address) -> bool {
        let Some(space) = addr.get_space() else { return false };
        let offset = addr.get_offset();
        self.effective_global_query(addr)
            .is_some_and(|q| q.entries_starting_at(space.get_index(), offset).next().is_some())
            || self.lazy_entry_starts.binary_search(&offset).is_ok()
    }

    /// (kuna `switchextent`) The first known function entry above `addr`'s
    /// offset in its space, over the same functions [`Self::function_owner`]
    /// sees.
    pub fn function_entry_after(&self, addr: &Address) -> Option<u64> {
        let query = self.effective_global_query(addr)?;
        let space_index = addr.get_space()?.get_index();
        let offset = addr.get_offset();
        let named = query.function_entry_after(space_index, offset);
        let at = self.lazy_entry_starts.partition_point(|&start| start <= offset);
        let parked = self.lazy_entry_starts.get(at).copied();
        match (named, parked) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// (kuna `switchextent`) The name of the function symbol that starts at
    /// `entry`, without building its prototype as [`Self::query_function`] does.
    pub fn function_name_at(&self, entry: &Address) -> Option<String> {
        let query = self.effective_global_query(entry)?;
        let space_index = entry.get_space()?.get_index();
        let name = query
            .entries_starting_at(space_index, entry.get_offset())
            .find(|e| e.is_function)
            .map(|e| e.symbol_name.clone());
        name
    }

    /// (kuna `stdiomacro`) Whether a global symbol named `name` starts at
    /// `addr`.
    pub fn global_named_at(&self, addr: &Address, name: &str) -> bool {
        let Some(query) = self.effective_global_query(addr) else { return false };
        let Some(space) = addr.get_space() else { return false };
        let found = query.entries_starting_at(space.get_index(), addr.get_offset()).any(|e| e.symbol_name == name);
        found
    }

    /// (kuna `switchrunon`) Whether `b` lies in the load-image section that
    /// holds `a`; true when no section holds `a` or the image reports none.
    pub fn in_section_of(&self, a: &Address, b: &Address) -> bool {
        let Some(loader) = self.loader.as_ref() else { return true };
        let Ok(loader) = loader.try_borrow() else { return true };
        let holds = |section: &kuna_sleigh::loadimage::LoadImageSection, addr: &Address| {
            addr.get_offset().wrapping_sub(section.address.get_offset()) < section.size
                && addr.get_space().zip(section.address.get_space()).is_some_and(|(a, b)| Rc::ptr_eq(a, b))
        };
        loader.open_section_info();
        let mut verdict = true;
        loop {
            let mut section = kuna_sleigh::loadimage::LoadImageSection::default();
            let more = loader.get_next_section(&mut section);
            if holds(&section, a) {
                verdict = holds(&section, b);
                break;
            }
            if !more {
                break;
            }
        }
        loader.close_section_info();
        verdict
    }

    /// C++ `Scope::queryFunction(addr)` (`database.cc:1292`) restricted to the
    /// global-scope snapshot: resolve an address to the FunctionSymbol that
    /// *starts* there and report its display name, entry address, and recovered
    /// prototype.  A FunctionSymbol's storage is a `TYPE_CODE` Datatype whose
    /// `getPrototype()` is the callee `FuncProto` (the `Funcdata::getFuncProto()`
    /// the C++ `queryFunction` returns a `Funcdata *` for).  `None` when no global
    /// symbol table is shared (hand-built fixtures), no entry starts at `entry`, or
    /// the entry is not a code symbol with a prototype.
    ///
    /// This is the `ActionDeindirect::apply` lever: a CALLIND whose target is the
    /// constant `entry` deindirects to a direct CALL to this function.  The
    /// prototype carries the extrapop `option extrapop <n> <name>` parked on the
    /// symbol, as the C++ callee `getFuncProto()` does.
    pub fn query_function(
        &self,
        entry: &Address,
    ) -> Option<(String, Address, std::rc::Rc<crate::fspec::FuncProto>)> {
        let (name, addr, proto) = self.query_function_symbol(entry)?;
        let Some(expop) = self.query_function_extra_pop(&addr) else {
            return Some((name, addr, proto));
        };
        let mut popped = crate::fspec::FuncProto::new();
        popped.copy(&proto);
        self.apply_function_extra_pop(&mut popped, expop);
        Some((name, addr, std::rc::Rc::new(popped)))
    }

    fn query_function_symbol(
        &self,
        entry: &Address,
    ) -> Option<(String, Address, std::rc::Rc<crate::fspec::FuncProto>)> {
        let gq = self.effective_global_query(entry)?;
        let space = entry.get_space()?;
        let space_index = space.get_index();
        let start = entry.get_offset();
        for e in gq.entries_starting_at(space_index, start) {
            // C++ `Scope::queryFunction(addr)` returns the `FunctionSymbol`'s
            // `Funcdata`, whose `getFuncProto()` is its recovered prototype — or,
            // for a bare loader symbol, the default (void, unlocked) proto.  A
            // FunctionSymbol carries a generic code data-type that usually holds NO
            // recovered `FuncProto`, so resolve on the function-ness of the symbol,
            // not on a code prototype being present.
            if !e.is_function {
                continue;
            }
            let entry_addr = Address::new(std::rc::Rc::clone(space), e.first);
            if let Some(mut proto) = crate::kuna_qualifiedcall::prototype(self, &entry_addr) {
                if e.func_inject_id >= 0 {
                    proto.set_inject_id(e.func_inject_id);
                }
                if e.func_no_return {
                    proto.set_no_return(true);
                }
                return Some((e.symbol_name.clone(), entry_addr, std::rc::Rc::new(proto)));
            }
            // Prefer a recovered code prototype when the type carries one (a
            // declared callee, e.g. `parse line extern void f(...)`); otherwise
            // hand back the default void proto the C++ funcsym's `getFuncProto`
            // would return for an undeclared loader symbol.
            if let Some(ct) = &e.symbol_type {
                if ct.get_metatype() == crate::dtype::type_metatype::TYPE_CODE {
                    if let Some(proto) = ct.get_code_prototype() {
                        // A declared callee already carries its model/params; but the
                        // parked inject id (call-fixup) lives on the FunctionSymbol,
                        // not the type — re-apply it so `deindirect` sees an inline
                        // (inject-bearing) callee even for a typed prototype.
                        if e.func_inject_id >= 0 && proto.get_inject_id() < 0 {
                            let mut p = crate::fspec::FuncProto::new();
                            p.copy(proto);
                            p.set_inject_id(e.func_inject_id);
                            if e.func_no_return {
                                p.set_no_return(true);
                            }
                            return Some((e.symbol_name.clone(), entry_addr, std::rc::Rc::new(p)));
                        }
                        if e.func_no_return && !proto.is_no_return() {
                            let mut p = crate::fspec::FuncProto::new();
                            p.copy(proto);
                            p.set_no_return(true);
                            return Some((e.symbol_name.clone(), entry_addr, std::rc::Rc::new(p)));
                        }
                        return Some((e.symbol_name.clone(), entry_addr, std::rc::Rc::clone(proto)));
                    }
                }
            }
            // Default (void, unlocked) proto on the default model — the shape the
            // C++ funcsym's `getFuncProto` carries after `setInternal(defaultfp,
            // void)`.  A model IS required: the deindirect proto-merge compares
            // models (`FuncProto::is_compatible` dereferences `op2->model()`).  If
            // the architecture has not shared its default model / type factory
            // (hand-built fixtures), fall back to a bare proto.
            let mut proto = crate::fspec::FuncProto::new();
            if let (Some(model), Some(types)) = (self.default_fp(), self.types()) {
                if let Ok(void) = types.get_type_void() {
                    proto.set_internal(std::rc::Rc::clone(model), void);
                }
            }
            // C++ `IfcFixupApply`'s `setInjectId` also marks the funcsym proto
            // inline; carry that so `deindirect`'s `isInline()` test triggers the
            // restart that re-flows and injects the call-fixup at the now-direct
            // call site.
            if e.func_inject_id >= 0 {
                proto.set_inject_id(e.func_inject_id);
            }
            // (kuna) The callee's no-return flow effect: `deindirect` skips its
            // prototype merge for a no-return callee and schedules the restart
            // whose re-flow truncates at the call.
            if e.func_no_return {
                proto.set_no_return(true);
            }
            return Some((e.symbol_name.clone(), entry_addr, std::rc::Rc::new(proto)));
        }
        None
    }
}

/// The fields of a global [`SymbolEntry`](crate::database::SymbolEntry) that C++ `ActionConstantPtr::isPointer` /
/// `Funcdata::spacebaseConstant` read off the result of `queryContainer`
/// (`coreaction.cc:1167-1180`, `funcdata.cc:411-416`).  Flattened from a
/// [`GlobalEntry`] by [`ArchContext::query_container_global`] because the merged
/// `glb` holds the frozen global scope as a snapshot, not the live `Scope`.
#[derive(Debug, Clone)]
pub struct GlobalContainer {
    /// `entry->getSymbol()->getType()` — the covering Symbol's declared data-type
    /// (e.g. the `int4[3][5]` of a `map addr r... int4 myarray[3][5]`).  `None` for
    /// an entry whose snapshot carried no type (degrade as the C++ never would).
    pub symbol_type: Option<std::rc::Rc<crate::dtype::Datatype>>,
    /// `entry->getAddr()` — the entry's starting address (`Address(space, first)`),
    /// for the `needexacthit && entry->getAddr() != rampoint` exact-hit test.
    pub entry_addr: Address,
    /// `entry->getAllFlags()` — used for the `typelock` bit
    /// (`sym->isTypeLocked()`).
    pub all_flags: uint4,
    /// `entry->getOffset()` — the byte offset of this storage piece within the
    /// owning Symbol, for the `TypeSpacebase::getSubType` residual-offset
    /// computation (`funcdata.cc` / `type.cc:3431`).
    pub symbol_offset: int4,
    /// `entry->getSymbol()->getId()` — see [`GlobalEntry::symbol_id`].
    pub symbol_id: u64,
}

impl GlobalContainer {
    /// `entry->getSymbol()->isTypeLocked()` (C++ `funcdata.cc:414`): the covering
    /// Symbol's type is locked.
    pub fn is_type_locked(&self) -> bool {
        (self.all_flags & crate::varnode::varnode_flags::typelock) != 0
    }
}

/// Legacy scope marker. A function's live local map uses [`crate::varmap::ScopeLocal`].
#[derive(Debug, Clone, Default)]
pub struct Scope;

/// Legacy prototype marker. A function's live prototype uses [`crate::fspec::FuncProto`].
#[derive(Debug, Clone, Default)]
pub struct FuncProto;

impl FuncProto {
    /// The marker has no locked output storage.
    pub fn is_output_locked(&self) -> bool {
        false
    }

    /// The marker has no known consumed return bytes.
    pub fn get_return_bytes_consumed(&self) -> i32 {
        0
    }
}

// ===========================================================================
// DatabaseArch / TranslateAccess / TypeFactoryAccess on the ArchContext.
// ===========================================================================
//
// Shared architecture services used by the symbol database.

impl crate::database::TranslateAccess for ArchContext {
    /// C++ `Translate::getRegisterName(spc,off,sz)` — forward to the engine's
    /// register lookup installed on the shared `AddrSpaceManager`.
    fn get_register_name(&self, space: &Rc<AddrSpace>, off: u64, size: int4) -> String {
        match self.manage.register_lookup() {
            Some(rl) => rl.get_register_name(space, off, size),
            None => String::new(),
        }
    }
}

impl crate::database::TypeFactoryAccess for ArchContext {
    /// C++ `TypeFactory::getBase(size,metatype)` — forward to the shared
    /// `TypeFactoryImpl`, falling back to a bare placeholder when no factory is
    /// shared (hand-built fixtures) or the lookup errs.
    fn get_base(
        &self,
        size: int4,
        meta: crate::dtype::type_metatype,
    ) -> Rc<crate::dtype::Datatype> {
        use crate::dtype::TypeFactory;
        match self.types.as_deref() {
            Some(tf) => tf
                .get_base(size, meta)
                .unwrap_or_else(|_| Rc::new(crate::dtype::Datatype::new(size, meta))),
            None => Rc::new(crate::dtype::Datatype::new(size, meta)),
        }
    }

    /// C++ `TypeFactory::getTypeCode()` — the "code" placeholder for function
    /// symbols, forwarded to the shared factory with a placeholder fallback.
    fn get_type_code(&self) -> Rc<crate::dtype::Datatype> {
        use crate::dtype::TypeFactory;
        match self.types.as_deref() {
            Some(tf) => tf.get_type_code().unwrap_or_else(|_| {
                Rc::new(crate::dtype::Datatype::new(1, crate::dtype::type_metatype::TYPE_CODE))
            }),
            None => Rc::new(crate::dtype::Datatype::new(1, crate::dtype::type_metatype::TYPE_CODE)),
        }
    }
}

impl crate::database::DatabaseArch for ArchContext {
    fn num_spaces(&self) -> int4 {
        self.manage.num_spaces()
    }
    fn types(&self) -> &dyn crate::database::TypeFactoryAccess {
        self
    }
    fn translate(&self) -> &dyn crate::database::TranslateAccess {
        self
    }
    fn min_funcsymbol_size(&self) -> int4 {
        // The ArchContext carries no `min_funcsymbol_size`; the symbol
        // database's only use of it is `FunctionSymbol` mapping (not the naming
        // path), and the engine default is 1.
        1
    }
    fn name_style_angr(&self) -> bool {
        self.name_style_angr
    }
    fn global_data_name(&self, addr: &Address) -> String {
        let name = crate::database::kuna_global_data_name(addr);
        match addr.get_space().and_then(|space| crate::kuna_dataspace::qualifier(&self.manage, space)) {
            Some(space) => name.replacen('_', &format!("_{space}_"), 1),
            None => name,
        }
    }
    /// C++ `Datatype::printNameBase` (`type.hh:286`): the first char of the type
    /// name (the `iVar`/`uVar`/`fVar`/`pVar` prefix), empty for a nameless type.
    fn type_name_base(&self, dt: &crate::dtype::Datatype) -> String {
        match dt.get_name().chars().next() {
            Some(c) => c.to_string(),
            None => String::new(),
        }
    }
}

/// Shared per-function configuration and services (`Funcdata::glb`).
pub type ArchHandle = Rc<ArchContext>;
