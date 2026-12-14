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
//! methods rather than functions of integers. That function also installs what
//! it stores at a positive offset (a secondary vftable of a class with several
//! bases). A function that only builds an object on its stack, passes the
//! address or loads through it is no evidence. A table the `rtti` pass names is
//! left to it.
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

use super::kuna_itaniumctors::{earliest_entry, hex_literals, Walker};
use super::vftable::TextRanges;
use crate::listing::Listing;
use crate::pass::{AnalysisCtx, AnalysisOutput, AnalysisPass, Phase, SymFact, SymKind};

/// How far a store of a table's address is looked for from a function's entry.
const MAX_INSNS: usize = 256;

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
        let kept = installed(&walker, &refs, &tables);
        for table in &tables {
            if kept.contains(&table.base) && !named.contains(&table.base) {
                emit(table, ptr, &mut out);
            }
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
struct Table {
    base: u64,
    slots: Vec<u64>,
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

/// The tables some function installs in the object it was called on.
///
/// A function installs a table when it stores the table's address through its
/// own `this` at offset 0 and the table holds methods: one of its slots reads
/// or writes through its own first parameter. A table of functions taking
/// integers is a dispatch table, whatever stores its address. A function that
/// installs a table at offset 0 also installs what it stores at a positive
/// offset (the secondary vftables of a class with several bases).
fn installed(walker: &Walker, refs: &BTreeMap<u64, BTreeSet<u64>>, tables: &[Table]) -> BTreeSet<u64> {
    // The walker's own map type; only looked up, never iterated.
    let owner_of: HashMap<u64, (usize, bool)> =
        refs.keys().enumerate().map(|(i, &a)| (a, (i, true))).collect();
    let by_base: BTreeMap<u64, &Table> = tables.iter().map(|t| (t.base, t)).collect();
    let mut derefs: BTreeMap<u64, bool> = BTreeMap::new();
    let mut method = |f: u64| {
        *derefs
            .entry(f)
            .or_insert_with(|| !walker.walk(f, &owner_of, MAX_INSNS).accesses.is_empty())
    };
    let funcs: BTreeSet<u64> = refs.values().flatten().copied().collect();
    let mut kept = BTreeSet::new();
    for f in funcs {
        let stores: Vec<(u64, i64)> = walker.walk(f, &owner_of, MAX_INSNS).this_stores().collect();
        let mut installs = false;
        for &(table, _) in stores.iter().filter(|s| s.1 == 0) {
            let Some(t) = by_base.get(&table) else { continue };
            let methods = t.slots.iter().any(|&g| method(g));
            if methods {
                kept.insert(table);
                installs = true;
            }
        }
        if installs {
            kept.extend(stores.iter().filter(|s| s.1 > 0).map(|s| s.0));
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

fn table_name(base: u64) -> String {
    format!("vftable_{base:x}")
}

fn slot_name(base: u64, off: u64) -> String {
    format!("{}_slot_0x{off:x}", table_name(base))
}

fn emit(table: &Table, ptr: u64, out: &mut AnalysisOutput) {
    out.symbols.push(SymFact {
        addr: table.base,
        name: table_name(table.base),
        kind: SymKind::Data,
    });
    for i in 1..table.slots.len() as u64 {
        out.symbols.push(SymFact {
            addr: table.base + i * ptr,
            name: slot_name(table.base, i * ptr),
            kind: SymKind::Data,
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
