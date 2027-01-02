//! (kuna `--assert`) The bytes of a stack local a `type` directive resized are a variable
//! of their own.
//!
//! Heritage keeps a stack range whole where one access covers it, so a local narrowed to its
//! first byte would share one value with the bytes after it: the eight-byte store that sets
//! them all stays one variable, and the narrowed local's declaration reaches none of it.
//! [`cuts`] lets `Heritage::refinement` cut a range at each end of a resized local, as it does
//! where no access covers all of it. A store across the end becomes a store to each side and a
//! read across it a `PIECE` of both, so every byte keeps its value.
//!
//! The bytes past the end become the locals the code uses there: they are cut again where a
//! narrower access ends that no other access crosses, and what is then left without a machine
//! width (seven bytes past a one-byte local) at its aligned powers of two.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::types::int4;
use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::context::{HighVariableId, VarnodeId};
use crate::database::SymbolId;
use crate::dtype::Datatype;
use crate::funcdata::Funcdata;

/// The width the C of the finished `fd` declares the local `sym` at. Its Symbol may own fewer bytes:
/// it ends where another local starts, while the declaration takes the type of a pointer to the
/// local or of its widest value. `None` where `fd` was not recorded ([`record_declared`]) or
/// declares no such local.
pub fn declared_width(fd: &Funcdata, sym: SymbolId) -> Option<int4> {
    fd.kuna_declared_widths.get()?.get(&sym).copied()
}

/// Keep the widths `print`, which has printed `fd`, declared its locals at. Only the first print
/// counts, so a directive is compared with the C before all of its batch.
pub fn keep_declared(fd: &Funcdata, print: &crate::printc::PrintC) {
    fd.kuna_declared_widths.get_or_init(|| {
        let mut widths = BTreeMap::new();
        for (high, h) in fd.high_bank().iter() {
            let Some(width) = print.declared_local(high).and_then(|local| Some(local.ty.as_ref()?.get_size())) else { continue };
            for sym in h.kuna_link_symbol().into_iter().chain(h.kuna_ref_symbol()) {
                let widest = widths.entry(sym).or_insert(width);
                *widest = width.max(*widest);
            }
        }
        widths
    });
}

/// [`keep_declared`] of a print made for it, unless there was one.
pub fn record_declared(arch: &Architecture, fd: &Funcdata) {
    if fd.kuna_declared_widths.get().is_some() {
        return;
    }
    let _budget = crate::decompile_drive::RenderBudget::enter(arch, fd);
    let print = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::printc::PrintC::declarations_of(arch, fd)));
    if let Ok(print) = print {
        keep_declared(fd, &print);
    }
}

/// The storage and width of each stack local of `fd` whose width a `type` directive changed,
/// for the next decompile: the ones `fd` was given that it still declares so, and the ones this
/// batch resized.
pub fn carried(fd: &Funcdata) -> BTreeSet<(Address, int4)> {
    let given = &fd.kuna_prior_names().resized;
    let directives = fd.kuna_directive_symbols();
    let Some(scope) = fd.get_scope_local().filter(|_| !given.is_empty() || directives.iter().any(|d| d.resized.is_some())) else {
        return BTreeSet::new();
    };
    scope
        .named_symbol_storage()
        .into_iter()
        .filter(|(sym, addr, size, _)| {
            scope.database().symbol(*sym).is_type_locked()
                && (given.contains(&(addr.clone(), *size)) || directives.iter().any(|d| d.symbol == *sym && d.resized.is_some()))
        })
        .map(|(_, addr, size, _)| (addr, size))
        .collect()
}

/// Did a `type` directive, of this batch or of an earlier one, change the width of the stack
/// local `sym`?
pub fn is_resized(fd: &Funcdata, sym: SymbolId) -> bool {
    let given = &fd.kuna_prior_names().resized;
    fd.kuna_directive_symbols().iter().any(|d| d.symbol == sym && d.resized.is_some())
        || !given.is_empty()
            && fd.get_scope_local().is_some_and(|scope| {
                scope.database().symbol(sym).is_type_locked()
                    && scope.named_symbol_storage().into_iter().any(|(at, addr, size, _)| at == sym && given.contains(&(addr, size)))
            })
}

/// The type `high` is declared with where it holds bytes of a resized local: the local's own.
/// An access to part of the local is a variable of that part's width, which would otherwise
/// declare the whole at it.
pub fn declared_type(fd: &Funcdata, high: HighVariableId) -> Option<Rc<Datatype>> {
    let resized = &fd.kuna_prior_names().resized;
    let scope = fd.get_scope_local().filter(|_| !resized.is_empty())?;
    let h = fd.high_bank().get(high)?;
    let symbol = h.kuna_link_symbol().or_else(|| {
        (0..h.num_instances())
            .filter_map(|at| fd.vbank().get(h.get_instance(at)))
            .find_map(|v| scope.containing_symbol_for_storage(v.get_addr()))
            .map(|(symbol, _)| symbol)
            .filter(|&symbol| h.kuna_name() == Some(scope.database().symbol(symbol).name.as_str()))
    })?;
    scope
        .named_symbol_storage()
        .iter()
        .any(|(sym, addr, size, _)| *sym == symbol && resized.contains(&(addr.clone(), *size)))
        .then(|| scope.database().symbol(symbol).dtype.clone())?
}

