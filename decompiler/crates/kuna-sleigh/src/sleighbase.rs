//! Shared SLEIGH specification state, from
//! `decompiler/cpp/sleighbase.{hh,cc}`.
//!
//! [`SleighBase`] owns address spaces, [`TranslateBase`] configuration, the
//! [`SymbolTable`], constructor templates and register cross-references.
//! [`crate::sleigh::Sleigh`] embeds it and adds the loader and parsing state.
//! [`SourceFileIndexer`] records source-file names used by compiled specifications.
//!
//! [`SnapshotRegisterLookup`] provides an independent register lookup for the
//! address-space manager, avoiding a reference cycle back to the engine.
//! During symbol decoding, a temporary `TemplateDecoder` borrows the constant
//! space and template store separately from the mutable symbol table.

use std::cell::OnceCell;
use std::collections::btree_map::Entry;
use std::rc::Rc;

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::marshal::{Decoder, Encoder, IdRegistry};
use kuna_base::space::{
    addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, OtherSpace,
    RegisterLookup, UniqueSpace, VarnodeStorage,
};

use kuna_num::opcodes::{OpcodeDecoder, OpcodeEncoder};

use kuna_num::pcoderaw::VarnodeData;

use crate::semantics::ConstructTpl;
use crate::slaformat as sla;
use crate::slghpatexpress::PatternValue;
use crate::slghsymbol::{
    ConstructTplHandle, ContextChange, SleighBaseTrans, SleighSymbol, SymbolKind, SymbolTable,
    SymbolType,
};
use crate::translate::{storage_from_varnode_data, TranslateBase};

#[cfg(test)]
mod tests;

/// C++ `SourceFileIndexer`: associates each constructor in a SLEIGH language
/// with the source file where it is defined.
#[derive(Debug, Default, Clone)]
pub struct SourceFileIndexer {
    /// One-up count for assigning indices to files (C++ `leastUnusedIndex`).
    least_unused_index: i32,
    /// Map from indices to files (C++ `indexToFile`).
    index_to_file: std::collections::BTreeMap<i32, Vec<u8>>,
    /// Map from files to indices (C++ `fileToIndex`).
    file_to_index: std::collections::BTreeMap<Vec<u8>, i32>,
}

impl SourceFileIndexer {
    /// C++ `SourceFileIndexer()`.
    pub fn new() -> SourceFileIndexer {
        SourceFileIndexer::default()
    }

    /// C++ `SourceFileIndexer::index`: returns the index of the file, adding
    /// it if absent.
    pub fn index(&mut self, filename: &[u8]) -> i32 {
        if let Some(i) = self.file_to_index.get(filename) {
            return *i;
        }
        self.file_to_index.insert(filename.to_vec(), self.least_unused_index);
        self.index_to_file.insert(self.least_unused_index, filename.to_vec());
        let res = self.least_unused_index;
        self.least_unused_index += 1;
        res
    }

    /// C++ `SourceFileIndexer::getIndex` (`map::operator[]` default-inserts 0
    /// on a miss; the Rust returns 0 without mutating).
    pub fn get_index(&self, filename: &[u8]) -> i32 {
        self.file_to_index.get(filename).copied().unwrap_or(0)
    }

    /// C++ `SourceFileIndexer::getFilename` (empty on a miss, mirroring
    /// `map::operator[]`'s default-constructed `string`).
    pub fn get_filename(&self, index: i32) -> Vec<u8> {
        self.index_to_file.get(&index).cloned().unwrap_or_default()
    }

    /// C++ `SourceFileIndexer::decode`.
    /// Decode names and extend the index range used for encoding.
    pub fn decode(&mut self, decoder: &mut dyn Decoder) -> KunaResult<()> {
        let el = decoder.open_element_id(&sla::ELEM_SOURCEFILES)?;
        while decoder.peek_element()? == sla::ELEM_SOURCEFILE {
            let subel = decoder.open_element()?;
            let filename = decoder.read_string_id(&sla::ATTRIB_NAME)?;
            let index = decoder.read_signed_integer_id(&sla::ATTRIB_INDEX)? as i32; // C++ implicit intb -> int4
            decoder.close_element(subel)?;
            self.file_to_index.insert(filename.clone(), index);
            self.index_to_file.insert(index, filename);
            if index >= self.least_unused_index {
                self.least_unused_index = index + 1;
            }
        }
        decoder.close_element(el)
    }

    /// C++ `SourceFileIndexer::encode`.
    pub fn encode(&self, encoder: &mut dyn Encoder) {
        encoder.open_element(&sla::ELEM_SOURCEFILES);
        for i in 0..self.least_unused_index {
            encoder.open_element(&sla::ELEM_SOURCEFILE);
            // C++ `indexToFile.at(i)`; a missing key would throw, mirrored as
            // an empty default here (the encode invariant fills 0..least).
            encoder.write_string(
                &sla::ATTRIB_NAME,
                self.index_to_file.get(&i).map(|v| v.as_slice()).unwrap_or(b""),
            );
            encoder.write_signed_integer(&sla::ATTRIB_INDEX, i64::from(i));
            encoder.close_element(&sla::ELEM_SOURCEFILE);
        }
        encoder.close_element(&sla::ELEM_SOURCEFILES);
    }
}

/// C++ `SleighBase::MAX_UNIQUE_SIZE`.
pub const MAX_UNIQUE_SIZE: u32 = 256;

