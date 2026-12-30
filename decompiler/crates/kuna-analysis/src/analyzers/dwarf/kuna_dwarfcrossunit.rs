//! (kuna `dwarfcrossunit`) Types that another unit holds.
//!
//! A `DW_AT_type` can refer to a DIE outside its own unit. Link-time optimization
//! keeps one copy of a type several units use and refers to it by its
//! `.debug_info` offset (`DW_FORM_ref_addr`); `-fdebug-types-section` gives a type
//! a unit of its own and refers to it by signature (`DW_FORM_ref_sig8`), directly
//! or through a declaration whose `DW_AT_signature` names it. DWARF gives an ABSENT
//! `DW_AT_type` the meaning `void`, so a reference this pass does not follow must
//! never look like an absent one: a function that returns `int` would be declared
//! `void`, its result deleted as unused, and a struct would lose the member.
//!
//! A unit's snapshot is keyed by unit offset. A DIE outside it is keyed by its
//! section offset with [`OUTSIDE`] set, so both live in one map and every type
//! arm follows either kind of reference alike. Only the types a unit refers to are
//! read, with everything they refer to in turn, and each is read once: [`Units`]
//! hands the same outside DIEs to every unit. A reference that cannot be followed
//! (a signature no unit has, a supplementary file) is keyed [`UNREADABLE`], which
//! no DIE is: the type is unknown, and a return is recovered from the code.
//!
//! The file is not trusted, so what is read and held stays in proportion to its
//! size. A type is read with everything under it, and then the types around it
//! are read in the same way: once a unit was read [`READS`] times over, no more of
//! it is. Each abbreviation table is held once, and one that overlaps another is
//! refused ([`Units::table`]). A type past either bound is unknown, as is one
//! whose reference points into the middle of a DIE.

use std::collections::BTreeMap;
use std::sync::Arc;

use gimli::{Reader as _, Section as _};

use super::{kuna_dwarfbyref::ArgumentAbi, qualifier_chain, snapshot_entries, DieSnap, Reader};

/// Set in the key of a DIE outside the unit; the rest is its section offset.
const OUTSIDE: usize = 1 << (usize::BITS - 1);
/// Also set where that section is DWARF 4's `.debug_types`.
const TYPES_SECTION: usize = OUTSIDE >> 1;
/// The key of a type reference that cannot be followed.
pub(super) const UNREADABLE: usize = usize::MAX;
/// How many times over the types of one unit are read. A DIE is read at most once
/// for itself and once for each type around it, so a unit whose types nest less
/// deep than this never reaches it.
const READS: usize = 8;

/// The key of the type `value` refers to from `unit`. A signature is keyed
/// [`UNREADABLE`] until [`Units::enter`] finds the unit it names.
pub(super) fn type_key(
    value: &gimli::AttributeValue<Reader<'_>>,
    unit: &gimli::Unit<Reader<'_>>,
) -> usize {
    match value {
        gimli::AttributeValue::UnitRef(offset) => offset.0,
        gimli::AttributeValue::DebugInfoRef(offset) => match offset.to_unit_offset(&unit.header) {
            Some(offset) => offset.0,
            None if offset.0 < TYPES_SECTION => OUTSIDE | offset.0,
            None => UNREADABLE,
        },
        _ => UNREADABLE,
    }
}

/// The keys of the DIEs of the unit itself.
pub(super) fn own(dies: &BTreeMap<usize, DieSnap>) -> impl Iterator<Item = (&usize, &DieSnap)> {
    dies.range(..OUTSIDE)
}

/// A unit that holds a type another one refers to.
struct Holder<'a> {
    unit: gimli::Unit<Reader<'a>>,
    language: Option<gimli::DwLang>,
    /// Where its DIEs start, in order, each with the innermost namespace, class,
    /// struct or union that holds and names it.
    starts: Vec<(usize, Option<usize>)>,
    /// How many DIEs may still be read from it.
    left: usize,
}