/// The value of each `PTRSUB` that forms the address of a frame byte, with that address.
pub(crate) fn frame_addresses(fd: &Funcdata) -> impl Iterator<Item = (VarnodeId, Address)> + '_ {
    fd.obank().iter_alive().filter_map(|op| {
        let op = fd.obank().get(op).filter(|op| op.code() == OpCode::CPUI_PTRSUB)?;
        Some((op.get_out()?, fd.resolve_spacebase_ref_addr(op.get_in(1)?)?))
    })
}

/// Does `[addr, addr + size)` hold the byte at `at`?
fn holds(addr: &Address, size: int4, at: &Address) -> bool {
    at.get_space().map(|space| space.get_index()) == addr.get_space().map(|space| space.get_index())
        && at.get_offset().wrapping_sub(addr.get_offset()) < size.max(0) as u64 // cast: a non-negative size
}

/// The first of the `size` stack bytes at `addr` whose address `fd` hands out or indexes from.
pub fn taken_address(fd: &Funcdata, addr: &Address, size: int4) -> Option<Address> {
    let space = addr.get_space()?;
    let given = fd.get_scope_local().into_iter().flat_map(|scope| scope.taken_addresses().iter())
        .map(|&offset| Address::new(Rc::clone(space), offset));
    given.chain(frame_addresses(fd).map(|(_, at)| at)).filter(|at| holds(addr, size, at)).min_by_key(Address::get_offset)
}

/// Why the C needs an array on the stack to name the address where it ends.
pub enum ArrayEnd {
    /// A pointer into the array is compared with it.
    Walked,
    /// The function forms it, and no local can start there.
    Unnamed,
}

/// The array of `fd` that ends where the `size` stack bytes at `addr` do and starts among them,
/// where only the array can name its end. An end that is formed as the next local's address needs
/// no array.
pub fn array_end(fd: &Funcdata, addr: &Address, size: int4) -> Option<(SymbolId, ArrayEnd)> {
    use crate::dtype::type_metatype::TYPE_ARRAY;
    let scope = fd.get_scope_local()?;
    let end = addr + i64::from(size);
    let storage = scope.named_symbol_storage();
    let (array, ..) = storage.iter().find(|(sym, start, width, _)| {
        holds(addr, size, start)
            && start + i64::from(*width) == end
            && scope.database().symbol(*sym).dtype.as_ref().is_some_and(|dtype| dtype.get_metatype() == TYPE_ARRAY)
    })?;
    let formed = scope.taken_addresses().contains(&end.get_offset()) || frame_addresses(fd).any(|(_, at)| at == end);
    if walks_to(fd, addr, size, &end) {
        return Some((*array, ArrayEnd::Walked));
    }
    let named = storage.iter().any(|(_, start, width, _)| holds(start, *width, &end));
    (formed && !named && !scope.is_mapped_throughout(&end, 1)).then_some((*array, ArrayEnd::Unnamed))
}

/// Does `fd` compare a pointer that steps between the stack bytes `[addr, addr + size)` and their
/// `end` with the other one?
fn walks_to(fd: &Funcdata, addr: &Address, size: int4, end: &Address) -> bool {
    fd.obank().iter_alive().filter_map(|op| fd.obank().get(op)).any(|op| {
        let compares = matches!(
            op.code(),
            OpCode::CPUI_INT_EQUAL | OpCode::CPUI_INT_NOTEQUAL | OpCode::CPUI_INT_LESS | OpCode::CPUI_INT_LESSEQUAL
        );
        let Some((one, other)) = op.get_in(0).zip(op.get_in(1)).filter(|_| compares) else { return false };
        let (one, other) = (bases(fd, one), bases(fd, other));
        let reaches = |side: &Bases| side.at.contains(end);
        let inside = |side: &Bases| side.at.iter().any(|at| holds(addr, size, at));
        (one.stepped || other.stepped) && (inside(&one) && reaches(&other) || inside(&other) && reaches(&one))
    })
}

/// The frame addresses a pointer is computed from.
struct Bases {
    at: BTreeSet<Address>,
    /// It is not one of them, but steps from one.
    stepped: bool,
}