/// C++ `SleighBase`: the common core of SLEIGH spec readers/writers.
pub struct SleighBase {
    /// The address spaces (C++ inherited `AddrSpaceManager`).
    ///
    /// Held behind an [`Rc`] so the single space set the SLEIGH lift populates
    /// can be **shared** with the `Architecture` / `Funcdata::glb`
    /// (LOSS-132 unification): the C++ `Architecture` *is-a* `AddrSpaceManager`,
    /// so there is exactly one manager and the lifted varnodes, the
    /// architecture, and every analysis pass key state by the same
    /// `Rc<AddrSpace>` identities and indices.  Mutated (via [`Rc::get_mut`])
    /// only during initialization — `decodeSlaSpaces` here and the
    /// `Architecture::restoreFromSpec` fspec/iop/join insert — while the engine
    /// is still the sole `Rc` owner; thereafter every access is `&self`
    /// (join-record creation goes through the manager's interior `RefCell`).
    pub(crate) manager: Rc<AddrSpaceManager>,
    /// The concrete `Translate` base-class state (C++ inherited `Translate`).
    pub(crate) base: TranslateBase,
    /// Names of user-defined p-code ops (C++ `userop`).
    userop: Vec<Vec<u8>>,
    /// Register-space Varnode -> register name map (C++ `varnode_xref`),
    /// keyed by the kuna-base storage triple in `VarnodeData::operator<`
    /// order.
    varnode_xref: std::collections::BTreeMap<VarnodeStorage, Vec<u8>>,
    /// The root SLEIGH decoding symbol id (C++ `SubtableSymbol *root`).
    pub(crate) root: Option<u32>,
    /// The SLEIGH symbol table (C++ `symtab`).
    pub(crate) symtab: SymbolTable,
    /// Backing store for `ConstructTpl` (the `ConstructTplHandle` index space).
    pub(crate) templates: Vec<ConstructTpl>,
    /// C++ `maxdelayslotbytes`.
    pub(crate) maxdelayslotbytes: u32,
    /// C++ `unique_allocatemask`.
    pub(crate) unique_allocatemask: u32,
    /// C++ `numSections`.
    pub(crate) num_sections: u32,
    /// C++ `indexer`.
    indexer: SourceFileIndexer,
    registry: OnceCell<IdRegistry>,
    /// The `<spaces>` records the `.sla` decoded, in order, and the default
    /// code space's index, so [`Self::clone_decoded`] can build a fresh space set.
    sla_spaces: Vec<SlaSpace>,
    default_space: i32,
}

impl SleighBase {
    /// C++ `SleighBase()` — an uninitialized translator.
    pub fn new() -> SleighBase {
        SleighBase {
            manager: Rc::new(AddrSpaceManager::new()),
            base: TranslateBase::new(),
            userop: Vec::new(),
            varnode_xref: std::collections::BTreeMap::new(),
            root: None,
            symtab: SymbolTable::new(),
            templates: Vec::new(),
            maxdelayslotbytes: 0,
            unique_allocatemask: 0,
            num_sections: 0,
            indexer: SourceFileIndexer::new(),
            registry: OnceCell::new(),
            sla_spaces: Vec::new(),
            default_space: 0,
        }
    }

    /// C++ `SleighBase::isInitialized`.
    pub fn is_initialized(&self) -> bool {
        self.root.is_some()
    }

    /// C++ `SleighBase::findSymbol(const string&)`.
    pub fn find_symbol(&self, nm: &[u8]) -> Option<&crate::slghsymbol::SleighSymbol> {
        self.symtab.find_symbol(nm)
    }

    /// C++ `SleighBase::findSymbol(uintm id)`.
    pub fn find_symbol_by_id(&self, id: u32) -> Option<&crate::slghsymbol::SleighSymbol> {
        self.symtab.find_symbol_by_id(id)
    }

    /// C++ `SleighBase::findGlobalSymbol`.
    pub fn find_global_symbol(&self, nm: &[u8]) -> Option<&crate::slghsymbol::SleighSymbol> {
        self.symtab.find_global_symbol(nm)
    }