/// The units of a file, and the DIEs read so far for units that do not hold them.
pub(super) struct Units<'a> {
    /// By the key of the unit's start.
    headers: BTreeMap<usize, gimli::UnitHeader<Reader<'a>>>,
    /// The key of the type each type unit is for.
    signatures: BTreeMap<u64, usize>,
    holders: BTreeMap<usize, Option<Holder<'a>>>,
    /// The abbreviation tables of the holders, by offset.
    tables: BTreeMap<usize, Option<Arc<gimli::Abbreviations>>>,
    /// The bytes of `.debug_abbrev` that no table held has taken.
    unclaimed: usize,
    outside: BTreeMap<usize, DieSnap>,
    abi: ArgumentAbi,
    complex_max_size: i32,
}

impl<'a> Units<'a> {
    pub(super) fn new(
        dwarf: &gimli::Dwarf<Reader<'a>>,
        abi: ArgumentAbi,
        complex_max_size: i32,
    ) -> Self {
        let mut units = Units {
            headers: BTreeMap::new(),
            signatures: BTreeMap::new(),
            holders: BTreeMap::new(),
            tables: BTreeMap::new(),
            unclaimed: dwarf.debug_abbrev.reader().len(),
            outside: BTreeMap::new(),
            abi,
            complex_max_size,
        };
        let mut info = dwarf.units();
        while let Ok(Some(header)) = info.next() {
            if let Some(offset) = header.debug_info_offset() {
                units.add(OUTSIDE, offset.0, header);
            }
        }
        let mut types = dwarf.type_units();
        while let Ok(Some(header)) = types.next() {
            if let Some(offset) = header.debug_types_offset() {
                units.add(OUTSIDE | TYPES_SECTION, offset.0, header);
            }
        }
        units
    }

    fn add(&mut self, section: usize, offset: usize, header: gimli::UnitHeader<Reader<'a>>) {
        if offset >= TYPES_SECTION {
            return;
        }
        let start = section | offset;
        if let gimli::UnitType::Type { type_signature, type_offset } = header.type_() {
            self.signatures.entry(type_signature.0).or_insert(start.saturating_add(type_offset.0));
        }
        self.headers.insert(start, header);
    }

    /// The snapshot `dies` of a unit, with every outside DIE its types refer to.
    /// Hand the map back to [`Self::leave`] before the next unit.
    pub(super) fn enter(
        &mut self,
        dwarf: &gimli::Dwarf<Reader<'a>>,
        mut dies: BTreeMap<usize, DieSnap>,
    ) -> BTreeMap<usize, DieSnap> {
        let mut wanted: Vec<usize> =
            dies.values_mut().filter_map(|die| self.follow(die)).filter(|key| *key >= OUTSIDE).collect();
        if wanted.is_empty() {
            return dies;
        }
        let mut changed: Vec<usize> = dies.keys().copied().collect();
        let mut all = std::mem::take(&mut self.outside);
        all.extend(dies);
        while let Some(key) = wanted.pop() {
            if key == UNREADABLE || all.contains_key(&key) {
                continue;
            }
            for (key, mut die) in self.read(dwarf, key) {
                wanted.extend(self.follow(&mut die));
                wanted.extend(die.parent.filter(|_| die.depth == 1));
                // The declaration's scope names a type GCC defines at the unit's top level.
                wanted.extend(die.origin_ref.filter(|_| die.depth == 1 && die.origin_is_spec));
                all.insert(key, die);
                changed.push(key);
            }
        }
        define(&mut all, &changed);
        all
    }

    /// The unit's own DIEs again, keeping the outside ones for the next unit.
    pub(super) fn leave(&mut self, mut dies: BTreeMap<usize, DieSnap>) -> BTreeMap<usize, DieSnap> {
        if dies.last_key_value().map_or(true, |(key, _)| *key < OUTSIDE) {
            return dies;
        }
        let mut own = Vec::new();
        while let Some(first) = dies.first_entry() {
            if *first.key() >= OUTSIDE {
                break;
            }
            own.push(first.remove_entry());
        }
        self.outside = dies;
        own.into_iter().collect()
    }

