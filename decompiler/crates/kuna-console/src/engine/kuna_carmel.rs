//! Located Carmel images use the same sparse memories as an explicit load map.
//! Public symbols are labels, not evidence of function starts or object sizes.
//! The debug part of an IEEE-695 image declares functions and DATA objects.

mod definitions;
mod globals;

use kuna_analysis::loader::carmel_image::startup::{self, Word};
use kuna_analysis::loader::carmel_image::{self, debug, Format, Space};
use kuna_decomp::database::{ScopeId, SymbolId};
use kuna_decomp::dtype::type_metatype::TYPE_UNKNOWN;
use kuna_decomp::kuna_symbolnamechars::{sanitize_symbol_name, symbolnamechars_mode};
use kuna_decomp::varnode::varnode_flags;

use super::*;

const TARGET: &str = "Carmel:LE:24:default";
const DEFINITIONS: std::ops::Range<u32> = 0xe80000..0xe90000;
const DEFINITION_WORDS: u32 = 256 * 4;

// The window repeats every 256 definitions. Split at each wrap as well as
// at a partial first or last group. The load map rejects overlapping aliases.
fn definition_span(start: u32, end: u32) -> (u32, u32) {
    let page = start & !(DEFINITION_WORDS - 1);
    let limit = end.min(page + DEFINITION_WORDS);
    let (stop, first) = if start & 3 != 0 || limit - start < 4 {
        let stop = limit.min((start | 3) + 1);
        (stop, (stop - 1) ^ 3)
    } else {
        (limit & !3, start)
    };
    (stop, DEFINITIONS.start + (first - page))
}

struct Mapped {
    addr: Address,
    size: u64,
    symbol: SymbolId,
}

