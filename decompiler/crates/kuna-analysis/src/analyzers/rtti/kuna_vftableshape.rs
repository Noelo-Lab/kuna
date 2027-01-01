//! (kuna `vftableshape`) MSVC vftables recovered by shape, for an image built
//! without RTTI (`/GR-`).
//!
//! The `rtti` pass reaches a vftable from its CompleteObjectLocator, which a
//! `/GR-` build does not emit, so such an image keeps every vftable as raw
//! `.rdata`. What survives is the table itself and the code that installs it: a
//! vftable is a run of pointers into executable code, inside read-only data,
//! and a constructor or destructor stores its address into the object it was
//! called on.
//!
//! A candidate is a run of at least two pointer-width words in a read-only,
//! non-executable section, each an address inside an executable section. Each
//! address inside a run that an instruction operand materializes starts a
//! table, and the table ends at the next such address or at the end of the run
//! (MSVC lays tables out back to back). A table is kept when a function stores
//! its address through its own `this` at offset 0 (the first parameter of the
//! method convention, followed through copies and frame spills along the
//! fall-through path; the walk of [`super::kuna_itaniumctors`]) and one of its
//! slots reads or writes through its own first parameter, so the table holds
//! methods rather than functions of integers, while none treats that
//! parameter's first word as anything but a vptr (a comparator or a handler of
//! a context struct reads, compares or updates a number there, a callback
//! stores a global's address or a pointer into the object; an Itanium method
//! returning by value may build its result there), or one of them stores the
//! table itself at offset 0 (its class's destructor). A thunk that adjusts
//! `this` and jumps is judged by the method it reaches. That function also
//! installs what it stores at a positive offset (a secondary vftable of a
//! class with several bases) when that table passes the same test, since a
//! constructor also points members at constant callback tables. A function
//! that only builds an object on its stack, passes the address or loads
//! through it is no evidence. A table the `rtti` pass names is left to it.
//!
//! Each kept table is named `vftable_<addr>`, each slot after the first
//! `vftable_<addr>_slot_0x<off>` (the first slot is the table's own address;
//! no `::`, which C output would print as the bare `slot_0x<off>`), the slot
//! array is marked read-only and each slot target is a function entry.
//! Tables the linker folded with `/OPT:ICF` share one address and so one name.
//! Slot targets keep their names: the table names the data, not the code.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use object::read::{Object, ObjectSection};
use object::{BinaryFormat, SectionFlags};

use super::kuna_itaniumctors::{earliest_entry, hex_literals, Stored, Walker};
use super::vftable::TextRanges;
use crate::sourcelang::{detect_compiler_pe, has_rich_header, Compiler};
use crate::kuna_namesource::{NameOrigin, NameSource};
use crate::listing::Listing;
use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase, SymFact, SymKind};

/// How far a store of a table's address is looked for from a function's entry.
pub(super) const MAX_INSNS: usize = 256;

/// The fewest code pointers a run must hold to be a candidate.
const MIN_RUN: usize = 2;

/// The `vftableshape` pass: a Listing consumer, PE only.
#[derive(Default)]
pub struct VftableShapePass;

impl AnalysisPass for VftableShapePass {
    fn phase(&self) -> Phase {
        Phase::P1
    }

