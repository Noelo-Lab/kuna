//! (kuna `vftableshape`) What ties an object to a recovered vftable: the record
//! each table is typed with, the methods only it reaches, and the functions
//! that leave its address in the object they are passed
//! ([`kuna_decomp::kuna_vftabletype`] reads them).
//!
//! A method is a table's own when every word of the image holding its address
//! is a slot of that table, no instruction names it and it is not exported: then it runs only when
//! a virtual call dispatches through the table, on an object that holds it. An
//! overridden or inherited method sits in several tables, `/OPT:ICF` folds equal
//! methods of unrelated classes into one, and a derived class's method calls
//! its base's directly, so any other word or instruction leaves only what all
//! of them share: the first parameter points at a vftable with at least the
//! slots of the shortest table holding the method. Under the Itanium ABI a
//! method returning by value is passed its result slot first, so there a method
//! that returns its first parameter or reaches its second ties nothing.
//!
//! A function installs a table when its last store into its `this`'s first word
//! is the table's address, no conditional branch comes before that store, and
//! nothing it calls afterwards with the same `this` stores there in turn (a
//! destructor hands the object to its base's).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use kuna_decomp::dtype::{type_metatype, Datatype, TypeField};
use kuna_decomp::kuna_vftabletype::{slot_field, table_record, Method, VftableTypes, ANY_TABLE};
use object::read::{Object, ObjectSection};

use super::kuna_itaniumctors::{hex_literals, Stored, Walk, Walker};
use super::kuna_vftableshape::{table_name, Table, MAX_INSNS};
use super::vftable::TextRanges;
use crate::listing::Listing;
use crate::pass::{AnalysisOutput, TypedDataFact};

pub(super) fn emit(
    walker: &Walker,
    listing: &Listing,
    refs: &BTreeMap<u64, BTreeSet<u64>>,
    kept: &[&Table],
    ptr: u64,
    itanium: bool,
    out: &mut AnalysisOutput,
) {
    let Some(this) = walker.this_storage() else { return };
    let inside = kept.iter().flat_map(|t| (1..t.slots.len() as u64).map(|i| t.base + i * ptr));
    let named = named(walker, listing, inside.chain(kept.iter().flat_map(|t| t.slots.iter().copied())).collect(), ptr);
    let all: BTreeSet<u64> = named.code.iter().copied().chain(named.data.iter().map(|d| d.1)).collect();
    let bounded: Vec<Table> = kept.iter().map(|t| bounded(t, &all, ptr)).collect();
    let kept: Vec<&Table> = bounded.iter().collect();
    let longest = kept.iter().map(|t| t.slots.len()).max().unwrap_or(0);
    if record(walker, ANY_TABLE, longest, ptr).is_none() {
        return;
    }
    let mut tables: BTreeMap<u64, usize> = BTreeMap::new();
    for t in &kept {
        let Some(type_) = record(walker, &table_record(t.base), t.slots.len(), ptr) else { continue };
        out.typed_data.push(TypedDataFact { addr: t.base, name: table_name(t.base), type_ });
        tables.insert(t.base, t.slots.len());
    }
    let owner_of: HashMap<u64, (usize, bool)> = HashMap::new();
    let walk = |f: u64| walker.walk(f, &owner_of, MAX_INSNS);
    let mut methods = methods(&kept, &elsewhere(&named, &kept, ptr));
    if itanium {
        methods.retain(|&f, _| {
            let w = walk(f);
            !w.returns_this && !w.via_second
        });
    }
    let candidates: BTreeMap<u64, Walk> = refs.values().flatten().map(|&f| (f, walk(f))).collect();
    let installers = installers(&candidates, &tables);
    out.vftables = Some(Rc::new(VftableTypes { this: Some(this), tables, methods, installers }));
}

/// The addresses of interest an image names.
struct Named {
    /// Those an instruction names, decoded or not, or the image exports.
    code: BTreeSet<u64>,
    /// Each word of data that holds one, and the one it holds.
    data: Vec<(u64, u64)>,
}