/// The frame addresses `pointer` starts from, through the steps a loop takes it.
fn bases(fd: &Funcdata, pointer: VarnodeId) -> Bases {
    let mut found = Bases { at: BTreeSet::new(), stepped: false };
    let mut left = vec![pointer];
    let mut seen: BTreeSet<VarnodeId> = left.iter().copied().collect();
    while let Some(value) = left.pop() {
        if let Some(at) = frame_address(fd, value) {
            found.at.insert(at);
            continue;
        }
        let Some(def) = fd.vbank().get(value).and_then(|v| v.get_def()).and_then(|def| fd.obank().get(def)) else { continue };
        let inputs = match def.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST | OpCode::CPUI_INDIRECT => 1,
            OpCode::CPUI_MULTIEQUAL => def.num_input(),
            OpCode::CPUI_PTRADD | OpCode::CPUI_PTRSUB => {
                found.stepped = true;
                1
            }
            OpCode::CPUI_INT_ADD => {
                found.stepped = true;
                2
            }
            _ => continue,
        };
        left.extend((0..inputs).filter_map(|slot| def.get_in(slot)).filter(|&input| seen.insert(input)));
    }
    found
}

/// The frame address `value` is, where its own expression says so.
fn frame_address(fd: &Funcdata, value: VarnodeId) -> Option<Address> {
    let (mut value, mut offset) = (value, 0i64);
    loop {
        let def = fd.obank().get(fd.vbank().get(value)?.get_def()?)?;
        let constant = |slot| fd.vbank().get(def.get_in(slot)?).filter(|v| v.is_constant()).map(|v| {
            kuna_base::address::sign_extend(v.get_offset() as i64, v.get_size() * 8 - 1) // cast: a two's complement constant
        });
        match def.code() {
            OpCode::CPUI_COPY | OpCode::CPUI_CAST => {}
            OpCode::CPUI_PTRSUB => match fd.resolve_spacebase_ref_addr(def.get_in(1)?) {
                Some(base) => return Some(&base + offset),
                None => offset = offset.wrapping_add(constant(1)?),
            },
            OpCode::CPUI_PTRADD => offset = offset.wrapping_add(constant(1)?.wrapping_mul(constant(2)?)),
            OpCode::CPUI_INT_ADD => offset = offset.wrapping_add(constant(1)?),
            _ => return None,
        }
        value = def.get_in(0)?;
    }
}

/// How an indexed frame address keeps a stack local from giving up bytes.
pub enum Indexed {
    /// The local is part of the index: the extent of the buffer comes from its values.
    By,
    /// The index leaves the one element at the address, for the locals after it.
    Past(Address),
}

/// Does `fd` index a frame address by the local at `[addr, addr + size)`, or past an object of
/// one element below it?
pub fn indexed(fd: &Funcdata, addr: &Address, size: int4) -> Option<Indexed> {
    let storage = fd.get_scope_local()?.named_symbol_storage();
    let extent = |at: &Address| storage.iter().find(|(_, start, width, _)| holds(start, *width, at)).map_or(0, |(_, _, width, _)| *width);
    let mut found = None;
    for (address, base) in frame_addresses(fd) {
        let below = base.get_space().map(|space| space.get_index()) == addr.get_space().map(|space| space.get_index())
            && base.get_offset() < addr.get_offset();
        let mut addresses = vec![address];
        let mut seen: BTreeSet<VarnodeId> = addresses.iter().copied().collect();
        while let Some(address) = addresses.pop() {
            let Some(value) = fd.vbank().get(address) else { continue };
            let pointee = value.get_type().get_ptr_to().map_or(1, |to| to.get_size());
            for reader in value.descend_iter() {
                let Some(read) = fd.obank().get(reader) else { continue };
                let step = match read.code() {
                    OpCode::CPUI_COPY | OpCode::CPUI_CAST => {
                        addresses.extend(read.get_out().filter(|&out| seen.insert(out)));
                        continue;
                    }
                    // A pointer that walks the frame.
                    OpCode::CPUI_MULTIEQUAL => pointee,
                    OpCode::CPUI_PTRADD => read.get_in(2).and_then(|by| fd.vbank().get(by)).map_or(1, |by| by.get_offset() as int4), // cast: an element size
                    OpCode::CPUI_INT_ADD => 1,
                    _ => continue,
                };
                if read.code() != OpCode::CPUI_MULTIEQUAL {
                    let slot = usize::from(read.get_in(0) == Some(address)) as int4; // cast: 0 or 1
                    let Some(index) = read.get_in(slot).filter(|&by| fd.vbank().get(by).is_some_and(|v| !v.is_constant())) else { continue };
                    if reads(fd, index, &|at| holds(addr, size, at)) {
                        return Some(Indexed::By);
                    }
                }
                if below && extent(&base) <= step {
                    found = Some(Indexed::Past(base.clone()));
                }
            }
        }
    }
    found
}