    /// C++ `SleighBase::buildXrefs`: iterate the global scope collecting
    /// registers (for the map), user-op names, and context fields.  The
    /// `registerContext` callback is delivered via the supplied closure
    /// (the engine wires it to its `ContextDatabase`).
    pub(crate) fn build_xrefs(
        &mut self,
        error_pairs: &mut Vec<Vec<u8>>,
        mut register_context: impl FnMut(&[u8], i32, i32) -> KunaResult<()>,
    ) -> KunaResult<()> {
        let glb = self
            .symtab
            .get_global_scope()
            .ok_or_else(|| KunaError::sleigh("symbol table has no global scope"))?;
        for sym_id in glb.symbol_ids() {
            let sym = self
                .symtab
                .find_symbol_by_id(sym_id)
                .ok_or_else(|| KunaError::sleigh("undefined global symbol"))?;
            let name = sym.get_name();
            match sym.kind() {
                SymbolKind::Varnode(v) => {
                    let key = storage_from_varnode_data(v.get_fixed_varnode());
                    match self.varnode_xref.entry(key) {
                        Entry::Occupied(entry) => {
                            error_pairs.push(name.to_vec());
                            error_pairs.push(entry.get().clone());
                        }
                        Entry::Vacant(entry) => {
                            entry.insert(name.to_vec());
                        }
                    }
                }
                SymbolKind::UserOp(u) => {
                    let index = u.get_index() as usize; // C++ int4 index >= 0
                    while self.userop.len() <= index {
                        self.userop.push(Vec::new());
                    }
                    self.userop[index] = name.to_vec();
                }
                SymbolKind::Context(_) => {
                    let (sb, eb) = context_field_bits(sym)?;
                    register_context(name, sb, eb)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// C++ `SleighBase::reregisterContext`.
    pub(crate) fn reregister_context(
        &self,
        mut register_context: impl FnMut(&[u8], i32, i32) -> KunaResult<()>,
    ) -> KunaResult<()> {
        let glb = self
            .symtab
            .get_global_scope()
            .ok_or_else(|| KunaError::sleigh("symbol table has no global scope"))?;
        for sym_id in glb.symbol_ids() {
            let sym = self
                .symtab
                .find_symbol_by_id(sym_id)
                .ok_or_else(|| KunaError::sleigh("undefined global symbol"))?;
            if sym.get_type() == SymbolType::Context {
                let (sb, eb) = context_field_bits(sym)?;
                register_context(sym.get_name(), sb, eb)?;
            }
        }
        Ok(())
    }

    /// C++ `SleighBase::getRegister(const string&)`.
    pub fn get_register(&self, nm: &[u8]) -> KunaResult<VarnodeData> {
        let sym = self
            .symtab
            .find_symbol(nm)
            .ok_or_else(|| KunaError::sleigh(format!("Unknown register name: {}", lossy(nm))))?;
        match sym.kind() {
            SymbolKind::Varnode(v) => Ok(v.get_fixed_varnode().clone()),
            _ => Err(KunaError::sleigh(format!("Symbol is not a register: {}", lossy(nm)))),
        }
    }

    /// C++ `SleighBase::getRegisterName(AddrSpace*,uintb,int4)`.
    pub fn get_register_name(&self, base: &Rc<AddrSpace>, off: u64, size: i32) -> Vec<u8> {
        register_name_from_xref(&self.varnode_xref, base, off, size).to_vec()
    }

    /// C++ `SleighBase::getExactRegisterName`.
    pub fn get_exact_register_name(&self, base: &Rc<AddrSpace>, off: u64, size: i32) -> Vec<u8> {
        exact_register_name_from_xref(&self.varnode_xref, base, off, size).to_vec()
    }

    /// C++ `SleighBase::getAllRegisters`.
    // mutable_key_type: VarnodeStorage's interior-mutable space flags/shortcut
    // Cells do not participate in its Ord (space index, offset, size only), so
    // a key's order cannot change while it is in the map (same justification as
    // translate.rs get_all_registers / loadimage.rs).
    #[allow(clippy::mutable_key_type)]
    pub fn get_all_registers(&self) -> &std::collections::BTreeMap<VarnodeStorage, Vec<u8>> {
        &self.varnode_xref
    }

    /// C++ `SleighBase::getUserOpNames`.
    pub fn get_user_op_names(&self) -> &[Vec<u8>] {
        &self.userop
    }

    /// C++ `SleighBase::decodeSlaSpace`: read one space record of a `.sla`.
    /// `big_end_default` carries the processor endianness the C++ space
    /// constructors read from the (here-absent) Translate back-pointer.
    fn decode_sla_space(decoder: &mut dyn Decoder, big_end_default: bool) -> KunaResult<SlaSpace> {
        let elem_id = decoder.open_element()?;
        let mut index: i32 = 0;
        let mut address_size: i32 = 0;
        let mut delay: i32 = -1;
        let mut name: Vec<u8> = Vec::new();
        let mut wordsize: i32 = 1;
        let mut big_end = false;
        let mut flags: u32 = 0;
        loop {
            let attrib_id = decoder.get_next_attribute_id()?;
            if attrib_id == 0 {
                break;
            }
            if attrib_id == sla::ATTRIB_NAME {
                name = decoder.read_string()?;
            }
            // C++ ladder: first `if (NAME)`, then `if (INDEX) ... else if (...)`
            if attrib_id == sla::ATTRIB_INDEX {
                index = decoder.read_signed_integer()? as i32; // C++ implicit intb -> int4
            } else if attrib_id == sla::ATTRIB_SIZE {
                address_size = decoder.read_signed_integer()? as i32;
            } else if attrib_id == sla::ATTRIB_WORDSIZE {
                wordsize = decoder.read_signed_integer()? as i32;
            } else if attrib_id == sla::ATTRIB_BIGENDIAN {
                big_end = decoder.read_bool()?;
            } else if attrib_id == sla::ATTRIB_DELAY {
                delay = decoder.read_signed_integer()? as i32;
            } else if attrib_id == sla::ATTRIB_PHYSICAL && decoder.read_bool()? {
                flags |= addrspace_flags::hasphysical;
            }
        }
        decoder.close_element(elem_id)?;
        if index == 0 {
            return Err(KunaError::lowlevel("Expecting index attribute"));
        }
        let is_processor = elem_id != sla::ELEM_SPACE_UNIQUE && elem_id != sla::ELEM_SPACE_OTHER;
        if is_processor && (address_size == 0 || delay == -1 || name.is_empty()) {
            return Err(KunaError::lowlevel("Expecting size/delay/name attributes"));
        }
        Ok(SlaSpace {
            elem_id,
            index,
            address_size,
            delay,
            name,
            wordsize,
            big_end,
            big_end_default,
            flags,
        })
    }

    /// C++ `SleighBase::decodeSlaSpaces`.  `big_end` is the processor
    /// endianness (already set on `self.base` before this call).
    fn decode_sla_spaces(&mut self, decoder: &mut dyn Decoder, big_end: bool) -> KunaResult<()> {
        let elem_id = decoder.open_element_id(&sla::ELEM_SPACES)?;
        let defname = decoder.read_string_id(&sla::ATTRIB_DEFAULTSPACE)?;
        let mut records = Vec::new();
        while decoder.peek_element()? != 0 {
            records.push(Self::decode_sla_space(decoder, big_end)?);
        }
        decoder.close_element(elem_id)?;
        // The shared manager is mutated only during this initialization phase,
        // while the engine is still the sole `Rc` owner (no `glb` has cloned it
        // yet).  `Rc::get_mut` therefore always succeeds; a `None` would mean an
        // `Architecture`/`Funcdata` was wired before the `.sla` decoded, which
        // the build flow forbids.
        insert_sla_spaces(manager_get_mut(&mut self.manager), &records)?;
        let spc_index = match self.manager.get_space_by_name(&lossy(&defname)) {
            Some(spc) => spc.get_index(),
            None => {
                return Err(KunaError::lowlevel(format!(
                    "Bad 'defaultspace' attribute: {}",
                    lossy(&defname)
                )))
            }
        };
        manager_get_mut(&mut self.manager).set_default_code_space(spc_index)?;
        self.sla_spaces = records;
        self.default_space = spc_index;
        Ok(())
    }

    /// A copy of a translator fresh from [`Self::decode`] that shares nothing
    /// with it: a new space set built from the same `.sla` records, with every
    /// space reference in the symbol table and templates moved onto it. The
    /// register cross-reference and user-op names are rebuilt, and context
    /// variables registered, by [`Self::build_xrefs`] as a decode does.
    pub(crate) fn clone_decoded(
        &self,
        register_context: impl FnMut(&[u8], i32, i32) -> KunaResult<()>,
    ) -> KunaResult<SleighBase> {
        let mut manager = AddrSpaceManager::new();
        insert_sla_spaces(&mut manager, &self.sla_spaces)?;
        manager.set_default_code_space(self.default_space)?;
        let remap = SpaceRemap { manager: &manager };
        let mut symtab = self.symtab.clone();
        symtab.remap_spaces(&remap);
        let mut templates = self.templates.clone();
        for tpl in &mut templates {
            tpl.remap_spaces(&remap);
        }
        let mut copy = SleighBase {
            manager: Rc::new(manager),
            base: self.base.clone(),
            userop: Vec::new(),
            varnode_xref: std::collections::BTreeMap::new(),
            root: self.root,
            symtab,
            templates,
            maxdelayslotbytes: self.maxdelayslotbytes,
            unique_allocatemask: self.unique_allocatemask,
            num_sections: self.num_sections,
            indexer: self.indexer.clone(),
            registry: OnceCell::new(),
            sla_spaces: self.sla_spaces.clone(),
            default_space: self.default_space,
        };
        let mut error_pairs: Vec<Vec<u8>> = Vec::new();
        copy.build_xrefs(&mut error_pairs, register_context)?;
        if !error_pairs.is_empty() {
            return Err(KunaError::sleigh("Duplicate register pairs"));
        }
        Ok(copy)
    }

    /// C++ `SleighBase::decode`: parse the main `<sleigh>` tag from a `.sla`.
    /// `register_context` is the engine's `ContextDatabase::registerVariable`
    /// callback (invoked by `buildXrefs`).
    pub fn decode(
        &mut self,
        decoder: &mut dyn OpcodeDecoder,
        register_context: impl FnMut(&[u8], i32, i32) -> KunaResult<()>,
    ) -> KunaResult<()> {
        self.maxdelayslotbytes = 0;
        self.unique_allocatemask = 0;
        self.num_sections = 0;
        let mut version: i32 = 0;
        let el = decoder.open_element_id(&sla::ELEM_SLEIGH)?;
        let mut attrib = decoder.get_next_attribute_id()?;
        while attrib != 0 {
            if attrib == sla::ATTRIB_BIGENDIAN {
                let be = decoder.read_bool()?;
                self.base.set_big_endian(be);
            } else if attrib == sla::ATTRIB_ALIGN {
                self.base.alignment = decoder.read_signed_integer()? as i32; // C++ intb -> int4
            } else if attrib == sla::ATTRIB_UNIQBASE {
                let ub = decoder.read_unsigned_integer()? as u32; // C++ uintb -> uint4
                self.base.set_unique_base(ub);
            } else if attrib == sla::ATTRIB_MAXDELAY {
                self.maxdelayslotbytes = decoder.read_unsigned_integer()? as u32;
            } else if attrib == sla::ATTRIB_UNIQMASK {
                self.unique_allocatemask = decoder.read_unsigned_integer()? as u32;
            } else if attrib == sla::ATTRIB_NUMSECTIONS {
                self.num_sections = decoder.read_unsigned_integer()? as u32;
            } else if attrib == sla::ATTRIB_VERSION {
                version = decoder.read_signed_integer()? as i32;
            }
            attrib = decoder.get_next_attribute_id()?;
        }
        if version != sla::FORMAT_VERSION {
            return Err(KunaError::lowlevel(".sla file has wrong format"));
        }
        let big_end = self.base.is_big_endian();
        self.indexer.decode(decoder)?;
        self.decode_sla_spaces(decoder, big_end)?;

        // SymbolTable::decode needs the SleighBaseTrans boundary disjoint from the
        // &mut symtab borrow.  Move the symtab and templates out, decode, and
        // restore (the constant space is cloned out of the manager first).
        let const_space = self
            .manager
            .get_constant_space()
            .cloned()
            .ok_or_else(|| KunaError::sleigh("constant space not registered"))?;
        let mut symtab = std::mem::take(&mut self.symtab);
        let mut templates = std::mem::take(&mut self.templates);
        let decode_res = {
            let mut trans = TemplateDecoder {
                const_space,
                templates: &mut templates,
            };
            symtab.decode(decoder, &mut trans)
        };
        self.symtab = symtab;
        self.templates = templates;
        decode_res?;

        decoder.close_element(el)?;
        self.root = self
            .symtab
            .get_global_scope()
            .and_then(|s| s.find_symbol(b"instruction"));
        let mut error_pairs: Vec<Vec<u8>> = Vec::new();
        self.build_xrefs(&mut error_pairs, register_context)?;
        if !error_pairs.is_empty() {
            return Err(KunaError::sleigh("Duplicate register pairs"));
        }
        Ok(())
    }

    /// C++ `SleighBase::encodeSlaSpace` (sleighbase.cc:197-225): write one
    /// `<space>`/`<space_other>`/`<space_unique>` element fully describing an
    /// address space.  Mirrors the C++ attribute order exactly (name, index,
    /// bigendian, delay, size, optional wordsize, physical).
    fn encode_sla_space(&self, encoder: &mut dyn Encoder, spc: &AddrSpace) {
        let elem = if spc.get_type() == spacetype::IPTR_INTERNAL {
            &sla::ELEM_SPACE_UNIQUE
        } else if spc.is_other_space() {
            &sla::ELEM_SPACE_OTHER
        } else {
            &sla::ELEM_SPACE
        };
        encoder.open_element(elem);
        encoder.write_string(&sla::ATTRIB_NAME, spc.get_name().as_bytes());
        encoder.write_signed_integer(&sla::ATTRIB_INDEX, i64::from(spc.get_index()));
        encoder.write_bool(&sla::ATTRIB_BIGENDIAN, self.base.is_big_endian());
        encoder.write_signed_integer(&sla::ATTRIB_DELAY, i64::from(spc.get_delay()));
        encoder.write_signed_integer(&sla::ATTRIB_SIZE, i64::from(spc.get_addr_size()));
        if spc.get_word_size() > 1 {
            encoder.write_signed_integer(&sla::ATTRIB_WORDSIZE, i64::from(spc.get_word_size()));
        }
        encoder.write_bool(&sla::ATTRIB_PHYSICAL, spc.has_physical());
        encoder.close_element(elem);
    }

    /// C++ `SleighBase::encode` (sleighbase.cc:226-255): write the whole `.sla`
    /// element stream.  Opens `<sleigh>`, writes the header attributes
    /// (version/bigendian/align/uniqbase + the optional maxdelay/uniqmask/
    /// numsections), then the source-file indexer, the `<spaces>` block (skipping
    /// the internal constant/fspec/iop/join spaces), then the symbol table.
    ///
    /// This is the top-level orchestrator the SLEIGH compiler calls at the end of
    /// `run_compilation`.  Every sub-part (`SourceFileIndexer::encode`,
    /// `SymbolTable::encode`, and the per-symbol/pattern/semantics `encode`
    /// methods underneath) was already ported for the decoder round-trip and is
    /// reused verbatim.
    pub fn encode(&self, encoder: &mut dyn OpcodeEncoder) -> KunaResult<()> {
        encoder.open_element(&sla::ELEM_SLEIGH);
        encoder.write_signed_integer(&sla::ATTRIB_VERSION, i64::from(sla::FORMAT_VERSION));
        encoder.write_bool(&sla::ATTRIB_BIGENDIAN, self.base.is_big_endian());
        encoder.write_signed_integer(&sla::ATTRIB_ALIGN, i64::from(self.base.alignment));
        encoder
            .write_unsigned_integer(&sla::ATTRIB_UNIQBASE, u64::from(self.base.get_unique_base()));
        if self.maxdelayslotbytes > 0 {
            encoder
                .write_unsigned_integer(&sla::ATTRIB_MAXDELAY, u64::from(self.maxdelayslotbytes));
        }
        if self.unique_allocatemask != 0 {
            encoder
                .write_unsigned_integer(&sla::ATTRIB_UNIQMASK, u64::from(self.unique_allocatemask));
        }
        if self.num_sections != 0 {
            encoder
                .write_unsigned_integer(&sla::ATTRIB_NUMSECTIONS, u64::from(self.num_sections));
        }
        self.indexer.encode(encoder);

        encoder.open_element(&sla::ELEM_SPACES);
        let defaultspace = self
            .manager
            .get_default_code_space()
            .ok_or_else(|| KunaError::sleigh("no default code space to encode"))?
            .get_name()
            .as_bytes()
            .to_vec();
        encoder.write_string(&sla::ATTRIB_DEFAULTSPACE, &defaultspace);
        let n = self.manager.num_spaces();
        for i in 0..n {
            let spc = match self.manager.get_space(i) {
                None => continue,
                Some(s) => Rc::clone(s),
            };
            match spc.get_type() {
                spacetype::IPTR_CONSTANT
                | spacetype::IPTR_FSPEC
                | spacetype::IPTR_IOP
                | spacetype::IPTR_JOIN => continue,
                _ => {}
            }
            self.encode_sla_space(encoder, &spc);
        }
        encoder.close_element(&sla::ELEM_SPACES);

        self.manager
            .get_constant_space()
            .ok_or_else(|| KunaError::sleigh("constant space not registered"))?;
        self.symtab.encode(encoder, &self.templates)?;

        encoder.close_element(&sla::ELEM_SLEIGH);
        Ok(())
    }
}

impl Default for SleighBase {
    fn default() -> Self {
        SleighBase::new()
    }
}

/// Lossy UTF-8 view of a `.sla` byte-string name (identifiers are ASCII).
fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// One `<space>`/`<space_unique>`/`<space_other>` record of a `.sla`.
#[derive(Debug, Clone)]
struct SlaSpace {
    elem_id: u32,
    index: i32,
    address_size: i32,
    delay: i32,
    name: Vec<u8>,
    wordsize: i32,
    big_end: bool,
    big_end_default: bool,
    flags: u32,
}

impl SlaSpace {
    /// The space C++ `SleighBase::decodeSlaSpace` constructs for this record.
    fn build(&self) -> AddrSpace {
        if self.elem_id == sla::ELEM_SPACE_UNIQUE {
            // C++ new UniqueSpace(this,trans,index,flags): endianness from
            // the processor (Translate) — here threaded as big_end_default.
            UniqueSpace::new(self.index, self.flags, self.big_end_default)
        } else if self.elem_id == sla::ELEM_SPACE_OTHER {
            OtherSpace::new(self.index)
        } else {
            // C++ inits deadcodedelay = -1 and, since the sla space format never
            // carries it, the `if (deadcodedelay == -1)` always sets it to delay.
            AddrSpace::new(
                spacetype::IPTR_PROCESSOR,
                &lossy(&self.name),
                self.big_end,
                self.address_size as u32, // C++ int4 -> uint4 (validated non-zero)
                self.wordsize as u32,
                self.index,
                self.flags,
                self.delay,
                self.delay,
            )
        }
    }
}

/// C++ `SleighBase::decodeSlaSpaces`' inserts: the constant space, then each
/// `.sla` space in order.
fn insert_sla_spaces(manager: &mut AddrSpaceManager, records: &[SlaSpace]) -> KunaResult<()> {
    manager.insert_space(Rc::new(ConstantSpace::new()))?;
    for record in records {
        manager.insert_space(Rc::new(record.build()))?;
    }
    Ok(())
}

/// Moves space references onto the space with the same index in another
/// manager (see [`SleighBase::clone_decoded`]).
pub(crate) struct SpaceRemap<'a> {
    manager: &'a AddrSpaceManager,
}

impl SpaceRemap<'_> {
    pub(crate) fn space(&self, spc: &mut Rc<AddrSpace>) {
        *spc = Rc::clone(
            self.manager
                .get_space(spc.get_index())
                .expect("a decoded .sla space is in the rebuilt space set"),
        );
    }

    pub(crate) fn opt_space(&self, spc: &mut Option<Rc<AddrSpace>>) {
        if let Some(spc) = spc {
            self.space(spc);
        }
    }
}

/// Mutably borrow the shared manager during initialization (LOSS-132).  The
/// space set is mutated only while the engine is the sole `Rc` owner (before
/// any `glb` clones it), so `Rc::get_mut` always succeeds; a `None` is a build
/// ordering bug (the manager was shared too early).
fn manager_get_mut(manager: &mut Rc<AddrSpaceManager>) -> &mut AddrSpaceManager {
    Rc::get_mut(manager)
        .expect("engine address-space manager already shared (Rc not unique)")
}

/// C++ `ContextSymbol::getPatternValue()` -> `ContextField`'s start/end bits
/// (`buildXrefs`/`reregisterContext`).  The cast is unchecked in C++; the
/// Rust errors if the pattern value is not the expected `ContextField`.
fn context_field_bits(sym: &SleighSymbol) -> KunaResult<(i32, i32)> {
    match sym.get_pattern_value() {
        Some(PatternValue::ContextField(field)) => {
            Ok((field.get_start_bit(), field.get_end_bit()))
        }
        _ => Err(KunaError::sleigh("context symbol has no context field")),
    }
}

/// C++ raw-pointer equality over a possibly-null space and a non-null base.
fn space_eq(a: &Option<Rc<AddrSpace>>, base: &Rc<AddrSpace>) -> bool {
    matches!(a, Some(s) if Rc::ptr_eq(s, base))
}

/// The register cross-reference map type (location -> register name).
type VarnodeXref = std::collections::BTreeMap<VarnodeStorage, Vec<u8>>;

/// C++ `SleighBase::getRegisterName`, shared by the engine, base API and
/// register snapshots.
#[allow(clippy::mutable_key_type)]
pub(crate) fn register_name_from_xref<'a>(
    xref: &'a VarnodeXref,
    base: &Rc<AddrSpace>,
    off: u64,
    size: i32,
) -> &'a [u8] {
    let key = VarnodeStorage {
        space: Some(Rc::clone(base)),
        offset: off,
        size: size as u32, // C++ assigns int4 -> uint4 (size is non-negative)
    };
    // `--upper_bound(key)` is the greatest element <= key, so the starting
    // iterator is `range(.., Included(&key)).next_back()`.  (Using Excluded
    // here would skip an exact match — the F1 bug.)  `next_back() == None`
    // reproduces `iter == begin()` (nothing is <= key).
    let mut prev_iter = xref.range((std::ops::Bound::Unbounded, std::ops::Bound::Included(&key)));
    let Some((point, name)) = prev_iter.next_back() else {
        return &[];
    };
    if !space_eq(&point.space, base) {
        return &[];
    }
    let offbase = point.offset;
    // C++ `point.offset + point.size >= off + size`
    if point.offset.wrapping_add(u64::from(point.size)) >= off.wrapping_add(size as u64) {
        return name;
    }
    // Walk back through same-base, same-offset entries.
    let mut back = xref.range((std::ops::Bound::Unbounded, std::ops::Bound::Excluded(point)));
    while let Some((p, n)) = back.next_back() {
        if !space_eq(&p.space, base) || p.offset != offbase {
            return &[];
        }
        if p.offset.wrapping_add(u64::from(p.size)) >= off.wrapping_add(size as u64) {
            return n;
        }
    }
    &[]
}

