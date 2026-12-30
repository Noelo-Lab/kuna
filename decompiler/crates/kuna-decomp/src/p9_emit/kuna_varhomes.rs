//! (kuna `varhomes`) The one storage location a declared variable lives in.
//!
//! A value passes through more places than it lives in: the register a call
//! returns it in, the argument registers and pushed slots that carry it to a
//! callee, the scratch slots of a virtual machine. [`crate::kuna_varsources`]
//! lists them all; [`home_comment`] names the home. That is the frame slot of
//! the variable's Symbol, else the location the machine code reads the value
//! from most often. Those reads are gone from the final p-code, where copy
//! propagation made every reader name the value's source, so [`note_read`]
//! counts each one as it is repointed.

use std::cmp::{Ordering, Reverse};
use std::collections::btree_map::{BTreeMap, Entry};

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::spacetype;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{HighVariableId, OpId, VarnodeId};
use crate::fspec::effect_type;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::{FxHashMap, FxHashSet};
use crate::kuna_varsources::{storage_comment, temporary, walk_homes, HomeOrigin, StorageComment};

/// What a declaration's storage comment lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VarHomes {
    /// The variable's home alone.
    #[default]
    Primary,
    /// Every location the value passed through.
    All,
}

/// `varhomes primary|all`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OptionVarHomes;

impl OptionVarHomes {
    /// The option name.
    pub const NAME: &'static str = "varhomes";

    /// Parse + validate the value; the caller performs the printer write
    /// (`PrintCOptions::var_homes`).
    pub fn apply(&self, p1: &str) -> KunaResult<(VarHomes, String)> {
        match p1 {
            "primary" => Ok((VarHomes::Primary, "Storage comments name the variable's home".to_string())),
            "all" => Ok((VarHomes::All, "Storage comments list every location the value passed through".to_string())),
            other => Err(KunaError::parse(format!("Unknown varhomes value: {other} (expected primary|all)"))),
        }
    }
}

/// An instruction that writes or reads a location: its space and offset,
/// [`AT_ENTRY`] for what wrote a value held at entry.
type WriteSite = (int4, u64);

const AT_ENTRY: WriteSite = (-1, 0);

/// The [`Place::first`] of a location that held the value at entry as another
/// variable's, an argument this one is a copy of: after every write of its own.
const PASSED_IN: WriteSite = (int4::MAX, 0);

/// The machine reads of one written range.
#[derive(Debug)]
struct Write {
    offset: u64,
    size: int4,
    /// The instructions that read it.
    readers: Vec<WriteSite>,
    /// Is the value the one a call, a store or a path merge left in place?
    carried: bool,
}

/// The machine reads of each storage write, by its instruction and space.  A
/// location is read once by each instruction that uses it.
#[derive(Default)]
pub struct HomeReads {
    writes: FxHashMap<(WriteSite, int4), Vec<Write>>,
    /// The Varnodes an instruction names whose read is counted above, or that it
    /// only came to name through copy propagation.
    counted: FxHashSet<(VarnodeId, WriteSite)>,
}

impl HomeReads {
    pub fn clear(&mut self) {
        self.writes.clear();
        self.counted.clear();
    }

    /// The writes `site` made that hold the `size` bytes at `offset`, whole or
    /// inside a wider one (`r14d` in the `r14` a 32-bit move clears).
    fn find(&self, site: WriteSite, space: int4, offset: u64, size: int4) -> impl Iterator<Item = &Write> {
        let end = offset as u128 + size as u128;
        self.writes
            .get(&(site, space))
            .into_iter()
            .flatten()
            .filter(move |w| w.offset <= offset && end <= w.offset as u128 + w.size as u128)
    }
}

fn site_of(pc: Option<&Address>) -> Option<WriteSite> {
    match pc {
        Some(pc) => Some((pc.get_space()?.get_index(), pc.get_offset())),
        None => Some(AT_ENTRY),
    }
}

fn marker(code: OpCode) -> bool {
    matches!(code, OpCode::CPUI_INDIRECT | OpCode::CPUI_MULTIEQUAL)
}