pub(super) struct Located {
    data: BTreeMap<String, Vec<Address>>,
    /// Original names remain lookup keys even when C needs another spelling.
    label_names: BTreeMap<String, String>,
    objects: Vec<globals::Object>,
    /// Function blocks by byte offset, until their symbols are installed.
    pub(super) functions: BTreeMap<u64, Option<PrototypePieces>>,
    /// The objects and labels committed, until a caller declares something over
    /// them.
    mapped: Vec<Mapped>,
    committed: bool,
    /// Every DATA word at the start of the program.
    contents: Vec<Word>,
    startup_failed: bool,
    /// The DATA objects declared with `_adp`, `_asp`, `_bdp` or `_bsp`, by offset.
    banks: BTreeMap<u64, (SymbolId, &'static str)>,
}

pub(crate) fn load(
    path: &str,
    bytes: &[u8],
    target: &str,
    languages: &(impl Languages + ?Sized),
    isa: Option<ArmIsa>,
) -> KunaResult<ConsoleProgram> {
    if !matches!(target.trim(), "" | "default" | TARGET | "Carmel:LE:24:default:default") {
        return Err(KunaError::lowlevel(format!("a located Carmel image requires {TARGET}, not {target}")));
    }
    let image = carmel_image::read(bytes)?;
    let mut map = LoadMap::new();
    let mut sections = Vec::new();
    for block in &image.blocks {
        if block.space != Space::Code {
            let region = LoadRegion::bytes(block.address.into(), &block.bytes[..]).writable(true);
            map = map.data_region(block.space.name(), region);
            continue;
        }
        // A block can straddle the definition window. Within it keep full
        // groups of four together; either end may hold only part of one.
        let end = block.end();
        let mut start = block.address;
        while start < end {
            let width = Space::Code.word_bytes();
            let offset = |word: u32| (word - block.address) as usize * width;
            let executable = !DEFINITIONS.contains(&start);
            let (stop, address) = if executable {
                let stop = if start < DEFINITIONS.start { end.min(DEFINITIONS.start) } else { end };
                (stop, start)
            } else {
                definition_span(start, end)
            };
            let mut bytes = Arc::<[u8]>::from(&block.bytes[offset(start)..offset(stop)]);
            if !executable {
                // The file puts the first multiplier first. Program memory
                // gives that word the highest address of the four. Reverse
                // only supplied words, keeping holes at their physical sites.
                for group in Arc::make_mut(&mut bytes).chunks_mut(4 * width) {
                    let (lo, hi) = group.split_at_mut(group.len() / (2 * width) * width);
                    for (a, b) in lo.chunks_exact_mut(width).zip(hi.rchunks_exact_mut(width)) {
                        a.swap_with_slice(b);
                    }
                }
            }
            let size = bytes.len() as u64;
            map.regions.push(LoadRegion::bytes(address.into(), bytes).executable(executable).writable(true));
            let section = &image.sections[block.section as usize - 1];
            sections.push(ProgramSectionMetadata {
                name: String::from_utf8_lossy(section.name).into_owned(),
                vma: u64::from(address) * width as u64,
                size,
                kind: if executable { "Text" } else { "Data" }.into(),
                file_offset: None,
                file_size: None,
                flags: if executable { section_flags::CODE } else { section_flags::DATA },
            });
            start = stop;
        }
    }
    if let Some(entry) = image.entry {
        map.entries.push(LoadEntry::new(entry.into()));
    }
    let mut prog = bootstrap_memory_map(
        path, TARGET, |_| std::borrow::Cow::Owned(map), languages, isa, image.entry.is_none(),
    )?;
    prog.image_metadata = Some(ProgramImageMetadata {
        entry: image.entry.map(|word| u64::from(word) * Space::Code.word_bytes() as u64),
        sections,
        image_base: None,
    });
    let mode = symbolnamechars_mode();
    let mut data = BTreeMap::<String, Vec<Address>>::new();
    for symbol in image.symbols {
        let Some(space) = symbol.space else { continue };
        if symbol.name.is_empty() || symbol.value >= u64::from(space.words()) {
            continue;
        }
        let raw = String::from_utf8_lossy(symbol.name);
        let clean = sanitize_symbol_name(&raw, mode);
        let name = kuna_decomp::kuna_symbolnamebound::bound_scope_path(&clean, "::").into_owned();
        let offset = symbol.value * space.word_bytes() as u64;
        if space == Space::Code {
            if !DEFINITIONS.contains(&(symbol.value as u32)) && prog.vma_bytes_mapped(offset) {
                // Explicit selection still works for labels outside the
                // discovered call graph, without partitioning it at each label.
                prog.loader_aliases.entry(offset).or_default().push(name);
            }
            continue;
        }
        let storage = prog.arch().manage().get_space_by_name(space.name())
            .ok_or_else(|| KunaError::lowlevel(format!("missing Carmel {} space", space.name())))?;
        data.entry(name).or_default().push(Address::new(Rc::clone(storage), offset));
    }
    for addresses in data.values_mut() {
        addresses.sort_unstable();
        addresses.dedup();
    }
    let label_names = reserve_pipeline_names(&mut prog, &data);
    // Reserve the exported labels during debug name allocation. A type at
    // the same address can reuse the name. Lookup keeps the image spelling.
    for (original, spelling) in &label_names {
        data.insert(spelling.clone(), data[original].clone());
    }
    // TIOF does not state the space of a static variable.
    let mut contents = startup::loaded(&image.blocks);
    let mut startup_failed = false;
    let declarations = match image.format {
        Format::Ieee695 => declarations(&prog, path, bytes, &data, |table| {
            if let Err(error) = startup::run(&image.blocks, table, &mut contents) {
                startup_failed = true;
                let why = error.explain();
                kuna_base::notes::say_once(path, &format!("[kuna] {path}: initial DATA is what the image loads: {why}"));
            }
        }),
        Format::Tiof => globals::Declarations::default(),
    };
    for spelling in label_names.values() {
        data.remove(spelling);
    }
    let mut functions = BTreeMap::new();
    let code = prog.arch().manage().get_default_code_space().expect("loaded code space").clone();
    for function in declarations.functions {
        let offset = function.offset;
        if prog.image_metadata.as_ref().and_then(|image| image.entry) != Some(offset) {
            prog.pending_synthetic_entries.push(Address::new(Rc::clone(&code), offset));
        }
        // The C spelling comes first; the linker's spelling remains selectable.
        let labels = prog.loader_aliases.entry(offset).or_default();
        labels.retain(|label| *label != function.name);
        labels.insert(0, function.name);
        functions.insert(offset, function.prototype);
    }
    prog.located = Some(Box::new(Located {
        data, label_names, objects: declarations.objects, functions, mapped: Vec::new(), committed: false,
        contents, startup_failed, banks: BTreeMap::new(),
    }));
    Ok(prog)
}

fn reserve_pipeline_names(prog: &mut ConsoleProgram, data: &BTreeMap<String, Vec<Address>>) -> BTreeMap<String, String> {
    let reserved = |name: &str| prog.arch().pipeline_register_type(name).is_some();
    let collisions: Vec<_> = prog.loader_aliases.iter()
        .filter_map(|(&at, names)| names.first().filter(|name| reserved(name)).map(|_| at))
        .collect();
    let mut labels = BTreeMap::new();
    if collisions.is_empty() && !data.keys().any(|name| reserved(name)) {
        return labels;
    }
    let mut taken: BTreeSet<_> = prog.loader_aliases.values().flatten().chain(data.keys()).cloned().collect();
    let mut claim = |name: &str, word: u64| {
        let stem = format!("{name}_{word:x}");
        let mut candidate = stem.clone();
        let mut suffix = 0;
        while !taken.insert(candidate.clone()) {
            suffix += 1;
            candidate = format!("{stem}_{suffix}");
        }
        candidate
    };
    for (name, addresses) in data {
        if let [addr] = addresses.as_slice() {
            if reserved(name) {
                let unit = addr.get_space().expect("mapped label").get_word_size();
                labels.insert(name.clone(), claim(name, addr.get_offset() / u64::from(unit)));
            }
        }
    }
    for at in collisions {
        let names = prog.loader_aliases.get_mut(&at).unwrap();
        names.insert(0, claim(&names[0], at / Space::Code.word_bytes() as u64));
    }
    labels
}

/// The debug part also locates the startup table. An unreadable part costs
/// the declarations, not the image.
fn declarations(
    prog: &ConsoleProgram,
    path: &str,
    bytes: &[u8],
    labels: &BTreeMap<String, Vec<Address>>,
    apply_table: impl FnOnce(u32),
) -> globals::Declarations {
    let ignored = |why: &str| {
        kuna_base::notes::say_once(path, &format!("[kuna] {path}: debug declarations ignored: {why}"));
        globals::Declarations::default()
    };
    let program = match debug::read(bytes) {
        Ok(program) => program,
        Err(error) => return ignored(error.explain()),
    };
    if let Some(table) = program.startup_table {
        apply_table(table);
    }
    if program.modules.iter().all(|module| module.variables.is_empty() && module.functions.is_empty()) {
        return globals::Declarations::default();
    }
    globals::declarations(prog, &program, bytes.len(), labels)
        .unwrap_or_else(|| ignored("the types have too many like names or references to compare"))
}

impl ConsoleProgram {
    /// A public name in a secondary memory. An ambiguous name has more than
    /// one address; never break the tie by interpreting its offset as CODE.
    pub fn mapped_data_addresses(&self, name: &str) -> &[Address] {
        let Some(image) = &self.located else { return &[] };
        image.data.get(name).or_else(|| {
            let (original, _) = image.label_names.iter().find(|(_, display)| *display == name)?;
            image.data.get(original)
        }).map_or(&[], Vec::as_slice)
    }