/// Where the image names one of `wanted`. Code the Listing did not decode
/// counts: four bytes that read as one of them, absolute or relative to their
/// own end, are taken for an operand, which can only leave a table or a method
/// with less to say.
fn named(walker: &Walker, listing: &Listing, wanted: HashSet<u64>, ptr: u64) -> Named {
    let mut out = Named { code: BTreeSet::new(), data: Vec::new() };
    for (_, insn) in listing.instructions() {
        out.code.extend(hex_literals(&insn.operands).filter(|x| wanted.contains(x)));
    }
    // Another module may call an exported method on an object of a class of its own.
    out.code.extend(walker.ctx.file.exports().unwrap_or_default().iter().map(|e| e.address()).filter(|a| wanted.contains(a)));
    let text = TextRanges::new(walker.ctx.file);
    for sec in walker.ctx.file.sections() {
        let Ok(data) = sec.data() else { continue };
        let base = sec.address();
        for (i, w) in data.chunks_exact(ptr as usize).enumerate() {
            let v = w.iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b));
            if wanted.contains(&v) {
                out.data.push((base.wrapping_add(i as u64 * ptr), v));
            }
        }
        if !text.contains(base) {
            continue;
        }
        for (i, w) in data.windows(4).enumerate() {
            let v = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
            let relative = base.wrapping_add(i as u64 + 4).wrapping_add_signed(i64::from(v as i32));
            out.code.extend([u64::from(v), relative].into_iter().filter(|x| wanted.contains(x)));
        }
    }
    out
}

/// `table` up to the first slot after its start that something names: another
/// table starts there, which the Listing never saw stored.
fn bounded(table: &Table, named: &BTreeSet<u64>, ptr: u64) -> Table {
    let inside = table.base + 1..table.base + table.slots.len() as u64 * ptr;
    let slots = named.range(inside).next().map_or(table.slots.len(), |n| ((n - table.base) / ptr) as usize);
    Table { base: table.base, slots: table.slots[..slots].to_vec() }
}

/// The slot targets of `kept` that something but a slot of a kept table names:
/// a pointer anywhere else in the image, or an instruction.
fn elsewhere(named: &Named, kept: &[&Table], ptr: u64) -> BTreeSet<u64> {
    let spans: BTreeMap<u64, u64> = kept.iter().map(|t| (t.base, t.base + t.slots.len() as u64 * ptr)).collect();
    let in_slot = |at: u64| spans.range(..=at).next_back().is_some_and(|(_, &end)| at < end);
    let data = named.data.iter().filter(|(at, _)| !in_slot(*at)).map(|d| d.1);
    data.chain(named.code.iter().copied()).collect()
}

/// Each slot target, with its one table or the shortest of several.
fn methods(kept: &[&Table], elsewhere: &BTreeSet<u64>) -> BTreeMap<u64, Method> {
    let mut out: BTreeMap<u64, Method> = BTreeMap::new();
    for t in kept {
        for &f in &t.slots {
            let own = Method { table: Some(t.base).filter(|_| !elsewhere.contains(&f)), slots: t.slots.len() };
            out.entry(f)
                .and_modify(|m| {
                    m.table = m.table.filter(|_| m.table == own.table);
                    m.slots = m.slots.min(own.slots);
                })
                .or_insert(own);
        }
    }
    out
}

/// The functions that leave a table's address in the object they are passed.
fn installers(candidates: &BTreeMap<u64, Walk>, tables: &BTreeMap<u64, usize>) -> BTreeMap<u64, u64> {
    candidates
        .iter()
        .filter_map(|(&f, w)| {
            let Some((Stored::Addr(table), false)) = w.head else { return None };
            let handed_on = w.passed_on.iter().chain(&w.tail).any(|g| candidates.get(g).is_none_or(|w| w.head.is_some()) && candidates.contains_key(g));
            (tables.contains_key(&table) && !handed_on).then_some((f, table))
        })
        .collect()
}