/// Does `op` use the value it reads from `vn`?  A marker does not, and neither
/// does a call for a stack argument: the slot only carries it to the callee.
/// The instruction that writes `vn` does not read it back either: a 32-bit
/// move clears the upper half of its register in a second operation.
fn uses_value(fd: &Funcdata, op: OpId, vn: VarnodeId) -> bool {
    let (Some(operation), Some(value)) = (fd.obank().get(op), fd.vbank().get(vn)) else { return false };
    let def = value.get_def().and_then(|def| fd.obank().get(def));
    if def.is_some_and(|def| !marker(def.code()) && def.get_addr() == operation.get_addr()) {
        return false;
    }
    match operation.code() {
        code if marker(code) => false,
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND => {
            value.get_space().get_type() != spacetype::IPTR_SPACEBASE || operation.get_in(0) == Some(vn)
        }
        _ => true,
    }
}

/// `op` reads `vn` and is about to read the equal `replacement` instead.  Count
/// the read for the storage `vn` was written to, unless the instruction only
/// came to name `vn` through an earlier replacement.  The copy or extension of
/// `replacement` into `vn` may now lose its last reader and go, so its own read
/// is counted here too.
pub fn note_read(fd: &mut Funcdata, op: OpId, vn: VarnodeId, replacement: VarnodeId) {
    if !fd.get_arch().name_style_angr || vn == replacement {
        return;
    }
    count_read(fd, op, vn);
    let copy = fd.vbank().get(vn).and_then(|value| value.get_def()).filter(|&def| {
        fd.obank().get(def).is_some_and(|def| {
            matches!(def.code(), OpCode::CPUI_COPY | OpCode::CPUI_INT_ZEXT | OpCode::CPUI_INT_SEXT)
                && def.get_in(0) == Some(replacement)
        })
    });
    if let Some(copy) = copy {
        count_read(fd, copy, replacement);
    }
    if let Some((site, false)) = reader(fd, op) {
        fd.kuna_home_reads.counted.insert((replacement, site));
    }
}

/// The instruction `op` belongs to, and is it a marker of none?
fn reader(fd: &Funcdata, op: OpId) -> Option<(WriteSite, bool)> {
    let operation = fd.obank().get(op)?;
    Some((site_of(Some(operation.get_addr()))?, marker(operation.code())))
}

fn count_read(fd: &mut Funcdata, op: OpId, vn: VarnodeId) {
    let Some((reader, marked)) = reader(fd, op) else { return };
    if !marked && !fd.kuna_home_reads.counted.insert((vn, reader)) {
        return;
    }
    let Some(value) = fd.vbank().get(vn) else { return };
    if value.is_constant() || value.is_annotation() || value.get_space().get_type() == spacetype::IPTR_INTERNAL {
        return;
    }
    let def = value.get_def().and_then(|def| fd.obank().get(def));
    let Some(site) = site_of(def.map(|def| def.get_addr())) else { return };
    let (space, offset, size) = (value.get_space().get_index(), value.get_offset(), value.get_size());
    let carried = def.is_some_and(|def| marker(def.code()));
    let read = uses_value(fd, op, vn).then_some(reader);
    let writes = fd.kuna_home_reads.writes.entry((site, space)).or_default();
    match writes.iter_mut().find(|w| w.offset == offset && w.size == size) {
        Some(write) => {
            write.readers.extend(read);
            write.carried |= carried;
        }
        None => writes.push(Write { offset, size, readers: read.into_iter().collect(), carried }),
    }
}

/// The instructions that still name `vn`, less those counted already.
fn direct_readers(fd: &Funcdata, vn: VarnodeId) -> Vec<WriteSite> {
    let Some(value) = fd.vbank().get(vn) else { return Vec::new() };
    let mut readers: Vec<WriteSite> = value
        .descend_iter()
        .filter(|&op| uses_value(fd, op, vn))
        .filter_map(|op| reader(fd, op))
        .map(|(site, _)| site)
        .filter(|&site| !fd.kuna_home_reads.counted.contains(&(vn, site)))
        .collect();
    readers.sort_unstable();
    readers.dedup();
    readers
}