    pub(super) fn located_code_name(&self, addr: &Address) -> Option<&str> {
        self.located_code_labels(addr)?.first().map(String::as_str)
    }

    pub(super) fn located_code_labels(&self, addr: &Address) -> Option<&[String]> {
        self.located.as_ref()?;
        let code = self.arch().manage().get_default_code_space()?;
        addr.get_space().filter(|space| Rc::ptr_eq(space, code))?;
        self.loader_aliases.get(&addr.get_offset()).map(Vec::as_slice)
    }

    pub(super) fn commit_mapped_labels(&mut self) -> KunaResult<()> {
        let Some(image) = self.located.as_mut().filter(|image| !image.committed) else {
            return Ok(());
        };
        let arch = self.arch.base_mut().expect("loaded architecture");
        let global = arch.symboltab.get_global_scope()
            .ok_or_else(|| KunaError::lowlevel("missing global scope"))?;
        let usepoint = Address::new_invalid();
        let objects = std::mem::take(&mut image.objects);
        if !objects.is_empty() {
            let storage = Rc::clone(arch.manage().get_space_by_name(Space::Data.name())
                .ok_or_else(|| KunaError::lowlevel("missing Carmel DATA space"))?);
            for object in objects {
                let size = object.ty.get_size();
                let addr = Address::new(Rc::clone(&storage), u64::from(object.word) * Space::Data.word_bytes() as u64);
                // Whatever the caller mapped or named first stays.
                if arch.symboltab.find_overlap(global, &addr, size).is_some()
                    || !arch.symboltab.find_by_name(global, &object.name).is_empty()
                {
                    continue;
                }
                let (id, _) = arch.symboltab.add_symbol_mapped(global, &object.name, object.ty, &addr, &usepoint)?;
                arch.symboltab.set_attribute(id, varnode_flags::namelock | varnode_flags::typelock);
                if let Some(bank) = bank(object.place) {
                    image.banks.insert(addr.get_offset(), (id, bank));
                }
                image.mapped.push(Mapped { addr, size: size as u64, symbol: id });
            }
        }
        for (name, addresses) in &image.data {
            let [addr] = addresses.as_slice() else { continue };
            let spelling = image.label_names.get(name).unwrap_or(name);
            image.mapped.extend(map_label(arch, global, spelling, addr)?);
        }
        image.committed = true;
        // Callers take the signature from the function symbol. Rebuilding the
        // callee itself takes it from the pending pieces at that same entry.
        let functions = std::mem::take(&mut image.functions);
        let code = arch.manage().get_default_code_space().expect("loaded code space").clone();
        for (offset, prototype) in functions {

            let addr = Address::new(Rc::clone(&code), offset);
            let Some(labels) = self.located_code_labels(&addr) else { continue };
            let Some(name) = labels.first() else { continue };
            if self.pending_prototype_entries.contains_key(&addr) {
                continue;
            }
            // A host may have declared the function by its linker name
            // before discovery. Keep that declaration under both spellings.
            let supplied = labels.iter().find_map(|name| self.pending_prototypes.get(name));
            let from_debug = supplied.is_none();
            let Some(mut pieces) = supplied.cloned().or(prototype) else { continue };
            let target = crate::assertions::ProtoTarget::At(addr.clone(), name.to_string());
            if crate::assertions::park_prototype(self, &target, &mut pieces, None) {
                self.remember_prototype(&target, pieces);
                if from_debug {
                    self.arch_mut().symboltab.state_prototype_source(&addr, PrototypeSource::DebugInfo);
                }
            }
        }
        Ok(())
    }