    /// The key of the type `die` refers to, its signature looked up. For a
    /// declaration that names its definition by signature, the definition.
    fn follow(&self, die: &mut DieSnap) -> Option<usize> {
        if let Some(signature) = die.type_signature {
            die.type_ref = Some(self.signatures.get(&signature).copied().unwrap_or(UNREADABLE));
        }
        die.type_ref
    }

    /// The abbreviation table of a unit, one copy for all the units that share it.
    /// Tables that do not overlap are together no longer than their section, so a
    /// table there is no room left for is refused: a file whose units each start at
    /// another entry of one long table would have a copy held for each.
    fn table(
        &mut self,
        dwarf: &gimli::Dwarf<Reader<'a>>,
        header: &gimli::UnitHeader<Reader<'a>>,
    ) -> Option<Arc<gimli::Abbreviations>> {
        let offset = header.debug_abbrev_offset().0;
        if let Some(table) = self.tables.get(&offset) {
            return table.clone();
        }
        let left = table_length(*dwarf.debug_abbrev.reader(), offset)
            .and_then(|length| self.unclaimed.checked_sub(length));
        let table = left.and_then(|left| {
            self.unclaimed = left;
            dwarf.abbreviations(header).ok()
        });
        self.tables.insert(offset, table.clone());
        table
    }

    /// The DIE at `key` and those under it, less the functions a class declares.
    /// Its parent is the scope that names it. A namespace is read alone.
    fn read(&mut self, dwarf: &gimli::Dwarf<Reader<'a>>, key: usize) -> Vec<(usize, DieSnap)> {
        let Some((&start, header)) = self.headers.range(..=key).next_back() else { return Vec::new() };
        let header = *header;
        let table = self.table(dwarf, &header);
        let holder = self
            .holders
            .entry(start)
            .or_insert_with(|| table.and_then(|table| Holder::new(dwarf, header, table)));
        let Some(holder) = holder.as_mut().filter(|holder| holder.left > 0) else { return Vec::new() };
        let offset = gimli::UnitOffset(key - start);
        let Ok(at) = holder.starts.binary_search_by_key(&offset.0, |(start, _)| *start) else {
            return Vec::new();
        };
        let Ok(root) = holder.unit.entry(offset) else { return Vec::new() };
        let alone = root.tag() == gimli::DW_TAG_namespace;
        if holds_code(root.tag()) {
            return Vec::new();
        }
        let Ok(cursor) = holder.unit.entries_at_offset(offset) else { return Vec::new() };
        let (dies, _) = snapshot_entries(
            dwarf,
            &holder.unit,
            cursor,
            Some(super::Subtree { language: holder.language, alone }),
            self.abi,
            None,
        );
        holder.left = holder.left.saturating_sub(dies.len());
        let outside = |key: usize| if key >= OUTSIDE { key } else { start + key };
        let scope = holder.starts[at].1.map(outside);
        let mut hidden = None;
        let mut read = Vec::with_capacity(dies.len());
        for (offset, mut die) in dies {
            if hidden.is_some_and(|depth| die.depth > depth) {
                continue;
            }
            hidden = (die.tag == gimli::DW_TAG_subprogram).then_some(die.depth);
            if hidden.is_some() {
                continue;
            }
            die.complex_max_size = self.complex_max_size;
            die.type_ref = die.type_ref.map(outside);
            die.discr_ref = die.discr_ref.map(outside);
            die.origin_ref = die.origin_ref.map(outside);
            die.parent = die.parent.map(outside).or(scope);
            die.children.iter_mut().for_each(|child| *child = outside(*child));
            read.push((outside(offset), die));
        }
        read
    }
}