/// How a location holds a variable's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Register,
    Frame,
    /// Where the value came from or went rather than where it is kept: a global
    /// it was loaded from or is stored to, or the stack pointer.
    Origin,
}

/// What the machine code does with one location of a variable.
#[derive(Debug)]
struct Place {
    address: Address,
    kind: Kind,
    /// The widest access: a byte of a register is not the variable's home.
    size: int4,
    reads: u32,
    /// The stores and computations that write it.
    writes: u32,
    carried: bool,
    /// The first instruction that writes it.
    first: WriteSite,
    /// Another variable's storage, which the value is only copied from: an input
    /// of a copy or merge that belongs to a different, printed variable that
    /// does not copy the value back there.
    foreign: bool,
}

impl Place {
    /// Count the accesses to `piece`, which lies inside this location, here.
    fn absorb(&mut self, piece: Place) {
        self.reads += piece.reads;
        self.writes += piece.writes;
        self.carried |= piece.carried;
        self.first = self.first.min(piece.first);
        self.foreign &= piece.foreign;
    }
}

fn kind_of(fd: &Funcdata, arch: &Architecture, address: &Address, size: int4) -> Option<Kind> {
    let space = address.get_space()?;
    let stack = fd.get_arch().manage().get_stack_space();
    match space.get_type() {
        spacetype::IPTR_JOIN => Some(Kind::Register),
        spacetype::IPTR_SPACEBASE => (stack?.get_index() == space.get_index()).then_some(Kind::Frame),
        spacetype::IPTR_PROCESSOR
            if stack.and_then(|stack| stack.get_spacebase(0).ok()).is_some_and(|pointer| {
                pointer.offset == address.get_offset()
                    && pointer.space.as_ref().is_some_and(|base| base.get_index() == space.get_index())
            }) =>
        {
            Some(Kind::Origin)
        }
        spacetype::IPTR_PROCESSOR => {
            let register = space.get_name() == "register"
                || !arch.translate().get_register_name(space, address.get_offset(), size).is_empty();
            Some(if register { Kind::Register } else { Kind::Origin })
        }
        _ => None,
    }
}

/// The locations of `highs`, and the comment of a variable with none.
fn places(
    fd: &Funcdata,
    arch: &Architecture,
    highs: &[HighVariableId],
    inputs: bool,
) -> (Vec<Place>, Option<StorageComment>) {
    let mut found: BTreeMap<(int4, u64), Place> = BTreeMap::new();
    let mut seen = FxHashSet::default();
    let mut counted: FxHashSet<WriteSite> = FxHashSet::default();
    let mut direct = Vec::new();
    let mut fallback = None;
    let mut copied_back = FxHashMap::default();
    for &high in highs {
        let first = walk_homes(fd, high, inputs, &mut |address, size, origin| {
            let (site, marked, instance) = match origin {
                HomeOrigin::Symbol => return,
                HomeOrigin::Instance(vn) => {
                    let def = fd.vbank().get(vn).and_then(|value| value.get_def()).and_then(|def| fd.obank().get(def));
                    (site_of(def.map(|def| def.get_addr())), def.is_some_and(|def| marker(def.code())), Some(vn))
                }
                HomeOrigin::Source(source) => (site_of(source.write_address.as_ref()), false, None),
            };
            let foreign = instance.and_then(|vn| fd.vbank().get(vn)).is_some_and(|value| {
                !value.is_implied()
                    && value.get_high().is_some_and(|high| {
                        !highs.contains(&high)
                            && !copied_back
                                .entry(high)
                                .or_insert_with(|| copies_of(fd, high, highs))
                                .contains(&(value.get_space().get_index(), value.get_offset()))
                    })
            });
            let (Some(space), Some(site)) = (address.get_space(), site) else { return };
            let key = (space.get_index(), address.get_offset());
            let first = if site == AT_ENTRY && instance.is_none() { PASSED_IN } else { site };
            let place = match found.entry(key) {
                Entry::Occupied(place) => place.into_mut(),
                Entry::Vacant(slot) => {
                    let Some(kind) = kind_of(fd, arch, address, size) else { return };
                    slot.insert(Place {
                        address: address.clone(),
                        kind,
                        size,
                        reads: 0,
                        writes: 0,
                        carried: false,
                        first,
                        foreign,
                    })
                }
            };
            if seen.insert((site, key, size)) {
                let mut carried = marked;
                for write in fd.kuna_home_reads.find(site, key.0, key.1, size) {
                    place.reads += write.readers.len() as u32;
                    carried |= write.carried;
                    counted.extend(&write.readers);
                }
                place.writes += u32::from(!carried);
                place.carried |= carried;
            }
            if let Some(vn) = instance {
                direct.extend(direct_readers(fd, vn).into_iter().map(|reader| (key, reader)));
            }
            place.first = place.first.min(first);
            place.size = place.size.max(size);
            place.foreign &= foreign;
        });
        if let Some(Some(first)) = first {
            fallback.get_or_insert(temporary(first));
        }
    }
    // An instruction counted for the location it read may name the value itself
    // after a later rewrite.
    for (key, reader) in direct {
        if let Some(place) = found.get_mut(&key).filter(|_| !counted.contains(&reader)) {
            place.reads += 1;
        }
    }
    fold_join_pieces(arch, &mut found);
    (absorb_pieces(found), fallback)
}