/// The structure `name`: a code pointer per slot, each named for its offset.
fn record(walker: &Walker, name: &str, slots: usize, ptr: u64) -> Option<Rc<Datatype>> {
    let types = walker.ctx.arch.types();
    let shell = match types.find_by_name(name).ok().flatten() {
        Some(t) if t.get_metatype() == type_metatype::TYPE_STRUCT && t.is_incomplete() => t,
        Some(_) => return None,
        None => types.kuna_declare_record(name, false).ok()?,
    };
    let (_, word_size) = walker.ctx.arch.data_org();
    let slot = types.get_type_pointer(ptr as i32, types.get_type_code().ok()?, word_size).ok()?;
    let size = i32::try_from(slots as u64 * ptr).ok()?;
    let fields = (0..size)
        .step_by(ptr as usize)
        .map(|o| TypeField::new(o, o, slot_field(o as u64), Rc::clone(&slot)))
        .collect();
    types.set_fields_struct_raw(&shell, fields, Vec::new(), size, ptr as i32, 0).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(base: u64, slots: &[u64]) -> Table {
        Table { base, slots: slots.to_vec() }
    }

    #[test]
    fn a_table_stops_where_something_names_a_slot() {
        let t = table(0x8000, &[1, 2, 3, 4]);
        assert_eq!(bounded(&t, &BTreeSet::from([0x8000, 0x8020]), 8), t);
        assert_eq!(bounded(&t, &BTreeSet::from([0x8000, 0x8010]), 8), table(0x8000, &[1, 2]));
    }

    #[test]
    fn a_method_of_one_table_has_it() {
        let (a, b) = (table(0x8000, &[1, 2, 3]), table(0x8018, &[1, 4]));
        let got = methods(&[&a, &b], &BTreeSet::from([3]));
        assert_eq!(got[&1], Method { table: None, slots: 2 }, "inherited, or folded");
        assert_eq!(got[&2], Method { table: Some(0x8000), slots: 3 });
        assert_eq!(got[&3], Method { table: None, slots: 3 }, "called directly");
        assert_eq!(got[&4], Method { table: Some(0x8018), slots: 2 });
    }

    #[test]
    fn a_pointer_outside_every_kept_slot_counts() {
        let t = table(0x8000, &[1, 2]);
        let named = Named { code: BTreeSet::from([5]), data: vec![(0x8000, 1), (0x8008, 2), (0x8010, 2)] };
        assert_eq!(elsewhere(&named, &[&t], 8), BTreeSet::from([2, 5]));
    }

    #[test]
    fn the_last_store_into_the_first_word_installs() {
        let walk = |head, passed_on: &[u64]| Walk { head, passed_on: passed_on.to_vec(), ..Walk::default() };
        let of = |w: Walk, callee: Walk| {
            let all = BTreeMap::from([(0x10, w), (0x20, callee)]);
            installers(&all, &BTreeMap::from([(0x8000, 3), (0x9000, 3)])).get(&0x10).copied()
        };
        let base = || walk(Some((Stored::Addr(0x9000), false)), &[]);
        assert_eq!(of(walk(Some((Stored::Addr(0x8000), false)), &[]), base()), Some(0x8000));
        assert_eq!(of(walk(Some((Stored::Addr(0x8000), true)), &[]), base()), None, "on one branch only");
        assert_eq!(of(walk(Some((Stored::Addr(0x7000), false)), &[]), base()), None, "not a table");
        assert_eq!(of(walk(Some((Stored::Other, false)), &[]), base()), None);
        assert_eq!(of(walk(Some((Stored::Addr(0x8000), false)), &[0x20]), base()), None, "the base's destructor runs last");
        assert_eq!(of(walk(Some((Stored::Addr(0x8000), false)), &[0x20]), walk(None, &[])), Some(0x8000));
    }
}