/// How many bytes the abbreviation table at `offset` of `section` takes.
fn table_length(mut section: Reader<'_>, offset: usize) -> Option<usize> {
    section.skip(offset).ok()?;
    let from = section.len();
    while !section.is_empty() && section.read_uleb128().ok()? != 0 {
        let _tag = section.read_uleb128().ok()?;
        let _children = section.read_u8().ok()?;
        loop {
            let (name, form) = (section.read_uleb128().ok()?, section.read_uleb128().ok()?);
            if form == u64::from(gimli::DW_FORM_implicit_const.0) {
                section.read_sleb128().ok()?;
            }
            if name == 0 {
                break;
            }
        }
    }
    Some(from - section.len())
}

/// Whether `die` is a declaration whose `DW_AT_signature` names its definition.
fn declares(die: &DieSnap) -> bool {
    die.type_signature.is_some() && !die.has_type_attribute
}

/// Make each of the DIEs `changed` that refers to such a declaration refer to the
/// definition, and give a declaration with no name the definition's. Where no unit
/// has the definition, a DIE that holds such a type by value holds an unknown one:
/// its size would be made up. A pointer needs the declaration's name alone.
fn define(dies: &mut BTreeMap<usize, DieSnap>, changed: &[usize]) {
    for key in changed {
        let Some(die) = dies.get(key) else { continue };
        let Some(target) = die.type_ref.and_then(|target| dies.get(&target)) else { continue };
        let (definition, name) = if declares(die) {
            (die.type_ref, if die.name.is_empty() { &target.name } else { &die.name }.clone())
        } else if declares(target) && target.type_ref != Some(UNREADABLE) {
            (target.type_ref, die.name.clone())
        } else if !points_or_qualifies(die.tag)
            && qualifier_chain(target, dies).last().is_some_and(|ty| declares(ty) && ty.type_ref == Some(UNREADABLE))
        {
            (Some(UNREADABLE), die.name.clone())
        } else {
            continue;
        };
        if let Some(die) = dies.get_mut(key) {
            die.type_ref = definition;
            die.name = name;
        }
    }
}

/// Whether a DIE of this tag is a pointer or a reference to a type, or another
/// name or a qualifier of it.
fn points_or_qualifies(tag: gimli::DwTag) -> bool {
    matches!(
        tag,
        gimli::DW_TAG_pointer_type
            | gimli::DW_TAG_reference_type
            | gimli::DW_TAG_rvalue_reference_type
            | gimli::DW_TAG_typedef
            | gimli::DW_TAG_const_type
            | gimli::DW_TAG_volatile_type
            | gimli::DW_TAG_restrict_type
    )
}

/// Whether a DIE of this tag holds a unit's code or the unit, so it is no type.
fn holds_code(tag: gimli::DwTag) -> bool {
    matches!(
        tag,
        gimli::DW_TAG_compile_unit
            | gimli::DW_TAG_partial_unit
            | gimli::DW_TAG_type_unit
            | gimli::DW_TAG_skeleton_unit
            | gimli::DW_TAG_module
            | gimli::DW_TAG_subprogram
            | gimli::DW_TAG_inlined_subroutine
            | gimli::DW_TAG_lexical_block
    )
}

impl<'a> Holder<'a> {
    fn new(
        dwarf: &gimli::Dwarf<Reader<'a>>,
        header: gimli::UnitHeader<Reader<'a>>,
        table: Arc<gimli::Abbreviations>,
    ) -> Option<Self> {
        let mut unit = gimli::Unit::new_with_abbreviations(dwarf, header, table).ok()?;
        // Units share one line program too, and no type needs it.
        unit.line_program = None;
        let mut language = None;
        let mut starts = Vec::new();
        let mut open: Vec<(isize, usize)> = Vec::new();
        let mut cursor = unit.entries();
        while let Ok(Some(entry)) = cursor.next_dfs() {
            let (offset, depth) = (entry.offset().0, entry.depth());
            if depth == 0 {
                if let Some(gimli::AttributeValue::Language(value)) = entry.attr_value(gimli::DW_AT_language) {
                    language = Some(value);
                }
            }
            while open.pop_if(|(outer, _)| *outer >= depth).is_some() {}
            starts.push((offset, open.last().map(|(_, scope)| *scope)));
            if entry.has_children()
                && matches!(
                    entry.tag(),
                    gimli::DW_TAG_namespace
                        | gimli::DW_TAG_class_type
                        | gimli::DW_TAG_structure_type
                        | gimli::DW_TAG_union_type
                )
            {
                open.push((depth, offset));
            }
        }
        let left = READS * starts.len();
        Some(Holder { unit, language, starts, left })
    }
}