/// C++ `SleighBase::getExactRegisterName` over a register cross-reference map.
#[allow(clippy::mutable_key_type)]
pub(crate) fn exact_register_name_from_xref<'a>(
    xref: &'a VarnodeXref,
    base: &Rc<AddrSpace>,
    off: u64,
    size: i32,
) -> &'a [u8] {
    let key = VarnodeStorage {
        space: Some(Rc::clone(base)),
        offset: off,
        size: size as u32, // C++ int4 -> uint4
    };
    xref.get(&key).map(Vec::as_slice).unwrap_or_default()
}

/// A standalone [`RegisterLookup`] snapshot built from the engine's register
/// cross-reference (the `varnode_xref` location->name map).  This is installed
/// on the engine's [`AddrSpaceManager`] (the kuna stand-in for the C++
/// `AddrSpace::trans` back-pointer) so the `<context_data>`/`<tracked_set>`
/// spec decode — and any later `Translate::getRegister`-by-name path — resolves
/// register names without an `Rc` cycle back into the owning [`crate::sleigh::Sleigh`].
///
/// It resolves names exactly as [`SleighBase`] does (the same factored
/// algorithms); the name->storage direction is the inverse of the same map.
#[derive(Debug)]
pub struct SnapshotRegisterLookup {
    /// location -> register name (clone of the engine `varnode_xref`).
    #[allow(clippy::mutable_key_type)]
    xref: VarnodeXref,
    /// register name -> storage (inverse of `xref`, for `getRegister`).
    by_name: std::collections::BTreeMap<Vec<u8>, VarnodeStorage>,
}