    fn id(&self) -> &'static str {
        "vftableshape"
    }

    fn run(&self, ctx: &AnalysisCtx) -> AnalysisOutput {
        let mut out = AnalysisOutput::default();
        if ctx.file.format() != BinaryFormat::Pe {
            return out;
        }
        let Some(listing) = ctx.listing.filter(|l| l.has_assembly()) else {
            return out;
        };
        let ptr: u64 = if ctx.file.is_64() { 8 } else { 4 };
        let text = TextRanges::new(ctx.file);
        let runs = pointer_runs(ctx.file, &text, ptr);
        if runs.is_empty() {
            return out;
        }
        let refs = materialized(listing, &runs, ptr);
        if refs.is_empty() {
            return out;
        }
        let model = (!ctx.file.is_64())
            .then(|| ctx.arch.get_model("__thiscall"))
            .flatten()
            .or_else(|| ctx.arch.default_fp());
        let Some(walker) = model.and_then(|m| Walker::with_model(ctx, m)) else {
            return out;
        };
        let named = if ctx.arch.analysis_rtti {
            super::rtti_vftables(ctx)
        } else {
            BTreeSet::new()
        };
        let tables = tables(&runs, &refs, &named, ptr);
        let rodata: Vec<(u64, u64)> = ctx
            .file
            .sections()
            .filter(|s| s.size() > 0 && read_only_data(s.flags()))
            .map(|s| (s.address(), s.address().saturating_add(s.size())))
            .collect();
        let in_rodata = |v: u64| rodata.iter().any(|&(lo, hi)| (lo..hi).contains(&v));
        let itanium = itanium_abi(ctx.file, ctx.bytes);
        let kept = installed(&walker, &refs, &tables, ptr, &in_rodata, itanium);
        let kept: Vec<&Table> = tables.iter().filter(|t| kept.contains(&t.base) && !named.contains(&t.base)).collect();
        for table in &kept {
            emit(table, ptr, &mut out);
        }
        if !kept.is_empty() {
            super::kuna_vftabletypes::emit(&walker, listing, &refs, &kept, ptr, itanium, &mut out);
        }
        out
    }
}

/// A run of consecutive code pointers: its first word's address and each word.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Run {
    start: u64,
    slots: Vec<u64>,
}

impl Run {
    fn end(&self, ptr: u64) -> u64 {
        self.start + self.slots.len() as u64 * ptr
    }
}

/// One recovered table: its address and slot targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Table {
    pub(super) base: u64,
    pub(super) slots: Vec<u64>,
}

/// A section the loader maps readable, initialized and neither writable nor
/// executable (`.rdata`).
fn read_only_data(flags: SectionFlags) -> bool {
    use object::pe::{
        IMAGE_SCN_CNT_CODE, IMAGE_SCN_CNT_INITIALIZED_DATA, IMAGE_SCN_MEM_EXECUTE,
        IMAGE_SCN_MEM_READ, IMAGE_SCN_MEM_WRITE,
    };
    let SectionFlags::Coff { characteristics: c } = flags else {
        return false;
    };
    c & IMAGE_SCN_CNT_INITIALIZED_DATA != 0
        && c & IMAGE_SCN_MEM_READ != 0
        && c & (IMAGE_SCN_MEM_WRITE | IMAGE_SCN_MEM_EXECUTE | IMAGE_SCN_CNT_CODE) == 0
}

/// Does the image follow the Itanium C++ ABI (MinGW g++, or clang targeting
/// MinGW), which passes a by-value result slot before `this`? Evidence of the
/// MSVC ABI settles it first, since one MinGW-built C object linked into an
/// MSVC program leaves its toolchain record there: a Rich header, or an import
/// [`msvc_import`] recognizes. The Itanium evidence is the MinGW `GCC:`
/// toolchain record ([`detect_compiler_pe`]), an Itanium vtable, typeinfo or
/// personality symbol, or an import [`itanium_import`] recognizes. An image
/// with neither is taken for MSVC-ABI (cl or clang-cl), the stricter rule: on
/// an Itanium image that leaves no trace it can only leave a table unnamed.
fn itanium_abi(file: &object::File, bytes: &[u8]) -> bool {
    use object::read::ObjectSymbol;
    let imports = file.imports().unwrap_or_default();
    if has_rich_header(bytes) || imports.iter().any(|i| msvc_import(i.library(), i.name())) {
        return false;
    }
    detect_compiler_pe(file, bytes) == Compiler::Gcc
        || file.symbols().any(|s| s.name().is_ok_and(itanium_symbol))
        || imports.iter().any(|i| itanium_import(i.library(), i.name()))
}

