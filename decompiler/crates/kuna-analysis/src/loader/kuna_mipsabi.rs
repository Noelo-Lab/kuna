//! MIPS architecture, instruction-word and standard ABI-record helpers shared
//! by the loader's target selection and call recovery.
use object::read::elf::{ElfFile, FileHeader, ProgramHeader, SectionHeader};
use object::{Object, ObjectSection};
use std::collections::BTreeSet;

pub(super) const SHT_MIPS_ABIFLAGS: u32 = 0x7000_002a;

/// Whether the object reader's architecture tag is MIPS, including an ELF32
/// n32 image (`EF_MIPS_ABI2`), which the reader tags `Mips64_N32`.
pub(crate) fn is_mips(arch: object::Architecture) -> bool {
    matches!(arch, object::Architecture::Mips | object::Architecture::Mips64 | object::Architecture::Mips64_N32)
}

/// An unqualified name can denote multiple symbol versions, and different
/// GOT slots can name the same nonzero destination. Neither identifies a
/// unique library function, even when the image has no DWARF.
#[derive(Default)]
pub(crate) struct AmbiguousImports<'a> {
    pub names: std::collections::HashSet<&'a str>,
    pub destinations: std::collections::HashSet<u64>,
}

pub(crate) fn ambiguous_imports<'a>(file: &object::File<'a>) -> AmbiguousImports<'a> {
    use object::{ObjectSymbol, ObjectSymbolTable};
    use std::collections::{HashMap, HashSet};

    let mut result = AmbiguousImports::default();
    if !is_mips(file.architecture()) || file.format() != object::BinaryFormat::Elf {
        return result;
    }
    let Some(symbols) = file.dynamic_symbol_table() else { return result };
    let base_name = |s: &'a str| s.split_once('@').map_or(s, |(name, _)| name);
    let mut seen = HashSet::new();
    // A default definition and a non-default import may share the unversioned name.
    for name in file.dynamic_symbols().filter(|s| s.is_global()).filter_map(|s| s.name().ok()) {
        let name = base_name(name);
        if !seen.insert(name) { result.names.insert(name); }
    }
    let mut owners = HashMap::new();
    for (stub, index) in super::elf_plt::mips_stub_identities(file) {
        if stub == 0 { continue; }
        let name = symbols.symbol_by_index(object::SymbolIndex(index as usize))
            .ok().and_then(|s| s.name().ok()).map(base_name);
        if let Some(other) = owners.insert(stub, name) {
            result.destinations.insert(stub);
            result.names.extend(other);
            result.names.extend(name);
        }
    }
    result
}

/// The whole 32-bit instruction words at the start of `bytes`, in the image's
/// byte order.
pub(crate) fn words(bytes: &[u8], little: bool) -> impl Iterator<Item = u32> + '_ {
    bytes.chunks_exact(4).map(move |raw| {
        let raw = raw.try_into().unwrap();
        if little { u32::from_le_bytes(raw) } else { u32::from_be_bytes(raw) }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AbiFlags(pub(super) [u8; 24]);

impl AbiFlags {
    fn read(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() != 24 || bytes[..2] != [0, 0] {
            return Err("malformed or unsupported MIPS ABI-flags record");
        }
        Ok(Self(bytes.try_into().unwrap()))
    }

    pub(super) fn extension(self, little: bool) -> u32 {
        let bytes = self.0[8..12].try_into().unwrap();
        if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        }
    }
}

fn merge_record(answer: &mut Option<AbiFlags>, bytes: &[u8]) -> Result<(), &'static str> {
    let value = AbiFlags::read(bytes)?;
    if answer.is_some_and(|old| old != value) {
        return Err("conflicting MIPS ABI-flags records");
    }
    *answer = Some(value);
    Ok(())
}

fn segment_records<Elf: FileHeader>(
    file: &ElfFile<'_, Elf>,
    answer: &mut Option<AbiFlags>,
) -> Result<(), &'static str> {
    for ph in file.elf_program_headers() {
        if ph.p_type(file.endian()) == object::elf::PT_MIPS_ABIFLAGS {
            let data = ph
                .data(file.endian(), file.data())
                .map_err(|_| "truncated MIPS ABI-flags segment")?;
            merge_record(answer, data)?;
        }
    }
    Ok(())
}