/// The locations `other` fills with a copy of a value of `highs` (`v2 = v1;`),
/// which then keep both variables.
fn copies_of(fd: &Funcdata, other: HighVariableId, highs: &[HighVariableId]) -> FxHashSet<(int4, u64)> {
    let Some(other) = fd.high_bank().get(other) else { return FxHashSet::default() };
    (0..other.num_instances())
        .filter_map(|i| fd.vbank().get(other.get_instance(i)))
        .filter(|value| {
            value.get_def().and_then(|def| fd.obank().get(def)).is_some_and(|def| {
                def.code() == OpCode::CPUI_COPY
                    && def
                        .get_in(0)
                        .and_then(|input| fd.vbank().get(input))
                        .and_then(|input| input.get_high())
                        .is_some_and(|high| highs.contains(&high))
            })
        })
        .map(|value| (value.get_space().get_index(), value.get_offset()))
        .collect()
}

/// Fold each location lying inside a wider one (`ah` in `eax`) into it.
fn absorb_pieces(found: BTreeMap<(int4, u64), Place>) -> Vec<Place> {
    let mut places: Vec<Place> = Vec::with_capacity(found.len());
    let mut whole = None;
    for ((space, offset), place) in found {
        let end = offset as u128 + place.size as u128;
        match (whole, places.last_mut()) {
            (Some((within, limit)), Some(wide)) if within == space && end <= limit => wide.absorb(place),
            _ => {
                whole = Some((space, end));
                places.push(place);
            }
        }
    }
    places
}

/// A register pair is one location: fold its registers, and a pair made of
/// some of them, into it.
fn fold_join_pieces(arch: &Architecture, found: &mut BTreeMap<(int4, u64), Place>) {
    let mut joins: Vec<_> = found
        .iter()
        .filter(|(_, place)| {
            place.address.get_space().is_some_and(|space| space.get_type() == spacetype::IPTR_JOIN)
        })
        .filter_map(|(&key, place)| {
            let record = arch.manage().find_join(key.1).ok()?;
            let piece = |i| {
                let address = record.get_piece(i).get_addr();
                Some((address.get_space()?.get_index(), address.get_offset()))
            };
            Some((key, place.size, (0..record.num_pieces()).filter_map(piece).collect::<Vec<_>>()))
        })
        .collect();
    joins.sort_by_key(|&(_, size, _)| Reverse(size));
    for (i, (key, _, pieces)) in joins.iter().enumerate() {
        let Some(mut join) = found.remove(key) else { continue };
        let inner = joins[i + 1..].iter().filter(|(_, _, inner)| inner.iter().all(|piece| pieces.contains(piece)));
        for piece in pieces.iter().chain(inner.map(|(key, _, _)| key)) {
            if let Some(piece) = found.remove(piece) {
                join.absorb(piece);
            }
        }
        found.insert(*key, join);
    }
}

