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

use std::collections::BTreeMap;

use super::{kuna_dwarfbyref::ArgumentAbi, snapshot_entries, DieSnap, Reader};

/// Set in the key of a DIE outside the unit; the rest is its section offset.
const OUTSIDE: usize = 1 << (usize::BITS - 1);
/// Also set where that section is DWARF 4's `.debug_types`.
const TYPES_SECTION: usize = OUTSIDE >> 1;
/// The key of a type reference that cannot be followed.
pub(super) const UNREADABLE: usize = usize::MAX;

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

/// A namespace, class, struct or union that names what it holds.
struct Scope {
    offset: usize,
    end: usize,
    outer: Option<usize>,
}

/// A unit that holds a type another one refers to.
struct Holder<'a> {
    unit: gimli::Unit<Reader<'a>>,
    language: Option<gimli::DwLang>,
    scopes: Vec<Scope>,
}

/// The units of a file, and the DIEs read so far for units that do not hold them.
pub(super) struct Units<'a> {
    /// By the key of the unit's start.
    headers: BTreeMap<usize, gimli::UnitHeader<Reader<'a>>>,
    /// The key of the type each type unit is for.
    signatures: BTreeMap<u64, usize>,
    holders: BTreeMap<usize, Option<Holder<'a>>>,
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
                all.insert(key, die);
                changed.push(key);
            }
        }
        if !self.signatures.is_empty() {
            define(&mut all, &changed);
        }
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
        if let Some(key) = die.type_signature.and_then(|signature| self.signatures.get(&signature)) {
            die.type_ref = Some(*key);
        }
        die.type_ref
    }

    /// The DIE at `key` and those under it, less the functions a class declares.
    /// Its parent is the scope that names it. A namespace is read alone.
    fn read(&mut self, dwarf: &gimli::Dwarf<Reader<'a>>, key: usize) -> Vec<(usize, DieSnap)> {
        let Some((&start, header)) = self.headers.range(..=key).next_back() else { return Vec::new() };
        let header = *header;
        let holder = self.holders.entry(start).or_insert_with(|| Holder::new(dwarf, header));
        let Some(holder) = holder else { return Vec::new() };
        let offset = gimli::UnitOffset(key - start);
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
        let outside = |key: usize| if key >= OUTSIDE { key } else { start + key };
        let scope = holder.scope(offset.0).map(outside);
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

/// Whether `die` is a declaration whose `DW_AT_signature` names its definition.
fn declares(die: &DieSnap) -> bool {
    die.type_signature.is_some() && !die.has_type_attribute
}

/// Make each of the DIEs `changed` that refers to such a declaration refer to the
/// definition, and give a declaration with no name the definition's.
fn define(dies: &mut BTreeMap<usize, DieSnap>, changed: &[usize]) {
    for key in changed {
        let Some(die) = dies.get(key) else { continue };
        let Some(target) = die.type_ref.and_then(|target| dies.get(&target)) else { continue };
        let (definition, name) = if declares(die) {
            (die.type_ref, if die.name.is_empty() { &target.name } else { &die.name }.clone())
        } else if declares(target) && target.type_ref.is_some() {
            (target.type_ref, die.name.clone())
        } else {
            continue;
        };
        if let Some(die) = dies.get_mut(key) {
            die.type_ref = definition;
            die.name = name;
        }
    }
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
    fn new(dwarf: &gimli::Dwarf<Reader<'a>>, header: gimli::UnitHeader<Reader<'a>>) -> Option<Self> {
        let unit = dwarf.unit(header).ok()?;
        let mut language = None;
        let mut scopes: Vec<Scope> = Vec::new();
        let mut open: Vec<(isize, usize)> = Vec::new();
        let mut cursor = unit.entries();
        while let Ok(Some(entry)) = cursor.next_dfs() {
            let (offset, depth) = (entry.offset().0, entry.depth());
            if depth == 0 {
                if let Some(gimli::AttributeValue::Language(value)) = entry.attr_value(gimli::DW_AT_language) {
                    language = Some(value);
                }
            }
            while let Some((_, scope)) = open.pop_if(|(outer, _)| *outer >= depth) {
                scopes[scope].end = offset;
            }
            if entry.has_children()
                && matches!(
                    entry.tag(),
                    gimli::DW_TAG_namespace
                        | gimli::DW_TAG_class_type
                        | gimli::DW_TAG_structure_type
                        | gimli::DW_TAG_union_type
                )
            {
                let outer = open.last().map(|(_, scope)| *scope);
                open.push((depth, scopes.len()));
                scopes.push(Scope { offset, end: usize::MAX, outer });
            }
        }
        Some(Holder { unit, language, scopes })
    }

    /// The innermost scope that holds the DIE at `offset`.
    fn scope(&self, offset: usize) -> Option<usize> {
        let before = self.scopes.partition_point(|scope| scope.offset < offset);
        let mut scope = self.scopes.get(before.checked_sub(1)?)?;
        while scope.end <= offset {
            scope = self.scopes.get(scope.outer?)?;
        }
        Some(scope.offset)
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

        let dwarf = gimli::Dwarf::load(|id| {
            let bytes: &[u8] = match id {
                gimli::SectionId::DebugInfo => &info,
                gimli::SectionId::DebugAbbrev => &abbrev,
                _ => &[],
            };
            Ok::<_, gimli::Error>(gimli::EndianSlice::new(bytes, gimli::RunTimeEndian::Little))
        })
        .unwrap();
        let unit = dwarf.unit(dwarf.units().next().unwrap().unwrap()).unwrap();
        let types = TypeFactoryImpl::new();
        types.set_default_alignment_map();
        types.set_max_basetype_size(8);
        types.setup_sizes(Some(8), 8, 4);
        types.cache_core_types().unwrap();

        let mut units = Units::new(&dwarf, ArgumentAbi::default(), 0);
        let dies = units.enter(&dwarf, snapshot_unit(&dwarf, &unit));
        let result = |name: &str| {
            let sub = dies.values().find(|die| die.name == name).unwrap();
            build_pieces(name, sub, &dies, &types, 1).unwrap().outtype.map(|ty| ty.get_metatype())
        };
        for (name, ..) in &references {
            assert_eq!(result(name), None, "{name}");
        }
        assert_eq!(result("nothing"), Some(type_metatype::TYPE_VOID));
        assert_eq!(units.leave(dies).len(), 5);
    }
}