/// Does an import show the MSVC ABI: one of a versioned Visual C++ runtime
/// (`VCRUNTIME140.dll`, `MSVCP140.dll`, `MSVCR100.dll`; the system's
/// `msvcrt.dll` is MinGW's C runtime too), or an MSVC-mangled name?
fn msvc_import(library: &[u8], name: &[u8]) -> bool {
    let lib = library.to_ascii_lowercase();
    name.starts_with(b"?")
        || lib.starts_with(b"vcruntime")
        || lib.starts_with(b"msvcp")
        || lib.strip_prefix(b"msvcr").is_some_and(|v| v.first().is_some_and(u8::is_ascii_digit))
}

/// Does an import show the Itanium ABI: one of `libstdc++-6.dll`, an
/// [`itanium_symbol`], or an Itanium-mangled name of `libc++.dll` (which an
/// MSVC-ABI build of libc++ is called too)?
fn itanium_import(library: &[u8], name: &[u8]) -> bool {
    let lib = library.to_ascii_lowercase();
    lib.starts_with(b"libstdc++")
        || lib.starts_with(b"libc++") && name.starts_with(b"_Z")
        || std::str::from_utf8(name).is_ok_and(itanium_symbol)
}

/// An Itanium vtable (`_ZTV`), VTT (`_ZTT`) or typeinfo (`_ZTI`) symbol, or
/// a `__gxx_personality` routine; x86 MinGW adds one leading underscore.
fn itanium_symbol(name: &str) -> bool {
    let n = name.strip_prefix('_').filter(|n| n.starts_with("_Z")).unwrap_or(name);
    ["_ZTV", "_ZTT", "_ZTI"].iter().any(|p| n.starts_with(p)) || n.trim_start_matches('_').starts_with("gxx_personality")
}

/// Every run of at least [`MIN_RUN`] aligned pointer-width words in read-only
/// data, each holding an address inside an executable section.
fn pointer_runs(file: &object::File, text: &TextRanges, ptr: u64) -> Vec<Run> {
    let mut runs = Vec::new();
    for sec in file.sections() {
        if !read_only_data(sec.flags()) {
            continue;
        }
        let Ok(data) = sec.data() else { continue };
        let base = sec.address();
        let code = |w: u64| text.contains(w);
        scan_runs(base, data, ptr, &code, &mut runs);
    }
    runs
}

fn scan_runs(base: u64, data: &[u8], ptr: u64, code: &dyn Fn(u64) -> bool, runs: &mut Vec<Run>) {
    // A section that wraps past the top of the address space holds no table.
    if base.checked_add(data.len() as u64).is_none() {
        return;
    }
    let skip = ((ptr - base % ptr) % ptr) as usize;
    let mut cur: Option<Run> = None;
    let mut flush = |cur: &mut Option<Run>| {
        if let Some(r) = cur.take().filter(|r| r.slots.len() >= MIN_RUN) {
            runs.push(r);
        }
    };
    let mut off = skip;
    while off + ptr as usize <= data.len() {
        let word = &data[off..off + ptr as usize];
        let w = if ptr == 8 {
            u64::from_le_bytes(word.try_into().unwrap_or_default())
        } else {
            u64::from(u32::from_le_bytes(word.try_into().unwrap_or_default()))
        };
        if code(w) {
            cur.get_or_insert_with(|| Run { start: base + off as u64, slots: Vec::new() })
                .slots
                .push(w);
        } else {
            flush(&mut cur);
        }
        off += ptr as usize;
    }
    flush(&mut cur);
}

/// Every slot address of a run that an instruction operand names, with the
/// entries of the functions holding those instructions.
fn materialized(listing: &Listing, runs: &[Run], ptr: u64) -> BTreeMap<u64, BTreeSet<u64>> {
    let mut by_start: BTreeMap<u64, u64> = BTreeMap::new();
    for r in runs {
        by_start.insert(r.start, r.end(ptr));
    }
    let in_run = |x: u64| {
        by_start
            .range(..=x)
            .next_back()
            .is_some_and(|(&s, &e)| x < e && (x - s).is_multiple_of(ptr))
    };
    let mut out: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    for (&addr, insn) in listing.instructions() {
        for x in hex_literals(&insn.operands).filter(|&x| in_run(x)) {
            let entry = listing
                .function_containing(addr)
                .map(|f| earliest_entry(listing, f.entry));
            let funcs = out.entry(x).or_default();
            funcs.extend(entry);
        }
    }
    out
}