/// Choose the home among a variable's locations.
///
/// The register the value is read from most often, unless a frame slot holds it
/// better: the slot is read after a call or a merge, or at least twice per
/// store, and no call-preserved register is read more often.  A slot nothing
/// reads back (a pushed argument) is not a home, and a global or the stack
/// pointer is one only when the value has no other location.  Between registers
/// read equally often the call-preserved one is the home, then the one written
/// first; a location an argument was passed in comes after the copy's own.
fn choose(places: Vec<Place>, preserved: impl Fn(&Place) -> bool) -> Option<Place> {
    let rank = |place: &Place| (place.reads, place.carried, Reverse(place.first));
    let (mut registers, mut slots, mut origins) = (Vec::new(), Vec::new(), Vec::new());
    for place in places {
        match place.kind {
            Kind::Register => registers.push(place),
            Kind::Frame => slots.push(place),
            Kind::Origin => origins.push(place),
        }
    }
    let register = registers.into_iter().reduce(|best, place| {
        let order = place
            .reads
            .cmp(&best.reads)
            .then_with(|| preserved(&place).cmp(&preserved(&best)))
            .then_with(|| best.first.cmp(&place.first));
        if order == Ordering::Greater { place } else { best }
    });
    let slot = slots.into_iter().max_by_key(rank);
    match (register, slot) {
        (Some(register), Some(slot)) => {
            let better = slot.reads >= register.reads || !preserved(&register);
            Some(if holds(&slot) && better { slot } else { register })
        }
        (Some(place), None) | (None, Some(place)) => Some(place),
        (None, None) => origins.into_iter().max_by_key(rank),
    }
}

/// Does a frame slot keep its value: read back, and across a call or more than
/// once per store?  A slot pushed for a call only carries it to the callee.
fn holds(slot: &Place) -> bool {
    slot.reads > 0 && (slot.carried || slot.reads >= 2 * slot.writes)
}

/// [`choose`] among the locations of the values a `width`-byte variable is
/// copied or merged from.  The storage of a printed variable the copy is made
/// from is that variable's home, so when a register or slot of the copy's own
/// holds all of it, the choice is among those.
fn choose_copy(places: Vec<Place>, width: int4, preserved: impl Fn(&Place) -> bool) -> Option<Place> {
    let held = |place: &Place| {
        !place.foreign
            && place.size >= width
            && match place.kind {
                Kind::Register => true,
                Kind::Frame => holds(place),
                Kind::Origin => false,
            }
    };
    if places.iter().any(|place| place.foreign) && places.iter().any(held) {
        return choose(places.into_iter().filter(held).collect(), preserved);
    }
    choose(places, preserved)
}

/// The storage comment naming the home of the variable declared for `highs`,
/// the declared high first: its Symbol's storage, else the location chosen
/// among its own, else among those of the values it is copied or merged from.
pub fn home_comment(fd: &Funcdata, arch: &Architecture, highs: &[HighVariableId]) -> Option<StorageComment> {
    if !arch.name_style_angr {
        return None;
    }
    if let Some(scope) = fd.get_scope_local() {
        let symbol = highs
            .iter()
            .filter_map(|&high| fd.high_bank().get(high))
            .filter_map(|high| high.kuna_ref_symbol().or(high.kuna_link_symbol()))
            .flat_map(|symbol| scope.symbol_storage(symbol))
            .find_map(|(address, size)| storage_comment(fd, arch, &address, size));
        if symbol.is_some() {
            return symbol;
        }
    }
    let preserved = |place: &Place| {
        fd.get_func_proto().has_effect(&place.address, place.size) == effect_type::UNAFFECTED
    };
    let (own, fallback) = places(fd, arch, highs, false);
    let width = highs
        .first()
        .and_then(|&high| fd.high_bank().get(high))
        .filter(|high| high.num_instances() > 0)
        .and_then(|high| fd.vbank().get(high.get_instance(0)))
        .map_or(0, |value| value.get_size());
    choose(own, preserved)
        .or_else(|| choose_copy(places(fd, arch, highs, true).0, width, preserved))
        .and_then(|place| storage_comment(fd, arch, &place.address, place.size))
        .or(fallback)
}

#[cfg(test)]
#[path = "kuna_varhomes/tests.rs"]
mod tests;