/// Is `value` computed, within its own expression, from storage `inside` accepts?
fn reads(fd: &Funcdata, value: VarnodeId, inside: &dyn Fn(&Address) -> bool) -> bool {
    let mut left = vec![value];
    let mut seen: BTreeSet<VarnodeId> = left.iter().copied().collect();
    while let Some(at) = left.pop() {
        let Some(v) = fd.vbank().get(at) else { continue };
        if inside(v.get_addr()) {
            return true;
        }
        let Some(def) = v.get_def().and_then(|def| fd.obank().get(def)) else { continue };
        if def.is_marker() || def.is_call() || def.code() == OpCode::CPUI_LOAD {
            continue;
        }
        left.extend((0..def.num_input()).filter_map(|slot| def.get_in(slot)).filter(|&input| seen.insert(input)));
    }
    false
}

/// Do `one` and `other` lie on the two sides of a resized local's end, so that joining them
/// would undo the cut there?
pub(crate) fn separates(fd: &Funcdata, one: VarnodeId, other: VarnodeId) -> bool {
    let resized = &fd.kuna_prior_names().resized;
    if resized.is_empty() {
        return false;
    }
    let Some((one, other)) = fd.vbank().get(one).zip(fd.vbank().get(other)) else { return false };
    let (one, other) = (one.get_addr(), other.get_addr());
    one.get_space().map(|space| space.get_index()) == other.get_space().map(|space| space.get_index())
        && resized.iter().any(|(at, size)| {
            let upper = if one.get_offset() > other.get_offset() { one } else { other };
            *upper == *at || *upper == at + i64::from(*size)
        })
}

/// Where to cut the stack range `[addr, addr + size)`, as ascending offsets into it. Nowhere
/// unless a resized local starts or ends inside it. `all` keeps the end of every access, as
/// upstream's refinement does where nothing covers the range.
pub(super) fn cuts(
    fd: &Funcdata, addr: &Address, size: int4, all: bool, accesses: [&[VarnodeId]; 3],
) -> Vec<int4> {
    let resized = &fd.kuna_prior_names().resized;
    let Some(space) = addr.get_space().filter(|_| !resized.is_empty()) else { return Vec::new() };
    let size = i64::from(size);
    let relative = |offset: u64| kuna_base::address::sign_extend(
        space.wrap_offset(offset.wrapping_sub(addr.get_offset())) as i64, // cast: a two's complement distance
        space.get_addr_size() as int4 * 8 - 1,
    );
    let locals: Vec<(i64, i64)> = resized
        .iter()
        .filter(|(at, _)| at.get_space().is_some_and(|other| other.get_index() == space.get_index()))
        .map(|(at, width)| (relative(at.get_offset()), relative(at.get_offset()) + i64::from(*width)))
        .collect();
    let mut cuts: Vec<i64> =
        locals.iter().flat_map(|&(start, end)| [start, end]).filter(|cut| (1..size).contains(cut)).collect();
    if cuts.is_empty() {
        return Vec::new();
    }
    let ends = cuts.clone();
    let spans: Vec<(i64, i64)> = accesses
        .into_iter()
        .flatten()
        .filter_map(|&vn| fd.vbank().get(vn))
        .map(|v| (relative(v.get_addr().get_offset()), relative(v.get_addr().get_offset()) + i64::from(v.get_size())))
        .filter(|&(start, end)| end - start < size)
        .collect();
    let within = |cut: i64| locals.iter().any(|&(start, end)| start < cut && cut < end);
    // An access that a local's end cuts reaches from that end to its own.
    let crossed = |cut: i64| {
        let low = ends.iter().copied().filter(|&at| at <= cut).max().unwrap_or(0);
        let high = ends.iter().copied().filter(|&at| at >= cut).min().unwrap_or(size);
        spans.iter().any(|&(start, end)| start.max(low) < cut && cut < end.min(high))
    };
    cuts.extend(
        spans.iter().flat_map(|&(start, end)| [start, end])
            .filter(|&cut| (1..size).contains(&cut) && (all || !within(cut) && !crossed(cut))),
    );
    cuts.sort_unstable();
    cuts.dedup();
    let edges: Vec<i64> = std::iter::once(0).chain(cuts.iter().copied()).chain([size]).collect();
    for pair in edges.windows(2) {
        let (mut at, end) = (pair[0], pair[1]);
        if (end - at).count_ones() == 1 || locals.iter().any(|&(start, stop)| start < end && at < stop) {
            continue;
        }
        while at < end {
            let place = addr.get_offset().wrapping_add(at as u64); // cast: an offset into the range
            let aligned = 1i64 << place.trailing_zeros().min(3);
            at += (0..4).rev().map(|power| 1i64 << power).find(|&step| step <= aligned && step <= end - at).unwrap_or(1);
            if at < end {
                cuts.push(at);
            }
        }
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts.into_iter().map(|cut| cut as int4).collect() // cast: below the range's size
}
