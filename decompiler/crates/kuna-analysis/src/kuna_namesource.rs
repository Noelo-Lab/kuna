//! (kuna) Where a function or data name comes from, and how its source spells it.
//!
//! A name the engine registers is often not the spelling its source states: the
//! loader demangles a symbol to its qualified name and sanitizes it, a Mach-O
//! import loses its leading `_`, and an analysis composes names no table holds.
//! A `sub_` or `FUN_` prefix proves nothing either way, since a binary may carry
//! a symbol so named. So every name keeps a [`NameOrigin`] from the place it is
//! registered: the [`NameSource`] that states it, and the source's own spelling.

/// The kind of fact a name comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NameSource {
    /// The image's own symbol tables: a symbol, export or import the loader
    /// reads (ELF `.symtab`/`.dynsym` and import relocations, a PE's export and
    /// import tables, Mach-O symbols, export trie and binds, COFF symbols, an XML
    /// image's `<symbol>` list).
    SymbolTable,
    /// A name a fixed table gives an id the image states, with no body or
    /// signature compared: a PE import by ordinal that a built-in export table
    /// names (`loader::kuna_peordinal`).
    OrdinalTable,
    /// Debug information the image carries: DWARF, a PDB, Go's `pclntab`, a
    /// Compaq Visual Fortran `.trace` section.
    DebugInfo,
    /// A language runtime's metadata in the image: Objective-C classes,
    /// protocols and methods, Swift type descriptors, and Go's itabs.
    RuntimeMetadata,
    /// A signature database matched the function's bytes: FID, FLIRT, a Rust
    /// profile, or the C runtime fingerprint table (`crtnames`).
    Signature,
    /// The function's body identifies a known routine: the x87 and MSVC `ftol`
    /// helpers, Swift's runtime helpers, and the C runtime functions `crtbehave`
    /// names from what they do.
    KnownBody,
    /// A name the analysis composes from what it found rather than reads: `main`
    /// found from the start code, `_INIT_<n>`, an RTTI or Itanium constructor
    /// name, a jump thunk's `j_<target>`, an Objective-C selector stub, an
    /// Android binder fallback name, a CMSIS vector handler name, a PE import by
    /// ordinal no table names, and the labels the loader or an analysis gives
    /// data (a relocatable object's `ptr_<name>` word, `selRef_<selector>`,
    /// `AddrTable<addr>`).
    Composed,
    /// The Mach-O `LC_MAIN` convention (`machomain`): `main` for the entry
    /// `LC_MAIN` states, in an image whose `LC_BUILD_VERSION` lists Apple's
    /// linker or LLVM's (tool `LD` or `LLD`), whose entry is `_main` unless
    /// `-e` names another, with no Go marker and no symbol or export naming
    /// the entry. The image does not record `-e`, so an entry linked with it
    /// is named `main` all the same.
    LcMainConvention,
    /// A placeholder for an address nothing names (`sub_<addr>`, `FUN_<addr>`).
    Placeholder,
    /// The caller declared it: a console `map function`, a declaration file, an
    /// assertion, a memory map's named entry.
    Declared,
}

/// A registered name's source and that source's own spelling of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NameOrigin {
    pub source: NameSource,
    /// The spelling the source states, before demangling, sanitizing or
    /// bounding; `None` when the registered name is that spelling.
    pub raw: Option<String>,
}

impl NameOrigin {
    /// A name its source spells exactly as it is registered.
    pub fn new(source: NameSource) -> Self {
        Self { source, raw: None }
    }

    /// A name whose source spells it `raw`; `raw` is dropped when it is `name`,
    /// and when it is empty (the source states no spelling of its own).
    pub fn spelled(source: NameSource, name: &str, raw: impl Into<String>) -> Self {
        let raw = raw.into();
        Self { source, raw: (!raw.is_empty() && raw != name).then_some(raw) }
    }

    /// The source's spelling of `name`, which this origin describes.
    pub fn raw_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.raw.as_deref().unwrap_or(name)
    }

    /// This origin for a name registered as `registered` after the engine
    /// rewrote `given` (scope-path bounding): the spelling stays the source's.
    pub fn rewritten(mut self, given: &str, registered: &str) -> Self {
        if self.raw.is_none() && given != registered {
            self.raw = Some(given.to_string());
        }
        self
    }
}

impl From<NameSource> for NameOrigin {
    fn from(source: NameSource) -> Self {
        Self::new(source)
    }
}

/// The demangler's full form of `raw`, with its parameter list
/// ([`crate::demangle::demangle_raw`], else `undname` for an MSVC name only it
/// reads, as [`crate::demangle::demangle_name`] falls back), or `raw` itself
/// when it demangles nothing.
pub fn full_name(raw: &str) -> String {
    crate::demangle::demangle_raw(raw)
        .or_else(|| raw.starts_with('?').then(|| undname::demangle(raw, undname::Flags::empty()).ok()).flatten())
        .filter(|full| !full.is_empty() && full != raw)
        .unwrap_or_else(|| raw.to_string())
}