    /// Check before retyping. Only committed images have labels to restore.
    pub(crate) fn check_data_extent(&self, addr: &Address, size: int4) -> Result<bool, String> {
        let Some(image) = &self.located else { return Ok(false) };
        let Some(space) = addr.get_space() else { return Ok(false) };
        if size <= 0 || addr.get_offset().checked_add(size as u64 - 1).is_none_or(|last| last > space.get_highest()) {
            return Err(format!("an object of {size} bytes does not fit there in {}", space.get_name()));
        }
        Ok(image.committed)
    }

    /// The caller declared `symbol` at `addr`. An object of the debug part it
    /// touches goes as a whole, since its type no longer holds, and the labels
    /// in the rest of it return. A label it covers goes too.
    pub(crate) fn replace_mapped_data(&mut self, addr: &Address, size: int4, symbol: SymbolId, previous: u64) -> KunaResult<()> {
        let Some(image) = self.located.as_mut() else { return Ok(()) };
        let arch = self.arch.base_mut().expect("loaded architecture");
        let global = arch.symboltab.get_global_scope()
            .ok_or_else(|| KunaError::lowlevel("missing global scope"))?;
        let taken = addr.get_offset()..addr.get_offset().saturating_add(size as u64);
        let same_space = |other: &Address| match (other.get_space(), addr.get_space()) {
            (Some(a), Some(b)) => a.get_index() == b.get_index(),
            _ => false,
        };
        // Every removed interval intersects `taken`, so their union with the
        // new object is contiguous, irrespective of the number of labels.
        let mut affected = taken.start..taken.start + previous.max(size as u64);
        image.mapped.retain(|old| {
            let range = old.addr.get_offset()..old.addr.get_offset() + old.size;
            let touched = same_space(&old.addr) && range.start < taken.end && taken.start < range.end;
            if touched {
                affected.start = affected.start.min(range.start);
                affected.end = affected.end.max(range.end);
                if image.banks.get(&range.start).is_some_and(|&(id, _)| id == old.symbol) {
                    image.banks.remove(&range.start);
                }
                // The declaration can have taken the symbol over.
                if old.symbol != symbol && arch.symboltab.try_symbol(old.symbol).is_some() {
                    arch.symboltab.remove_symbol(old.symbol);
                }
            }
            !touched
        });
        if affected == taken {
            return Ok(());
        }
        for (name, addresses) in &image.data {
            let [label] = addresses.as_slice() else { continue };
            let at = label.get_offset();
            if same_space(label) && !taken.contains(&at) && affected.contains(&at) {
                let spelling = image.label_names.get(name).unwrap_or(name);
                image.mapped.extend(map_label(arch, global, spelling, label)?);
            }
        }
        Ok(())
    }
}

/// The specifier of the bank an object is declared in.
fn bank(place: debug::Place) -> Option<&'static str> {
    Some(match place.mode() {
        4 => "_adp",
        5 => "_asp",
        6 => "_bdp",
        7 => "_bsp",
        _ => return None,
    })
}

/// Name one addressable word, not the gap up to the next public, unless
/// something is there. Only the name is locked; the type is for later
/// declarations to supply.
fn map_label(arch: &mut Architecture, global: ScopeId, name: &str, addr: &Address) -> KunaResult<Option<Mapped>> {
    let usepoint = Address::new_invalid();
    if arch.symboltab.find_container(global, addr, 1, &usepoint).is_some() {
        return Ok(None);
    }
    let width = addr.get_space().expect("mapped label").get_word_size();
    let ty = arch.types().get_base(width as int4, TYPE_UNKNOWN)?;
    let (id, _) = arch.symboltab.add_symbol_mapped(global, name, ty, addr, &usepoint)?;
    arch.symboltab.set_attribute(id, varnode_flags::namelock);
    Ok(Some(Mapped { addr: addr.clone(), size: width.into(), symbol: id }))
}