impl SnapshotRegisterLookup {
    /// Build the snapshot from a [`SleighBase`]'s register cross-reference.
    #[allow(clippy::mutable_key_type)]
    pub fn from_base(base: &SleighBase) -> SnapshotRegisterLookup {
        let xref = base.get_all_registers().clone();
        let mut by_name = std::collections::BTreeMap::new();
        for (storage, name) in xref.iter() {
            by_name.insert(name.clone(), storage.clone());
        }
        SnapshotRegisterLookup { xref, by_name }
    }
}

impl RegisterLookup for SnapshotRegisterLookup {
    fn get_register(&self, nm: &str) -> KunaResult<VarnodeStorage> {
        // C++ `SleighBase::getRegister` throws SleighError on an unknown name.
        self.by_name
            .get(nm.as_bytes())
            .cloned()
            .ok_or_else(|| KunaError::sleigh(format!("Unknown register name: {nm}")))
    }

    fn get_register_name(&self, base: &Rc<AddrSpace>, off: u64, size: i32) -> String {
        String::from_utf8_lossy(register_name_from_xref(&self.xref, base, off, size)).into_owned()
    }

    fn get_exact_register_name(&self, base: &Rc<AddrSpace>, off: u64, size: i32) -> String {
        String::from_utf8_lossy(exact_register_name_from_xref(&self.xref, base, off, size))
            .into_owned()
    }
}