/// What a slot's code says about the table holding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// It reads or writes through its first parameter.
    Method,
    /// It never touches its first parameter.
    Silent,
    /// It treats the first word of its first parameter as something other
    /// than a vptr, so the table is not that object's vftable.
    NotVptr,
}

/// Judge the function at `f` as a slot of a table installed at offset 0 of
/// the object it is passed, and list the tables it stores at offset 0. A
/// method of that object finds its vptr in the first pointer-width word: it
/// loads it whole, and only a constructor or destructor stores into it, and
/// then a table's address in read-only data (a constant, or one loaded from
/// a constant read-only address, as mingw code loads it from a `.refptr`
/// slot), or two adjacent vptrs at once with a vector store. A function that
/// reads part of that word, uses it as a float or stores there a computed
/// value or another address takes some other object (a comparator, a handler
/// given a context struct, a cursor set to a global). Under the Itanium ABI a
/// method returning by value is passed its result slot first and `this`
/// second, and builds the result in the slot's first word, so a walk that
/// returns its first parameter or reaches its second may store anything
/// there, and may point that word into the object (a string's result at its
/// own buffer) even when the walk never reaches its return or `this`, so on an
/// Itanium-ABI image ([`itanium_abi`]) any slot may store such a pointer. An
/// MSVC-ABI method is passed its result slot second and never stores one in
/// its own first word, so elsewhere only a slot that also reads its second
/// parameter may. A thunk that adjusts `this` and jumps is judged by the
/// method it reaches.
fn slot(
    walker: &Walker,
    owner_of: &HashMap<u64, (usize, bool)>,
    f: u64,
    ptr: u64,
    in_rodata: &dyn Fn(u64) -> bool,
    itanium: bool,
) -> (Slot, Vec<u64>) {
    let mut w = walker.walk(f, owner_of, MAX_INSNS);
    if w.accesses.is_empty() {
        if let Some(t) = w.tail.filter(|&t| t != f) {
            w = walker.walk(t, owner_of, MAX_INSNS);
        }
    }
    let result_slot = w.returns_this || w.via_second;
    let own: Vec<u64> = w.this_stores().filter(|s| s.1 == 0).map(|s| s.0).collect();
    let judged = verdict(&w.reads, &w.writes, result_slot, itanium || w.uses_second, ptr, in_rodata);
    (judged, own)
}

/// [`slot`]'s judgement of a walk's loads through `this` (offset, width,
/// through a float register) and stores through it (the same, and what was
/// stored), when `result_slot` says `this` may be a by-value result and
/// `self_ptr` that a pointer into it may be stored in its first word.
fn verdict(
    reads: &[(i64, u32, bool)],
    writes: &[(i64, u32, bool, Stored)],
    result_slot: bool,
    self_ptr: bool,
    ptr: u64,
    in_rodata: &dyn Fn(u64) -> bool,
) -> Slot {
    let width = ptr as i64;
    let head = |o: i64, n: u32| o < width && o.saturating_add(i64::from(n)) > 0;
    let word = |o: i64, n: u32, float: bool| o == 0 && i64::from(n) == width && !float;
    let bad_read = reads.iter().any(|&(o, n, float)| head(o, n) && !word(o, n, float));
    let vptr = |&(o, n, float, s): &(i64, u32, bool, Stored)| {
        let address = match s {
            Stored::Addr(a) => in_rodata(a),
            Stored::Inside => self_ptr,
            Stored::Other => false,
        };
        (word(o, n, float) && address) || (o == 0 && i64::from(n) >= 2 * width)
    };
    let bad_write = !result_slot && writes.iter().any(|w| head(w.0, w.1) && !vptr(w));
    if bad_read || bad_write {
        Slot::NotVptr
    } else if reads.is_empty() && writes.is_empty() {
        Slot::Silent
    } else {
        Slot::Method
    }
}