#[cfg(test)]
mod tests {
    use kuna_decomp::dtype::{type_metatype, TypeFactory, TypeFactoryImpl};

    use super::super::{build_pieces, snapshot_unit};
    use super::*;

    fn leb(bytes: &mut Vec<u8>, mut value: u64) {
        while value > 0x7f {
            bytes.push(value as u8 | 0x80);
            value >>= 7;
        }
        bytes.push(value as u8);
    }

    fn abbreviation(
        bytes: &mut Vec<u8>,
        code: u64,
        tag: gimli::DwTag,
        children: bool,
        attributes: &[(gimli::DwAt, gimli::DwForm)],
    ) {
        leb(bytes, code);
        leb(bytes, tag.0.into());
        bytes.push(children.into());
        for (attribute, form) in attributes {
            leb(bytes, attribute.0.into());
            leb(bytes, form.0.into());
        }
        bytes.extend([0, 0]);
    }

    /// A table with a unit (1), a function whose type is an offset (2), a struct (3)
    /// and an integer (4).
    fn abbreviations() -> Vec<u8> {
        let mut table = Vec::new();
        let function = [(gimli::DW_AT_name, gimli::DW_FORM_string), (gimli::DW_AT_type, gimli::DW_FORM_ref_addr)];
        let integer = [(gimli::DW_AT_byte_size, gimli::DW_FORM_data1), (gimli::DW_AT_encoding, gimli::DW_FORM_data1)];
        abbreviation(&mut table, 1, gimli::DW_TAG_compile_unit, true, &[]);
        abbreviation(&mut table, 2, gimli::DW_TAG_subprogram, false, &function);
        abbreviation(&mut table, 3, gimli::DW_TAG_structure_type, true, &[]);
        abbreviation(&mut table, 4, gimli::DW_TAG_base_type, false, &integer);
        table.push(0);
        table
    }

    /// A function of [`abbreviations`] whose type is at `to` of `.debug_info`.
    fn function(name: &str, to: usize) -> Vec<u8> {
        [&[2][..], name.as_bytes(), &[0], &u32::try_from(to).unwrap().to_le_bytes()].concat()
    }

    /// A DWARF 4 unit of [`abbreviations`] at `table` that holds `dies`: 11 bytes
    /// of header, the unit's DIE, those and the end of its children.
    fn unit(table: u32, dies: &[u8]) -> Vec<u8> {
        let length = u32::try_from(7 + 1 + dies.len() + 1).unwrap();
        [&length.to_le_bytes()[..], &[4, 0], &table.to_le_bytes(), &[8, 1], dies, &[0]].concat()
    }

    fn sections<'a>(info: &'a [u8], abbrev: &'a [u8]) -> gimli::Dwarf<Reader<'a>> {
        gimli::Dwarf::load(|id| {
            let bytes: &[u8] = match id {
                gimli::SectionId::DebugInfo => info,
                gimli::SectionId::DebugAbbrev => abbrev,
                _ => &[],
            };
            Ok::<_, gimli::Error>(gimli::EndianSlice::new(bytes, gimli::RunTimeEndian::Little))
        })
        .unwrap()
    }