/// Decodes constructor templates into the arena during symbol-table restore.
struct TemplateDecoder<'a> {
    const_space: Rc<AddrSpace>,
    templates: &'a mut Vec<ConstructTpl>,
}

impl SleighBaseTrans for TemplateDecoder<'_> {
    fn get_constant_space(&self) -> Rc<AddrSpace> {
        Rc::clone(&self.const_space)
    }

    fn decode_construct_tpl(
        &mut self,
        decoder: &mut dyn OpcodeDecoder,
    ) -> KunaResult<(i32, ConstructTplHandle)> {
        let mut tpl = ConstructTpl::new();
        let sectionid = tpl.decode(decoder)?;
        let handle = self.templates.len();
        self.templates.push(tpl);
        Ok((sectionid, handle))
    }
}

impl SleighBase {
    /// Convenience: the manager owning the spaces (for the engine).
    pub fn manager(&self) -> &AddrSpaceManager {
        &self.manager
    }

    /// Share the single address-space manager (LOSS-132): hand out a cloned
    /// [`Rc`] so the `Architecture` / `Funcdata::glb` references the **same**
    /// space set the lift populated (same `Rc<AddrSpace>` identities, same
    /// indices), exactly as the C++ `Architecture` *is* its `AddrSpaceManager`.
    pub fn manager_rc(&self) -> Rc<AddrSpaceManager> {
        Rc::clone(&self.manager)
    }

    /// Mutably borrow the single manager during initialization (the
    /// `Architecture::restoreFromSpec` fspec/iop/join insert).  Requires the
    /// engine still be the sole `Rc` owner — true before any `glb` is built.
    pub fn manager_mut(&mut self) -> &mut AddrSpaceManager {
        manager_get_mut(&mut self.manager)
    }

    /// XML name lookup for the SLEIGH format, initialized on first use.
    pub fn registry(&self) -> &IdRegistry {
        self.registry.get_or_init(|| {
            let mut registry = IdRegistry::with_base_ids();
            crate::translate::register_translate_ids(&mut registry);
            crate::globalcontext::register_globalcontext_ids(&mut registry);
            sla::register_sla_ids(&mut registry);
            registry
        })
    }
}

// ---------------------------------------------------------------------------
// Compiler-facing symbol and template construction.
// ---------------------------------------------------------------------------
impl SleighBase {
    /// Read access to the symbol table (`SleighBase::symtab`).
    pub fn symtab(&self) -> &SymbolTable {
        &self.symtab
    }