/// The tables some function installs in the object it was called on.
///
/// A function installs a table when it stores the table's address through its
/// own `this` and the table holds methods: one of its slots reads or writes
/// through its own first parameter and none treats that parameter's first
/// word as anything but a vptr ([`slot`]), or one of its slots stores the
/// table itself at offset 0 (its class's destructor). A table of functions taking
/// integers is a dispatch table, whatever stores its address. The store is at
/// offset 0, or at a positive offset in a function that also installs a
/// table at offset 0 (the secondary vftables of a class with several bases);
/// a positive-offset table must hold methods too, since a constructor also
/// stores a member pointing at a constant table of callbacks.
fn installed(
    walker: &Walker,
    refs: &BTreeMap<u64, BTreeSet<u64>>,
    tables: &[Table],
    ptr: u64,
    in_rodata: &dyn Fn(u64) -> bool,
    itanium: bool,
) -> BTreeSet<u64> {
    // The walker's own map type; only looked up, never iterated.
    let owner_of: HashMap<u64, (usize, bool)> =
        refs.keys().enumerate().map(|(i, &a)| (a, (i, true))).collect();
    let by_base: BTreeMap<u64, &Table> = tables.iter().map(|t| (t.base, t)).collect();
    let mut verdicts: BTreeMap<u64, (Slot, Vec<u64>)> = BTreeMap::new();
    let mut methods = |table: u64| {
        let Some(t) = by_base.get(&table) else { return false };
        let (mut any, mut refuted) = (false, false);
        for &g in &t.slots {
            let (v, own) = verdicts
                .entry(g)
                .or_insert_with(|| slot(walker, &owner_of, g, ptr, in_rodata, itanium));
            if own.contains(&table) {
                return true;
            }
            match v {
                Slot::NotVptr => refuted = true,
                Slot::Method => any = true,
                Slot::Silent => {}
            }
        }
        any && !refuted
    };
    let funcs: BTreeSet<u64> = refs.values().flatten().copied().collect();
    let mut kept = BTreeSet::new();
    for f in funcs {
        let stores: Vec<(u64, i64)> = walker.walk(f, &owner_of, MAX_INSNS).this_stores().collect();
        let mut installs = false;
        for &(table, _) in stores.iter().filter(|s| s.1 == 0) {
            if methods(table) {
                kept.insert(table);
                installs = true;
            }
        }
        if installs {
            for &(table, _) in stores.iter().filter(|s| s.1 > 0) {
                if methods(table) {
                    kept.insert(table);
                }
            }
        }
    }
    kept
}

/// Split each run at every materialized address (and every table `rtti` names)
/// into the tables starting there.
fn tables(
    runs: &[Run],
    refs: &BTreeMap<u64, BTreeSet<u64>>,
    named: &BTreeSet<u64>,
    ptr: u64,
) -> Vec<Table> {
    let mut out = Vec::new();
    for r in runs {
        let end = r.end(ptr);
        let mut starts: Vec<u64> = refs
            .range(r.start..end)
            .map(|(&a, _)| a)
            .chain(named.range(r.start..end).copied())
            .collect();
        starts.sort_unstable();
        starts.dedup();
        for (i, &base) in starts.iter().enumerate() {
            let stop = starts.get(i + 1).copied().unwrap_or(end);
            let first = ((base - r.start) / ptr) as usize;
            let last = ((stop - r.start) / ptr) as usize;
            out.push(Table { base, slots: r.slots[first..last].to_vec() });
        }
    }
    out
}

pub(super) fn table_name(base: u64) -> String {
    format!("vftable_{base:x}")
}

fn slot_name(base: u64, off: u64) -> String {
    format!("{}_slot_0x{off:x}", table_name(base))
}