/// The binding an object file's symbol table states for `sym`: `weak`,
/// `local` or `global`, else `unknown`. An ELF symbol's is its `st_info`
/// binding: `STB_LOCAL`, `STB_GLOBAL` and `STB_WEAK` read as those, and any
/// other (`STB_GNU_UNIQUE`, the OS and processor ranges) as `unknown`, since
/// `object`'s `is_global` is only "not local". An undefined Mach-O symbol is
/// `weak` only with `N_WEAK_REF` (0x40), the import that may be missing. Its
/// 0x80 is `N_REF_TO_WEAK`, a strong reference to a weak definition, and not
/// the `N_WEAK_DEF` it is on a definition (`mach-o/nlist.h`); `object`'s
/// `is_weak` tests both bits.
pub fn symbol_binding<'data, S: object::ObjectSymbol<'data>>(sym: &S) -> &'static str {
    if let object::SymbolFlags::Elf { st_info, .. } = sym.flags() {
        return match st_info >> 4 {
            object::elf::STB_LOCAL => "local",
            object::elf::STB_GLOBAL => "global",
            object::elf::STB_WEAK => "weak",
            _ => "unknown",
        };
    }
    let weak = match sym.flags() {
        object::SymbolFlags::MachO { n_desc } if sym.is_undefined() => n_desc & object::macho::N_WEAK_REF != 0,
        _ => sym.is_weak(),
    };
    if weak {
        "weak"
    } else if sym.is_local() {
        "local"
    } else if sym.is_global() {
        "global"
    } else {
        "unknown"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spelling_equal_to_the_name_is_not_kept() {
        assert_eq!(NameOrigin::spelled(NameSource::SymbolTable, "main", "main").raw, None);
        assert_eq!(NameOrigin::spelled(NameSource::DebugInfo, "f", "").raw, None);
        let origin = NameOrigin::spelled(NameSource::SymbolTable, "ns::f", "_ZN2ns1fEv");
        assert_eq!(origin.raw_name("ns::f"), "_ZN2ns1fEv");
        assert_eq!(NameOrigin::new(NameSource::Composed).raw_name("j_puts"), "j_puts");
    }

    #[test]
    fn a_rewritten_name_keeps_the_given_spelling() {
        let origin = NameOrigin::new(NameSource::Declared).rewritten("a::b::c", "c");
        assert_eq!(origin.raw.as_deref(), Some("a::b::c"));
        let kept = NameOrigin::spelled(NameSource::SymbolTable, "x", "_x").rewritten("x", "y");
        assert_eq!(kept.raw.as_deref(), Some("_x"));
    }

    #[test]
    fn the_full_name_is_the_demangled_signature_or_the_raw_name() {
        assert_eq!(full_name("_ZN2ns1fEi"), "ns::f(int)");
        assert_eq!(full_name("main"), "main");
    }

    /// (kuna) An MSVC name msvc-demangler rejects has `undname`'s full form,
    /// as its registered name is `undname`'s (the seven constructs of
    /// `demangle::msvc_constructs_msvc_demangler_rejects`); a name
    /// msvc-demangler reads keeps its form.
    #[test]
    fn an_msvc_name_only_undname_reads_has_its_full_form() {
        assert_eq!(
            full_name("??__M@YA?AUstrong_ordering@std@@AEBVQString@@0@Z"),
            "struct std::strong_ordering __cdecl operator<=>(class QString const &, class QString const &)"
        );
        for raw in [
            "??$_Max_vectorized@$$CBH@std@@YA?A_PQEBH0@Z",
            "??$staticMetaObject@$1?staticMetaObject@QFile@@2UQMetaObject@@B@QMetaObject@@SAPEBU0@XZ",
            "??$lower_bound@PEBUWindowsData@QtTimeZoneCldr@@VQByteArray@@P6A_NU12@VQByteArrayView@@@_E@std@@YAPEBUWindowsData@QtTimeZoneCldr@@PEBU12@QEBU12@AEBVQByteArray@@P6A_NU12@VQByteArrayView@@@_E@Z",
            "?detachAndGrow@?$QArrayDataPointer@P6AXXZ@@QEAAXW4GrowthPosition@QArrayData@@_JPEAPEBQ6AXXZPEAU1@@Z",
            "?error@QDtlsBasePrivate@@$4PPPPPPPM@A@EBA?AW4QDtlsError@@XZ",
            "??_EQDtlsBasePrivate@@$4PPPPPPPM@A@EAAPEAXI@Z",
        ] {
            assert_eq!(crate::demangle::demangle_raw(raw), None, "{raw}");
            let full = full_name(raw);
            assert!(full != raw && full.contains('('), "{raw}: {full}");
        }
        let read = "?foo@Bar@@QEAAXXZ";
        assert_eq!(Some(full_name(read)), crate::demangle::demangle_raw(read));
    }
}