pub(super) fn abi_flags(file: &object::File<'_>) -> Result<Option<AbiFlags>, &'static str> {
    let mut answer = None;
    for section in file.sections().filter(|s| s.name() == Ok(".MIPS.abiflags")) {
        merge_record(
            &mut answer,
            section
                .data()
                .map_err(|_| "unreadable MIPS ABI-flags section")?,
        )?;
    }
    match file {
        object::File::Elf32(elf) => segment_records(elf, &mut answer)?,
        object::File::Elf64(elf) => segment_records(elf, &mut answer)?,
        _ => {}
    }
    Ok(answer)
}

/// Summarize one source of diagnostic evidence independently of record order.
#[derive(Default)]
pub(super) struct AbiEvidence {
    first: Option<AbiFlags>,
    pub conflicting: bool,
    differing_extensions: bool,
    pub errors: BTreeSet<&'static str>,
}

impl AbiEvidence {
    fn observe(&mut self, data: Result<&[u8], &'static str>) {
        match data.and_then(AbiFlags::read) {
            Ok(record) => {
                let first = self.first.get_or_insert(record);
                self.conflicting |= *first != record;
                self.differing_extensions |= first.0[8..12] != record.0[8..12];
            }
            Err(error) => { self.errors.insert(error); }
        }
    }

    pub fn unique_record(&self) -> Option<AbiFlags> {
        self.first.filter(|_| !self.conflicting)
    }

    pub fn extension(&self, little: bool) -> Option<u32> {
        self.first.filter(|_| !self.differing_extensions).map(|r| r.extension(little))
    }
}

/// Return standard and renamed-section evidence separately. A successful
/// strict read already represents every standard record; only revisit those
/// sections and segments if the selector stopped at an error.
pub(super) fn diagnostic_records(
    file: &object::File<'_>, selection: Result<Option<AbiFlags>, &'static str>,
) -> (AbiEvidence, AbiEvidence) {
    match file {
        object::File::Elf32(elf) => elf_diagnostic_records(elf, selection),
        object::File::Elf64(elf) => elf_diagnostic_records(elf, selection),
        _ => Default::default(),
    }
}

fn elf_diagnostic_records<Elf: FileHeader>(
    file: &ElfFile<'_, Elf>, selection: Result<Option<AbiFlags>, &'static str>,
) -> (AbiEvidence, AbiEvidence) {
    let endian = file.endian();
    let table = file.elf_section_table();
    let mut standard = AbiEvidence { first: selection.ok().flatten(), ..Default::default() };
    let mut renamed = AbiEvidence::default();
    let mut covered = None;
    for section in table.iter().skip(1) {
        let typed = section.sh_type(endian) == SHT_MIPS_ABIFLAGS;
        if selection.is_ok() && !typed {
            continue;
        }
        let named = table.section_name(endian, section) == Ok(b".MIPS.abiflags");
        let group = match (named, typed) {
            (true, _) if selection.is_err() => &mut standard,
            (false, true) => {
                let ranges = covered.get_or_insert_with(|| standard_record_ranges(file));
                if section.file_range(endian).is_some_and(|range| !ranges.insert(range)) {
                    continue;
                }
                &mut renamed
            }
            _ => continue,
        };
        group.observe(section.data(endian, file.data()).map_err(|_| "unreadable MIPS ABI-flags section"));
    }
    if selection.is_err() {
        for ph in file.elf_program_headers() {
            if ph.p_type(endian) == object::elf::PT_MIPS_ABIFLAGS {
                standard.observe(ph.data(endian, file.data()).map_err(|_| "truncated MIPS ABI-flags segment"));
            }
        }
    }
    (standard, renamed)
}

/// A typed section can describe the same on-disk record as a standard
/// section or segment. Build this index only upon seeing a type-only section.
fn standard_record_ranges<Elf: FileHeader>(file: &ElfFile<'_, Elf>) -> BTreeSet<(u64, u64)> {
    let endian = file.endian();
    let table = file.elf_section_table();
    let named = table.iter().skip(1)
        .filter(|s| table.section_name(endian, s) == Ok(b".MIPS.abiflags"))
        .filter_map(|s| s.file_range(endian));
    let segments = file.elf_program_headers().iter()
        .filter(|ph| ph.p_type(endian) == object::elf::PT_MIPS_ABIFLAGS)
        .map(|ph| ph.file_range(endian));
    named.chain(segments).collect()
}

/// GNU ANY (zero) leaves the convention unspecified; explicit declarations
/// must agree across the ABI record and GNU attributes.
pub(super) fn fp_abi(
    file: &object::File<'_>,
    record: Option<AbiFlags>,
) -> Result<Option<u32>, &'static str> {
    let attribute = super::kuna_floatabi::gnu_fp_abi(file)
        .ok_or("malformed or conflicting GNU floating-point attributes")?
        .filter(|v| *v != 0);
    let record_fp = record.map(|a| u32::from(a.0[7])).filter(|v| *v != 0);
    if matches!((attribute, record_fp), (Some(a), Some(b)) if a != b) {
        return Err("conflicting MIPS floating-point ABI declarations");
    }
    Ok(attribute.or(record_fp))
}