    /// Mutable access to the symbol table (the compiler builds into it).
    pub fn symtab_mut(&mut self) -> &mut SymbolTable {
        &mut self.symtab
    }

    /// Set the root subtable symbol id (C++ `root = ...`).
    pub fn set_root(&mut self, id: u32) {
        self.root = Some(id);
    }

    /// Get the root subtable symbol id (C++ `root`).
    pub fn get_root(&self) -> Option<u32> {
        self.root
    }

    /// Read access to the `ConstructTpl` arena (C++ template store).
    pub fn templates(&self) -> &[ConstructTpl] {
        &self.templates
    }

    /// Mutable access to an arena-owned template by its handle.
    pub fn template_mut(&mut self, handle: ConstructTplHandle) -> Option<&mut ConstructTpl> {
        self.templates.get_mut(handle)
    }

    /// Push a parsed `ConstructTpl` into the arena, returning its handle
    /// (C++ stores the `ConstructTpl *` directly; the kuna boundary keys by index).
    pub fn add_template(&mut self, tpl: ConstructTpl) -> ConstructTplHandle {
        let handle = self.templates.len();
        self.templates.push(tpl);
        handle
    }

    /// Set the C++ `numSections` field (the maximum named-section count).
    pub fn set_num_sections(&mut self, n: u32) {
        self.num_sections = n;
    }

    /// C++ `numSections`.
    pub fn get_num_sections(&self) -> u32 {
        self.num_sections
    }

    /// C++ `maxdelayslotbytes`: the largest byte count any constructor gives
    /// `delayslot`, `0` for a language with none. Slots counted in instructions
    /// are not in it; see [`Self::has_delay_slots`].
    pub fn max_delay_slot_bytes(&self) -> u32 {
        self.maxdelayslotbytes
    }

    /// Does any constructor use `delayslot` or `delayslot_issues`?
    ///
    /// A decode on a delay-slot language reaches past the instruction it was
    /// asked for -- `one_instruction` decodes the slot too, inside the same call
    /// -- so an address-range partition of the program is not a clean cut there.
    pub fn has_delay_slots(&self) -> bool {
        // Only crossbuilds and issue-counted groups reserve address bits.
        self.maxdelayslotbytes != 0
            || (self.unique_allocatemask != 0 && self.templates.iter().any(|tpl| tpl.delay_issues() != 0))
    }

    /// (kuna) Does the loaded language contain a SLEIGH `globalset`?
    ///
    /// A `globalset` compiles to a [`ContextChange::Commit`] on the constructor
    /// that carries it, and `Sleigh::apply_commits` turns it into a WRITE of the
    /// engine's `ContextDatabase` at an address other than the one being decoded
    /// -- the ARM `TMode` / MIPS `ISA_MODE` mechanism that makes a branch target
    /// decode as Thumb or MIPS16. It is the one thing that makes a decode depend
    /// on which addresses were decoded before it, and so on the visit order of
    /// the walk that issued them.
    ///
    /// `false` therefore means `decode_one` is a pure function of (address,
    /// image bytes, context values) for this language. It is a property of the
    /// spec, decided here from what was actually decoded, not an architecture
    /// allow-list: 32- and 64-bit x86, AARCH64, RISCV, Sparc, SuperH and Z80
    /// answer `false`; ARM, MIPS, PowerPC, PA-RISC, PIC, M16C and 16-bit x86
    /// (its real-mode code segment) answer `true`.
    pub fn has_context_commits(&self) -> bool {
        for id in 0..self.symtab.num_symbols() {
            let Some(sym) = self.symtab.find_symbol_by_id(id as u32) else {
                continue; // cast: symbol id, `symbollist` is indexed by uintm
            };
            let Some(sub) = sym.as_subtable() else {
                continue;
            };
            for i in 0..sub.get_num_constructors() {
                let Ok(ct) = sub.get_constructor(i as u32) else {
                    continue; // cast: constructor id, C++ `uintm`
                };
                if ct
                    .get_context_changes()
                    .iter()
                    .any(|c| matches!(c, ContextChange::Commit(_)))
                {
                    return true;
                }
            }
        }
        false
    }

    /// Bump the maximum delay-slot byte count (C++ `maxdelayslotbytes`).
    pub fn set_max_delay_slot_bytes(&mut self, n: u32) {
        if n > self.maxdelayslotbytes {
            self.maxdelayslotbytes = n;
        }
    }

    /// C++ `unique_allocatemask`.
    pub fn set_unique_allocatemask(&mut self, mask: u32) {
        self.unique_allocatemask = mask;
    }

    /// C++ `unique_allocatemask`.
    pub fn get_unique_allocatemask(&self) -> u32 {
        self.unique_allocatemask
    }

    /// C++ `Translate::setBigEndian`.
    pub fn set_big_endian(&mut self, val: bool) {
        self.base.set_big_endian(val);
    }

    /// C++ `Translate::isBigEndian`.
    pub fn is_big_endian(&self) -> bool {
        self.base.is_big_endian()
    }

    /// C++ `Translate::setAlignment` (`alignment = val`).
    pub fn set_alignment(&mut self, val: i32) {
        self.base.alignment = val;
    }

    /// C++ `Translate::getUniqueBase`.
    pub fn get_unique_base(&self) -> u32 {
        self.base.get_unique_base()
    }

    /// C++ `Translate::setUniqueBase`.  Unlike the guarded
    /// [`TranslateBase::set_unique_base`], the compiler needs the raw set used
    /// by `getUniqueAddr`/`checkUniqueAllocation` (both only ever increase it,
    /// so the guard is equivalent, but mirror C++ exactly).
    pub fn set_unique_base(&mut self, val: u32) {
        self.base.set_unique_base(val);
    }

    /// Source filenames referenced by constructor metadata.
    pub fn indexer(&self) -> &SourceFileIndexer {
        &self.indexer
    }

    /// Registers source filenames while constructing the symbol table.
    pub fn indexer_mut(&mut self) -> &mut SourceFileIndexer {
        &mut self.indexer
    }

    /// C++ `AddrSpaceManager::insertSpace`.
    pub fn insert_space(&mut self, spc: Rc<AddrSpace>) -> KunaResult<()> {
        manager_get_mut(&mut self.manager).insert_space(spc)
    }

    /// C++ `numSpaces`.
    pub fn num_spaces(&self) -> i32 {
        self.manager.num_spaces()
    }