fn emit(table: &Table, ptr: u64, out: &mut AnalysisOutput) {
    // Labels this pass composes from the table's shape.
    let composed = || NameOrigin::new(NameSource::Composed);
    out.symbols.push(SymFact {
        addr: table.base,
        name: table_name(table.base),
        kind: SymKind::Data,
        origin: composed(),
    });
    for i in 1..table.slots.len() as u64 {
        out.symbols.push(SymFact {
            addr: table.base + i * ptr,
            name: slot_name(table.base, i * ptr),
            kind: SymKind::Data,
            origin: composed(),
        });
    }
    out.readonly
        .push((table.base, table.base + table.slots.len() as u64 * ptr));
    out.entries.extend(table.slots.iter().copied());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(ws: &[u64]) -> Vec<u8> {
        ws.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn identity() {
        assert_eq!(VftableShapePass.id(), "vftableshape");
        assert_eq!(VftableShapePass.phase(), Phase::P1);
    }

    #[test]
    fn runs_need_two_code_pointers() {
        let code = |w: u64| (0x1000..0x2000).contains(&w);
        let data = words(&[0x1010, 0, 0x1020, 0x1030, 0x1040, 7, 0x1050, 0x5000, 0x1060, 0x1070]);
        let mut runs = Vec::new();
        scan_runs(0x8000, &data, 8, &code, &mut runs);
        assert_eq!(
            runs,
            vec![
                Run { start: 0x8010, slots: vec![0x1020, 0x1030, 0x1040] },
                Run { start: 0x8040, slots: vec![0x1060, 0x1070] },
            ]
        );
    }

    #[test]
    fn runs_are_pointer_aligned() {
        let code = |w: u64| (0x1000..0x2000).contains(&w);
        let mut data = vec![0u8; 4];
        data.extend(words(&[0x1010, 0x1020]));
        let mut runs = Vec::new();
        scan_runs(0x8004, &data, 8, &code, &mut runs);
        assert_eq!(runs, vec![Run { start: 0x8008, slots: vec![0x1010, 0x1020] }]);
    }

    #[test]
    fn a_section_wrapping_the_address_space_has_no_runs() {
        let top = u64::MAX - 0x17;
        let code = |w: u64| w >= top || w < 0x100;
        let mut runs = Vec::new();
        scan_runs(top, &words(&[top, top, 0x10, 0x18]), 8, &code, &mut runs);
        assert!(runs.is_empty());
    }

    #[test]
    fn back_to_back_tables_split_at_each_materialized_start() {
        let runs = vec![Run { start: 0x8000, slots: vec![1, 2, 3, 4, 5] }];
        let refs: BTreeMap<u64, BTreeSet<u64>> =
            [(0x8000, BTreeSet::new()), (0x8018, BTreeSet::new()), (0x8020, BTreeSet::new())]
                .into_iter()
                .collect();
        let got = tables(&runs, &refs, &BTreeSet::new(), 8);
        assert_eq!(
            got,
            vec![
                Table { base: 0x8000, slots: vec![1, 2, 3] },
                Table { base: 0x8018, slots: vec![4] },
                Table { base: 0x8020, slots: vec![5] },
            ]
        );
        // A table `rtti` names also bounds the one before it.
        let named: BTreeSet<u64> = [0x8010].into_iter().collect();
        let refs: BTreeMap<u64, BTreeSet<u64>> = [(0x8000, BTreeSet::new())].into_iter().collect();
        let got = tables(&runs, &refs, &named, 8);
        assert_eq!(got[0], Table { base: 0x8000, slots: vec![1, 2] });
    }

    #[test]
    fn a_slot_must_leave_the_first_word_a_vptr() {
        use Stored::{Addr, Inside, Other};
        let rodata = |v: u64| (0x1000..0x9000).contains(&v);
        let judge = |rd: &[(i64, u32, bool)], wr: &[(i64, u32, bool, Stored)]| verdict(rd, wr, false, false, 8, &rodata);
        // A global's address outside read-only data (`c->at = g_area`).
        assert_eq!(judge(&[], &[(0, 8, false, Addr(0xa000))]), Slot::NotVptr);
        // A field past the vptr, and the vptr loaded whole for a virtual call.
        assert_eq!(judge(&[(8, 4, false), (0, 8, false)], &[]), Slot::Method);
        // A destructor storing a table's address (or the `.refptr` slot it
        // loaded it from) over the vptr, or two vptrs with one vector store.
        assert_eq!(judge(&[], &[(0, 8, false, Addr(0x2000))]), Slot::Method);
        assert_eq!(judge(&[], &[(0, 16, true, Other)]), Slot::Method);
        assert_eq!(judge(&[], &[(8, 4, false, Other)]), Slot::Method);
        assert_eq!(judge(&[], &[]), Slot::Silent);
        // A comparator reading an int at offset 0, and a handler updating a word.
        assert_eq!(judge(&[(0, 4, false)], &[]), Slot::NotVptr);
        assert_eq!(judge(&[(0, 8, false)], &[(0, 8, false, Other)]), Slot::NotVptr);
        // A constant that is no address, an int, a float, a straddling field.
        assert_eq!(judge(&[], &[(0, 8, false, Addr(5))]), Slot::NotVptr);
        assert_eq!(judge(&[], &[(0, 4, false, Addr(0x2000))]), Slot::NotVptr);
        assert_eq!(judge(&[(0, 8, true)], &[]), Slot::NotVptr);
        assert_eq!(judge(&[(4, 8, false)], &[]), Slot::NotVptr);
        // A negative offset (a vtordisp) is outside the object's first word.
        assert_eq!(judge(&[(-4, 4, false)], &[]), Slot::Method);
        // x86: the vptr is four bytes wide.
        assert_eq!(verdict(&[(0, 4, false), (4, 4, false)], &[], false, false, 4, &rodata), Slot::Method);
        // A pointer into the object stored there (`b->cur = b->data`) by a
        // function of one parameter; by one that also reads a second, it may
        // be a string built in an Itanium by-value result slot.
        assert_eq!(judge(&[], &[(0, 8, false, Inside)]), Slot::NotVptr);
        assert_eq!(verdict(&[], &[(0, 8, false, Inside)], false, true, 8, &rodata), Slot::Method);
        // An Itanium by-value result built in the first word (a stream
        // position of -1, an error code's int), but a read there still refutes.
        assert_eq!(verdict(&[], &[(0, 8, false, Addr(u64::MAX))], true, false, 8, &rodata), Slot::Method);
        assert_eq!(verdict(&[], &[(0, 4, false, Other)], true, false, 8, &rodata), Slot::Method);
        assert_eq!(verdict(&[(0, 4, false)], &[], true, false, 8, &rodata), Slot::NotVptr);
    }

    #[test]
    fn the_abi_decides_whether_a_slot_may_store_a_self_pointer() {
        let read = |name: &str| {
            let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {name}: {e}"))
        };
        // MinGW (its `GCC:` record): the result slot comes first, so a slot
        // pointing its first parameter's first word into itself may be a
        // method returning a string.
        let mingw = read("pe_imports.exe");
        assert!(itanium_abi(&object::File::parse(&*mingw).unwrap(), &mingw));
        // clang-cl and MSVC: it never is.
        for name in ["vftableshape_pe_x64.exe", "vftableshape_lookalike_pe_x64.exe"] {
            let msvc = read(name);
            assert!(!itanium_abi(&object::File::parse(&*msvc).unwrap(), &msvc), "{name}");
        }
        assert!(itanium_symbol("_ZTVSt9exception") && itanium_symbol("__ZTV3Foo"));
        assert!(itanium_symbol("__gxx_personality_seh0") && itanium_symbol("___gxx_personality_v0"));
        assert!(!itanium_symbol("??_7Foo@@6B@") && !itanium_symbol("_Zfoo"));
        // The verdict on `b->cur = b->data` follows.
        let rodata = |v: u64| (0x1000..0x9000).contains(&v);
        let store = [(0, 8, false, Stored::Inside)];
        assert_eq!(verdict(&[], &store, false, true, 8, &rodata), Slot::Method);
        assert_eq!(verdict(&[], &store, false, false, 8, &rodata), Slot::NotVptr);
    }

    #[test]
    fn msvc_evidence_outranks_itanium_evidence() {
        let abi = |b: &[u8]| itanium_abi(&object::File::parse(b).unwrap(), b);
        let path = format!("{}/tests/fixtures/pe_imports.exe", env!("CARGO_MANIFEST_DIR"));
        // It carries `GCC:` records and imports msvcrt.dll.
        let mingw = std::fs::read(&path).unwrap();
        let with = |at: usize, new: &[u8]| {
            let mut b = mingw.clone();
            b[at..at + new.len()].copy_from_slice(new);
            assert_eq!(detect_compiler_pe(&object::File::parse(&*b).unwrap(), &b), Compiler::Gcc);
            b
        };
        assert!(abi(&mingw));
        // The same image importing a Visual C++ runtime, or with a Rich header
        // ("DanS", three pads and one id and count, under a zero key) in its
        // DOS stub.
        let kernel32 = mingw.windows(12).position(|w| w == b"KERNEL32.dll").unwrap();
        assert!(abi(&with(kernel32, b"kernel32.DLL")));
        assert!(!abi(&with(kernel32, b"MSVCP140.dll")));
        let rich = b"DanS\0\0\0\0\0\0\0\0\0\0\0\0\x34\x12\xff\0\x01\0\0\0Rich\0\0\0\0";
        assert!(!abi(&with(0x40, rich)));
    }

    #[test]
    fn an_import_shows_its_abi() {
        for lib in ["VCRUNTIME140.dll", "vcruntime140_1.dll", "MSVCP140.dll", "msvcp60.dll", "MSVCR100.dll", "msvcr90d.dll"] {
            assert!(msvc_import(lib.as_bytes(), b"memcpy"), "{lib}");
        }
        for lib in ["msvcrt.dll", "MSVCRT.DLL", "msvcrtd.dll", "ucrtbase.dll", "KERNEL32.dll", "libstdc++-6.dll"] {
            assert!(!msvc_import(lib.as_bytes(), b"memcpy"), "{lib}");
        }
        let abort = b"?__libcpp_verbose_abort@__1@std@@YAXPEBDZZ";
        assert!(msvc_import(b"libc++.dll", abort) && !itanium_import(b"libc++.dll", abort));
        // libc++.dll shows the Itanium ABI only with an Itanium name.
        assert!(!itanium_import(b"libc++.dll", b"free"));
        assert!(itanium_import(b"LIBC++.DLL", b"_ZNSt3__16localeD1Ev"));
        assert!(itanium_import(b"libc++.dll", b"__gxx_personality_seh0"));
        assert!(itanium_import(b"libstdc++-6.dll", b"free"));
        assert!(itanium_import(b"plugin.dll", b"_ZTV6Plugin") && !itanium_import(b"plugin.dll", b"_Z3foov"));
    }

    #[test]
    fn names_spell_the_table_and_the_slot_offset() {
        assert_eq!(table_name(0x1_4000_2040), "vftable_140002040");
        assert_eq!(slot_name(0x1_4000_2040, 0x10), "vftable_140002040_slot_0x10");
        let mut out = AnalysisOutput::default();
        emit(&Table { base: 0x2000, slots: vec![0x10, 0x20, 0x30] }, 8, &mut out);
        let names: Vec<(u64, &str)> = out.symbols.iter().map(|s| (s.addr, s.name.as_str())).collect();
        assert_eq!(
            names,
            vec![
                (0x2000, "vftable_2000"),
                (0x2008, "vftable_2000_slot_0x8"),
                (0x2010, "vftable_2000_slot_0x10"),
            ]
        );
        assert!(out.symbols.iter().all(|s| s.kind == SymKind::Data));
        assert_eq!(out.readonly, vec![(0x2000, 0x2018)]);
        assert_eq!(out.entries, vec![0x10, 0x20, 0x30]);
    }
}