    /// The first unit's DIEs, with the outside ones they refer to.
    fn enter_first<'a>(dwarf: &gimli::Dwarf<Reader<'a>>, units: &mut Units<'a>) -> BTreeMap<usize, DieSnap> {
        let unit = dwarf.unit(dwarf.units().next().unwrap().unwrap()).unwrap();
        units.enter(dwarf, snapshot_unit(dwarf, &unit))
    }

    /// The type the function `name` returns, `None` where it is unknown.
    fn result(dies: &BTreeMap<usize, DieSnap>, name: &str) -> Option<type_metatype> {
        let types = TypeFactoryImpl::new();
        types.set_default_alignment_map();
        types.set_max_basetype_size(8);
        types.setup_sizes(Some(8), 8, 4);
        types.cache_core_types().unwrap();
        let sub = dies.values().find(|die| die.name == name).unwrap();
        build_pieces(name, sub, dies, &types, 1).unwrap().outtype.map(|ty| ty.get_metatype())
    }

    /// An offset no unit has, a signature no unit has and a type in a
    /// supplementary file each leave the result unknown. Only the function with no
    /// `DW_AT_type` is `void`.
    #[test]
    fn a_reference_that_cannot_be_followed_is_unknown_and_not_void() {
        let references = [
            ("offset", gimli::DW_FORM_ref_addr, 0x7000_u32.to_le_bytes().to_vec()),
            ("signature", gimli::DW_FORM_ref_sig8, 7_u64.to_le_bytes().to_vec()),
            ("supplement", gimli::DW_FORM_GNU_ref_alt, 0x10_u32.to_le_bytes().to_vec()),
        ];
        let mut abbrev = Vec::new();
        abbreviation(
            &mut abbrev,
            1,
            gimli::DW_TAG_compile_unit,
            true,
            &[(gimli::DW_AT_language, gimli::DW_FORM_data2)],
        );
        // DWARF 4: the length, the version, the abbreviations, the address size.
        let mut info = vec![0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 8, 1];
        info.extend(gimli::DW_LANG_C99.0.to_le_bytes());
        for (code, (name, form, value)) in (2..).zip(&references) {
            let attributes = [(gimli::DW_AT_name, gimli::DW_FORM_string), (gimli::DW_AT_type, *form)];
            abbreviation(&mut abbrev, code, gimli::DW_TAG_subprogram, false, &attributes);
            leb(&mut info, code);
            info.extend(name.as_bytes());
            info.push(0);
            info.extend(value);
        }
        let name = [(gimli::DW_AT_name, gimli::DW_FORM_string)];
        abbreviation(&mut abbrev, 5, gimli::DW_TAG_subprogram, false, &name);
        abbrev.push(0);
        info.extend(b"\x05nothing\0\0");
        let length = u32::try_from(info.len() - 4).unwrap();
        info[..4].copy_from_slice(&length.to_le_bytes());

        let dwarf = sections(&info, &abbrev);
        let mut units = Units::new(&dwarf, ArgumentAbi::default(), 0);
        let dies = enter_first(&dwarf, &mut units);
        for (name, ..) in &references {
            assert_eq!(result(&dies, name), None, "{name}");
        }
        assert_eq!(result(&dies, "nothing"), Some(type_metatype::TYPE_VOID));
        assert_eq!(units.leave(dies).len(), 5);
    }

    /// Only the innermost of 1,000 nested structs is referred to. Read with
    /// everything under it, then the struct around it and so on, the types cost
    /// half a million DIEs without a bound on the times a unit is read over.
    #[test]
    fn nested_types_are_read_a_bounded_number_of_times() {
        const NESTED: usize = 1000;
        let abbrev = abbreviations();
        let first = 11 + 1 + (1 + "inner".len() + 1 + 4) + 1;
        let innermost = first + 11 + NESTED;
        let mut info = unit(0, &function("inner", innermost));
        assert_eq!(info.len(), first);
        info.extend(unit(0, &[vec![3u8; NESTED], vec![0; NESTED]].concat()));

        let dwarf = sections(&info, &abbrev);
        let mut units = Units::new(&dwarf, ArgumentAbi::default(), 0);
        let dies = enter_first(&dwarf, &mut units);
        assert!(dies.contains_key(&(OUTSIDE | innermost)));
        units.leave(dies);
        // From the innermost out, the nth struct read holds n of them.
        let read = units.outside.len();
        assert!(read * (read + 1) / 2 <= (READS + 1) * (NESTED + 1), "{read} structs were read");
    }

    /// Two units share one abbreviation table, and a third starts at an earlier
    /// entry that runs into it. The shared table is held once, and the one that
    /// overlaps it is refused, as is a reference into the middle of a DIE, which
    /// would read as an integer of five bytes.
    #[test]
    fn units_share_a_table_and_an_overlapping_one_is_refused() {
        let mut abbrev = Vec::new();
        abbreviation(&mut abbrev, 9, gimli::DW_TAG_base_type, false, &[]);
        let table = u32::try_from(abbrev.len()).unwrap();
        abbrev.extend(abbreviations());
        // A signed integer of four bytes.
        let int = [4, 4, gimli::DW_ATE_signed.0];
        let holder = 11 + 1 + int.len() + 1;
        let names = ["overlap", "inside", "second", "third"];
        let functions: usize = names.iter().map(|name| 1 + name.len() + 1 + 4).sum();
        let second = 11 + 1 + functions + 1;
        let third = second + holder;
        let offsets = [third + holder + 12, second + 13, second + 12, third + 12];
        let body: Vec<u8> = names.iter().zip(offsets).flat_map(|(name, to)| function(name, to)).collect();
        let mut info = unit(table, &body);
        assert_eq!(info.len(), second);
        for table in [table, table, 0] {
            info.extend(unit(table, &int));
        }

        let dwarf = sections(&info, &abbrev);
        let mut units = Units::new(&dwarf, ArgumentAbi::default(), 0);
        let dies = enter_first(&dwarf, &mut units);
        assert_eq!(names.map(|name| result(&dies, name)),
            [None, None, Some(type_metatype::TYPE_INT), Some(type_metatype::TYPE_INT)]);
    }

    /// A struct declared by a signature no unit has. A function that returns it by
    /// value, by its own name or a typedef's, has an unknown result and not a struct
    /// of made-up size, which would add a hidden parameter. A pointer to it, `const`
    /// or not, still names it.
    #[test]
    fn a_declaration_no_unit_defines_is_unknown_by_value_and_named_by_a_pointer() {
        let die = |tag, name: &str, type_ref: Option<usize>| {
            let mut die = DieSnap::new(tag, 1);
            die.name = name.into();
            die.type_ref = type_ref;
            die.has_type_attribute = type_ref.is_some();
            die
        };
        let mut declaration = die(gimli::DW_TAG_structure_type, "one", None);
        declaration.declaration = true;
        declaration.type_signature = Some(7);
        let dies = BTreeMap::from([
            (1, declaration),
            (2, die(gimli::DW_TAG_const_type, "", Some(1))),
            (3, die(gimli::DW_TAG_pointer_type, "", Some(2))),
            (4, die(gimli::DW_TAG_typedef, "one_t", Some(1))),
            (5, die(gimli::DW_TAG_subprogram, "value", Some(1))),
            (6, die(gimli::DW_TAG_subprogram, "renamed", Some(4))),
            (7, die(gimli::DW_TAG_subprogram, "pointer", Some(3))),
        ]);
        let dwarf = sections(&[], &[]);
        let mut units = Units::new(&dwarf, ArgumentAbi::default(), 0);
        let dies = units.enter(&dwarf, dies);
        assert_eq!(["value", "renamed", "pointer"].map(|name| result(&dies, name)),
            [None, None, Some(type_metatype::TYPE_PTR)]);
        assert_eq!(dies[&2].type_ref, Some(1), "the pointer still reaches the name");
    }
}