    /// C++ `getConstantSpace`.
    pub fn constant_space(&self) -> Option<Rc<AddrSpace>> {
        self.manager.get_constant_space().cloned()
    }

    /// C++ `getUniqueSpace`.
    pub fn unique_space(&self) -> Option<Rc<AddrSpace>> {
        self.manager.get_unique_space().cloned()
    }

    /// C++ `getDefaultCodeSpace` (None until a `default` space is declared).
    pub fn default_code_space(&self) -> Option<Rc<AddrSpace>> {
        self.manager.get_default_code_space().cloned()
    }

    /// C++ `setDefaultCodeSpace(index)`.
    pub fn set_default_code_space(&mut self, index: i32) -> KunaResult<()> {
        manager_get_mut(&mut self.manager).set_default_code_space(index)
    }

    /// Look up a space by name (C++ `getSpaceByName`).
    pub fn space_by_name(&self, nm: &str) -> Option<Rc<AddrSpace>> {
        self.manager.get_space_by_name(nm).cloned()
    }

    /// C++ `SleighCompile::predefinedSymbols` space half: create the const,
    /// OTHER, and unique spaces and insert them.  The symbol half (the
    /// `SpaceSymbol`/`StartSymbol`/… additions) is done by the driver since it
    /// owns symbol-add error reporting.  Returns the three spaces.
    pub fn create_predefined_spaces(
        &mut self,
    ) -> KunaResult<(Rc<AddrSpace>, Rc<AddrSpace>, Rc<AddrSpace>)> {
        let big = self.is_big_endian();
        let constant = Rc::new(ConstantSpace::new());
        self.insert_space(Rc::clone(&constant))?;
        let other = Rc::new(OtherSpace::new(OtherSpace::INDEX));
        self.insert_space(Rc::clone(&other))?;
        let unique_index = self.num_spaces();
        let unique = Rc::new(UniqueSpace::new(unique_index, 0, big));
        self.insert_space(Rc::clone(&unique))?;
        Ok((constant, other, unique))
    }

    /// C++ `SleighCompile::newSpace`: build a `IPTR_PROCESSOR` space with the
    /// parsed qualities and insert it.  Returns the new space.
    #[allow(clippy::too_many_arguments)]
    pub fn new_processor_space(
        &mut self,
        name: &str,
        size: u32,
        wordsize: u32,
        is_register: bool,
    ) -> KunaResult<Rc<AddrSpace>> {
        let big = self.is_big_endian();
        let index = self.num_spaces();
        let delay = if is_register { 0 } else { 1 };
        let spc = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            name,
            big,
            size,
            wordsize,
            index,
            addrspace_flags::hasphysical,
            delay,
            delay,
        ));
        self.insert_space(Rc::clone(&spc))?;
        Ok(spc)
    }
}

// ---------------------------------------------------------------------------
// SnippetLanguage (pcodeparse.cc:3215 PcodeSnippet::lex + the SleighBase
// surface PcodeSnippet pulls — getDefaultCodeSpace/getConstantSpace/
// getUniqueSpace/numSpaces/getSpace).  Lets `parse_inject` compile a
// `<callotherfixup>`/`<callfixup>` body against the real loaded language.
// ---------------------------------------------------------------------------

impl crate::pcodeparse::SnippetLanguage for SleighBase {
    /// C++ `sleigh->findSymbol(name)`, classified by `PcodeSnippet::lex`'s
    /// `switch(sym->getType())`.  Returns `None` for an unknown name (the lexer
    /// then falls through to STRING) and for symbol kinds the snippet compiler
    /// deliberately keeps invisible (the C++ `dummy_symbol`/`default` arms).
    fn find_snippet_symbol(&self, name: &[u8]) -> Option<crate::pcodeparse::SnippetSymbol> {
        use crate::pcodeparse::SnippetSymbol;
        let sym = self.find_symbol(name)?;
        match sym.kind() {
            // case space_symbol: yylval.spacesym; return SPACESYM
            SymbolKind::Space(s) => Some(SnippetSymbol::Space(Rc::clone(s.get_space()))),
            // case userop_symbol: yylval.useropsym; return USEROPSYM
            SymbolKind::UserOp(u) => Some(SnippetSymbol::UserOp(u.clone())),
            // case varnode_symbol: yylval.varsym; return VARSYM
            SymbolKind::Varnode(v) => Some(SnippetSymbol::Varnode(v.clone(), name.to_vec())),
            // case operand_symbol: yylval.operandsym; return OPERANDSYM
            SymbolKind::Operand(o) => Some(SnippetSymbol::Operand(o.get_index(), name.to_vec())),
            // case start/end/next2/flowdest/flowref: return JUMPSYM
            SymbolKind::Start(_) => Some(SnippetSymbol::Start(name.to_vec())),
            SymbolKind::End(_) => Some(SnippetSymbol::End(name.to_vec())),
            SymbolKind::Next2(_) => Some(SnippetSymbol::Next2(name.to_vec())),
            SymbolKind::FlowDest(_) => Some(SnippetSymbol::FlowDest(name.to_vec())),
            SymbolKind::FlowRef(_) => Some(SnippetSymbol::FlowRef(name.to_vec())),
            // The translator may have other symbols (value/context/subtable/…)
            // that the snippet compiler does not want visible: the C++ `default`
            // arm falls through to STRING (no special symbol).
            _ => None,
        }
    }

    /// C++ `sleigh->getDefaultCodeSpace()`.
    fn get_default_code_space(&self) -> Rc<AddrSpace> {
        Rc::clone(
            self.manager()
                .get_default_code_space()
                .expect("SnippetLanguage: no default code space"),
        )
    }

    /// C++ `sleigh->getConstantSpace()`.
    fn get_constant_space(&self) -> Rc<AddrSpace> {
        Rc::clone(self.manager().get_constant_space().expect("SnippetLanguage: no constant space"))
    }

    /// C++ `sleigh->getUniqueSpace()`.
    fn get_unique_space(&self) -> Rc<AddrSpace> {
        Rc::clone(self.manager().get_unique_space().expect("SnippetLanguage: no unique space"))
    }

    /// C++ `sleigh->numSpaces()`.
    fn num_spaces(&self) -> i32 {
        self.manager().num_spaces()
    }

    /// C++ `sleigh->getSpace(i)`.
    fn get_space(&self, i: i32) -> Option<Rc<AddrSpace>> {
        self.manager().get_space(i).cloned()
    }
}
