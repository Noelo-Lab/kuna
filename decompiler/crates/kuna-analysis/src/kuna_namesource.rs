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
    /// protocols and methods, and Swift type descriptors.
    RuntimeMetadata,
    /// A signature database matched the function's bytes: FID, FLIRT or a Rust
    /// profile.
    Signature,
    /// The function's body identifies a known routine: the x87 and MSVC `ftol`
    /// helpers, and Swift's runtime helpers.
    KnownBody,
    /// A name the analysis composes from what it found rather than reads: `main`
    /// found from the start code, `_INIT_<n>`, an RTTI or Itanium constructor
    /// name, a jump thunk's `j_<target>`, an Objective-C selector stub, an
    /// Android binder fallback name, a CMSIS vector handler name, a PE import by
    /// ordinal no table names, and the labels the loader or an analysis gives
    /// data (a relocatable object's `ptr_<name>` word, `selRef_<selector>`,
    /// `AddrTable<addr>`).
    Composed,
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
/// ([`crate::demangle::demangle_raw`]), or `raw` itself when it demangles
/// nothing.
pub fn full_name(raw: &str) -> String {
    crate::demangle::demangle_raw(raw).unwrap_or_else(|| raw.to_string())
}

/// The binding an object file's symbol table states for `sym`: `weak`,
/// `local` or `global`, else `unknown`.
pub fn symbol_binding<'data, S: object::ObjectSymbol<'data>>(sym: &S) -> &'static str {
    if sym.is_weak() {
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
}
