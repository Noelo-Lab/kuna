//! (kuna) The cross-reference query behind `kuna xrefs` — "what references this?"
//! and "what does this reference?", answered over the decoded instruction stream.
//!
//! This is a **read-only query**, not an [`AnalysisPass`](crate::pass::AnalysisPass):
//! it produces no facts, commits nothing, and is never wired into
//! `commit_pending_analysis`, so no existing invocation can change output because
//! of it. It runs on demand, after the caller has already bootstrapped and
//! committed a program, and re-walks the same bytes the Listing tier walks.
//!
//! # Why not [`super::Listing`]
//!
//! The keystone Listing already models Call/Code edges, but its xref model is
//! deliberately control-flow-only ([`RefKind::Data`](super::model::RefKind::Data)
//! and friends are documented as reserved and never populated), it files
//! fall-through as an edge, and it drops the p-code after classification
//! ([`Insn::pcode`](super::model::Insn::pcode) is lazily `None`). An RE agent
//! asking "who touches this string / global / function pointer" needs exactly the
//! part the Listing does not keep. So this module runs the same recursive descent
//! and keeps the *whole* p-code op — every input varnode, not just `in0` — long
//! enough to read the data references out of it.
//!
//! # Where the data references come from
//!
//! SLEIGH resolves a PC-relative operand at decode time, so an instruction's
//! absolute target is already in the p-code it emits — in one of two shapes, and
//! both have to be read or half the references vanish:
//!
//!  * **A varnode in the default data space.** A memory operand whose address is
//!    a decode-time constant is exported as a direct `ram` varnode, not a `LOAD`
//!    — `MOV EAX,[RIP+0x2c3a]` lifts to `EAX = COPY (ram,0x4014,4)`. A `ram`
//!    *input* is a [`XrefKind::Read`] of that address, a `ram` *output* a
//!    [`XrefKind::Write`] — unless the instruction's own indirect `CALL` takes
//!    its destination from that operand, which makes it a [`XrefKind::Call`]
//!    edge to the slot instead ([`is_indirect_call_slot`]).
//!  * **A constant-space input varnode.** The value form: `LEA RDI,[RIP+0x36a]`
//!    lifts to `RDI = COPY 0x13c9:8`, and a `LOAD`/`STORE` through a
//!    computed-then-folded address carries the pointer as a constant. Scanning
//!    those constants is the faithful projection of Ghidra's per-operand `Scalar`
//!    walk — the same projection [`crate::operand_refs`] makes — so it reuses that
//!    pass's upstream `ScalarOperandAnalyzer.checkOperands` value filter
//!    (`>= 4096`, no byte masks), and a bare integer that happens to look like an
//!    address is not reported. A constant the instruction computed from its own
//!    address is an address whatever its size, so it is exempt
//!    ([`super::kuna_pcform`]). A materialized address that is not dereferenced is
//!    [`XrefKind::Data`]: the address-taken case — a function pointer, a string
//!    pointer, a global's address.
//!
//! # One import, two addresses
//!
//! An imported function is reached through an indirection, and both ends of that
//! indirection carry the import's name. A PE has the **IAT slot** the loader
//! fills in and a MinGW **`FF 25` veneer** (`jmp qword ptr [slot]`) that a direct
//! `call` can target; `pe_iat` registers the import name on both, so
//! `kuna functions --filter VirtualProtect` answers with two entries. An ELF PLT
//! is the same shape with the GOT slot playing the IAT's role.
//!
//! Which of the two a given call site references is a compiler decision the agent
//! asking "who calls VirtualProtect?" has no reason to care about, and answering
//! per-address makes the tool lie by omission in both directions: a program that
//! calls only through the slot reports the veneer as referenced by nothing, and a
//! program that calls only the veneer reports the slot as referenced by nothing.
//! So [`XrefIndex::refs_to_unified`] answers over the whole **alias class** —
//! the veneer and the slot it jumps through, joined by the decoded forwarding
//! edge itself ([`veneer_at`]), never by a shared name. The forwarding jump is
//! excluded from the answer: it is the other half of the callable, not a caller
//! of it, which is what makes the two addresses answer identically.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use kuna_base::address::Address;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_decomp::architecture::Architecture;
use kuna_num::opcodes::OpCode;
use kuna_num::pcoderaw::VarnodeData;
use kuna_sleigh::translate::{AssemblyEmit, PcodeEmit, Translate};
use object::read::{Object, ObjectSection, ObjectSegment, ObjectSymbol, ObjectSymbolTable};
use object::SectionKind;

use super::classify::{absolute_branch_target, classify};
use super::context::ContextPainter;
use super::kuna_pcform::{Formed, PcForm};
use super::kuna_picbase::{self, Ctx as PicCtx, PicBase};
use super::kuna_ppc64switch;
use super::kuna_ppc64toc;
use super::kuna_picpool::{self, GotImage, Insn, PicPool};
use super::kuna_pltstub::PltStubs;
use super::kuna_ppcgotbase;
use super::kuna_poolref::PoolImage;
use super::kuna_regcarry::{self, Machine as CarryMachine};
use super::kuna_calltable;
use super::kuna_switchflow;
use super::kuna_switchtable;
use super::kuna_unreadtable;
use super::model::{FlowKind, FlowType, RawOp};
use crate::kuna_imageview::{ImageView, ObjectView};
#[path = "kuna_prefixreuse.rs"]
mod kuna_prefixreuse;

/// ELF section-header flag `SHF_ALLOC` (the section occupies memory at runtime).
const SHF_ALLOC: u64 = 0x2;

/// `ScalarOperandAnalyzer.checkOperands`: a value below this "could be a number,
/// even if it is in the address space". Shared floor with [`crate::operand_refs`].
const MIN_ADDRESS_VALUE: u64 = 4096;

/// `ScalarOperandAnalyzer.checkOperands`: byte-mask values that are never
/// addresses however well they land. Ported alongside [`crate::operand_refs`].
const MASK_VALUES: [u64; 10] = [
    0xffff, 0xff00, 0xffffff, 0xff0000, 0xff00ff, 0xffffffff, 0xffffff00, 0xffff0000, 0xff000000,
    0xff,
];

/// The kind of a cross-reference edge, in the vocabulary the DecLib CLI's
/// `xref_to` / `xref_from` rows carry (`kind` is the field an agent filters on).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum XrefKind {
    /// A direct CALL to the target (a call site).
    Call,
    /// A direct branch to the target (a tail call, a PLT thunk, a loop edge).
    Jump,
    /// The target's address is materialized as a value (address-taken).
    Data,
    /// The target is loaded from.
    Read,
    /// The target is stored to.
    Write,
}

impl XrefKind {
    /// The wire name (`kind` in the JSON surface).
    pub fn as_str(self) -> &'static str {
        match self {
            XrefKind::Call => "call",
            XrefKind::Jump => "jump",
            XrefKind::Data => "data",
            XrefKind::Read => "read",
            XrefKind::Write => "write",
        }
    }
}

/// One `from -> to` reference edge, carrying the rendered source instruction so a
/// caller never has to re-disassemble to explain the row.
#[derive(Debug, Clone)]
pub struct Xref {
    /// VMA of the referencing instruction.
    pub from: u64,
    /// Byte offset in the target space.
    pub to: u64,
    /// Secondary memory's space index. None denotes the image's primary space.
    pub secondary: Option<i32>,
    /// What kind of reference this is.
    pub kind: XrefKind,
    /// The referencing instruction's disassembly (`"CALL 0x00001030"`), empty if
    /// the assembly emit produced nothing. Shared by every row with the same text.
    pub instruction: Arc<str>,
}

/// Every reference edge the walk found, indexed both ways.
pub struct XrefIndex {
    /// Every edge once, sorted by target, then source, then kind, so a target's
    /// incoming edges are one slice.
    refs: Vec<Xref>,
    /// Indices into `refs`, sorted by source, then target, then kind.
    by_source: Vec<usize>,
    /// Indices into `refs` keyed by the entry of the function the source lies
    /// in; ascending, so sorted by target then source.
    by_source_function: BTreeMap<u64, Vec<usize>>,
    /// Entry contexts proving each scoped `(instruction, target)` call edge.
    scoped_callers: BTreeMap<(u64, u64), BTreeSet<u64>>,
    /// Every instruction VMA the walk decoded (membership only).
    decoded: HashSet<u64>,
    /// Every decoded instruction VMA with its `Translate::one_instruction` byte
    /// span, in ascending address order ([`XrefIndex::decoded_instructions`]).
    lengths: Vec<(u64, u32)>,
    /// Every function entry the walk seeded or discovered, in address order.
    funcs: BTreeSet<u64>,
    /// Reachable instruction owners when ARM frame recovery adds gap entries.
    body_owners: Option<BTreeMap<u64, u64>>,
    /// Without `body_owners`, the owner of each instruction an interior walk
    /// decoded ([`Interior`]), ahead of the nearest entry below it.
    interior: HashMap<u64, u64>,
    /// Function entries whose decoded body contains a `CALLIND`
    /// ([`XrefIndex::has_indirect_calls`]).
    indirect_callers: BTreeSet<u64>,
    /// VMAs of the decoded `CALLIND` instructions, in ascending address order
    /// ([`XrefIndex::indirect_call_sites`]).
    indirect_call_sites: Vec<u64>,
    /// Forwarding veneers, keyed by function entry ([`veneer_at`]).
    veneers: BTreeMap<u64, Veneer>,
    /// Verified ELF PLT stubs grouped by the function their relocation names.
    export_plt: BTreeMap<u64, Vec<crate::loader::elf_plt::defined::Stub>>,
    /// The reverse of [`XrefIndex::veneers`]: a slot mapped to every veneer that
    /// forwards through it (normally one, but a program may emit several).
    veneers_of_slot: BTreeMap<u64, Vec<u64>>,
    /// (kuna) The two entries of one ARM PLT stub, each to the other: the stub
    /// and the Thumb entry in front of it.
    stub_peers: BTreeMap<u64, u64>,
    /// How many distinct instructions the walk decoded (a coverage signal for a
    /// caller that wants to say "nothing decoded" rather than "no references").
    insns: usize,
    /// The successor graph retained for measured queries ([`build_measured`]).
    flow: Option<FlowGraph>,
    /// Every jump table the walk read, in walk order.
    switches: Vec<SwitchTable>,
    /// (kuna `unreadtable`) The decoded computed jumps on a register that the
    /// walk read no table at, in address order, classified on demand
    /// ([`XrefIndex::unread_tables`]).
    unread: Vec<Unread>,
    /// The targets of decoded direct calls and branches that lie outside the
    /// sections the walk decodes.
    stopped: BTreeSet<u64>,
    /// Lowest decoded direct call site for each focused, out-of-section target.
    stopped_direct_calls: BTreeMap<u64, u64>,
    /// The spans a carrying ARM walk decoded in a function whose mode a `blx`
    /// wrote, `(start, end, mode)` in address order ([`XrefIndex::publish_called_modes`]).
    called_spans: Vec<(u64, u64, u32)>,
    /// (kuna) `picpool`: the executable sections a pointer stored in data may
    /// name Thumb code in with bit 0 set, sorted and disjoint; empty except on
    /// a 32-bit ARM image whose sections are the runtime ones
    /// ([`XrefIndex::stored_pointer`]).
    thumb_code: Vec<(u64, u64)>,
}

/// Every decoded instruction and its intra-function successors, so each entry's
/// own descent can be re-counted whatever order the walk claimed the code in.
#[derive(Debug, Default)]
struct FlowGraph {
    /// `(vma, len, falls through)`, ascending by `vma`.
    insns: Vec<(u64, u32, bool)>,
    /// Branch and switch-case edges as `(from, to)`, ascending.
    jumps: Vec<(u64, u64)>,
    /// The entries a descent stops at, ascending.
    seeds: Vec<u64>,
}

impl FlowGraph {
    /// Attribute only reachable instructions, stopping at every other entry.
    /// Shared tails prefer the greatest entry that actually reaches them.
    fn body_owners(&self, entries: &BTreeSet<u64>) -> BTreeMap<u64, u64> {
        let mut owners = vec![None; self.insns.len()];
        let mut stack = Vec::new();
        for &entry in entries.iter().rev() {
            stack.push(entry);
            while let Some(vma) = stack.pop() {
                if vma != entry && entries.contains(&vma) {
                    continue;
                }
                let Ok(at) = self.insns.binary_search_by_key(&vma, |&(a, _, _)| a) else {
                    continue;
                };
                if owners[at].is_some() {
                    continue;
                }
                owners[at] = Some(entry);
                let (_, len, falls) = self.insns[at];
                if falls {
                    stack.push(vma.wrapping_add(u64::from(len)));
                }
                let lo = self.jumps.partition_point(|&(from, _)| from < vma);
                stack.extend(
                    self.jumps[lo..].iter().take_while(|&&(from, _)| from == vma).map(|&(_, to)| to),
                );
            }
        }
        self.insns.iter().zip(owners)
            .filter_map(|(&(vma, _, _), owner)| owner.map(|entry| (vma, entry)))
            .collect()
    }

    fn count_from(
        &self,
        entry: u64,
        cap: usize,
        seen: &mut [u32],
        epoch: u32,
        stack: &mut Vec<u64>,
    ) -> usize {
        let mut count = 0;
        stack.clear();
        stack.push(entry);
        while let Some(vma) = stack.pop() {
            if count >= cap {
                break;
            }
            if vma != entry && self.seeds.binary_search(&vma).is_ok() {
                continue;
            }
            let Ok(at) = self.insns.binary_search_by_key(&vma, |&(a, _, _)| a) else {
                continue;
            };
            if seen[at] == epoch {
                continue;
            }
            seen[at] = epoch;
            count += 1;
            let (_, len, falls) = self.insns[at];
            if falls {
                stack.push(vma.wrapping_add(u64::from(len)));
            }
            let lo = self.jumps.partition_point(|&(from, _)| from < vma);
            stack.extend(
                self.jumps[lo..].iter().take_while(|&&(from, _)| from == vma).map(|&(_, to)| to),
            );
        }
        count
    }
}

/// One jump table the walk read at a computed jump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchTable {
    /// The dispatching instruction.
    pub dispatch: u64,
    /// The entry whose walk decoded the dispatch first. A lower entry's descent
    /// can reach another function's body before that function is walked, so the
    /// owner is the function whose extent contains `dispatch`, not this.
    pub function: u64,
    /// The case count the switch's own range check states, when it has one.
    pub cases: Option<usize>,
    /// How many entries were read, at most the walk's `jumptablemax`.
    pub read: usize,
    /// The table is longer than `jumptablemax`: its range check states more
    /// cases than that, or (with no range check) the read ran into the cap.
    pub truncated: bool,
}

impl XrefIndex {
    /// Add a call proved in one entry's register context. This does not create a
    /// veneer alias: another entry may use the same stub with a different base.
    pub fn add_scoped_call(&mut self, arch: &Architecture, function: u64, from: u64, to: u64) {
        self.scoped_callers.entry((from, to)).or_default().insert(function);
        let instruction = self.refs_from_instruction(from).first()
            .map(|r| Arc::clone(&r.instruction)).filter(|text| !text.is_empty())
            .unwrap_or_else(|| arch.manage().get_default_code_space()
                .map(|space| assembly(arch.translate(), from, space)).unwrap_or_default().into());
        let at = self.insert(Xref { from, to, secondary: None, kind: XrefKind::Call, instruction });
        let rows = self.by_source_function.entry(function).or_default();
        if let Err(i) = rows.binary_search(&at) {
            rows.insert(i, at);
        }
    }

    /// The index of the `(from, to, kind)` row in `refs`, inserting `edge` when
    /// there is none. Inserting shifts every later index, so this is for the rare
    /// edge added after the walk.
    fn insert(&mut self, edge: Xref) -> usize {
        let key = (edge.secondary, edge.to, edge.from, edge.kind);
        match self.refs.binary_search_by_key(&key, |r| (r.secondary, r.to, r.from, r.kind)) {
            Ok(at) => at,
            Err(at) => {
                for i in self.by_source.iter_mut().chain(self.by_source_function.values_mut().flatten()) {
                    if *i >= at {
                        *i += 1;
                    }
                }
                let source_key = (edge.from, edge.to, edge.kind);
                self.refs.insert(at, edge);
                let refs = &self.refs;
                let s = self.by_source.partition_point(|&i| (refs[i].from, refs[i].to, refs[i].kind) < source_key);
                self.by_source.insert(s, at);
                at
            }
        }
    }

    /// Proving entries for a scoped call, independent of physical containment.
    pub fn scoped_callers(&self, from: u64, to: u64) -> Option<&BTreeSet<u64>> {
        self.scoped_callers.get(&(from, to))
    }

    /// Everything that references `vma` — call sites, branches, and data
    /// references — sorted by source VMA.
    pub fn refs_to(&self, vma: u64) -> &[Xref] {
        let lo = self.refs.partition_point(|r| r.secondary.is_none() && r.to < vma);
        let len = self.refs[lo..].iter().take_while(|r| r.secondary.is_none() && r.to == vma).count();
        &self.refs[lo..lo + len]
    }

    /// Every reference to an address in `range`, in target then source order.
    pub fn refs_into(&self, range: std::ops::Range<u64>) -> impl Iterator<Item = &Xref> {
        let lo = self.refs.partition_point(|r| r.secondary.is_none() && r.to < range.start);
        let len = self.refs[lo..].partition_point(|r| r.secondary.is_none() && r.to < range.end);
        self.refs[lo..lo + len].iter()
    }

    /// [`Self::refs_into`] over byte offsets of the secondary memory with space
    /// index `space`. A primary address with the same number is another place.
    pub fn refs_into_secondary(&self, space: i32, range: std::ops::Range<u64>) -> &[Xref] {
        let lo = self.refs.partition_point(|r| (r.secondary, r.to) < (Some(space), range.start));
        let hi = self.refs.partition_point(|r| (r.secondary, r.to) < (Some(space), range.end));
        &self.refs[lo..hi.max(lo)]
    }

    /// Everything that references the *callable* `vma` names, rather than the
    /// literal address: [`refs_to`](Self::refs_to) taken over `vma`'s whole
    /// [`alias_class`](Self::alias_class), with the forwarding jumps that join
    /// the class to itself removed.
    ///
    /// This is the answer to "who calls VirtualProtect?" on an import that a
    /// program reaches through a veneer, a slot, or both — see the module
    /// header. Off an alias class it is exactly `refs_to`.
    pub fn refs_to_unified(&self, vma: u64) -> Vec<&Xref> {
        self.refs_to_class(&self.alias_class(vma))
    }

    /// [`refs_to`](Self::refs_to) over every member of `class`, minus the
    /// members' own forwarding jumps and any value that merely equals an ELF PLT
    /// stub's or slot's address; `class` is an [`alias_class`](Self::alias_class)
    /// or an [`export_alias_class`](Self::export_alias_class).
    pub fn refs_to_class(&self, class: &BTreeSet<u64>) -> Vec<&Xref> {
        if class.len() == 1 {
            return class.iter().flat_map(|&m| self.refs_to(m)).collect();
        }
        // A veneer's own `jmp [slot]` is not a reference TO the import, it IS the
        // import's other half; counting it would make the two addresses answer
        // differently for no reason a caller can see. The exclusion is the
        // veneer's exact instruction range and nothing wider: ordered containment
        // would swallow whatever code happens to follow the veneer in memory
        // before the next known entry, which is a real caller.
        let stubs: Vec<_> = class.iter().filter_map(|m| self.export_plt.get(m)).flatten()
            .filter(|s| class.contains(&s.entry) && class.contains(&s.slot))
            .collect();
        let thumb_entry = |m: &u64| self.stub_peers.get(m).copied().filter(|stub| stub > m);
        let bodies: Vec<(u64, u64)> = class
            .iter()
            .filter_map(|m| self.veneers.get(m).map(|v| (*m, v.end)))
            .chain(stubs.iter().map(|s| (s.entry, s.end)))
            .chain(class.iter().filter_map(|m| Some((*m, thumb_entry(m)?))))
            .collect();
        let mut rows: Vec<&Xref> = Vec::new();
        for &member in class {
            let entry_of = thumb_entry(&member);
            let stub_member = stubs.iter().any(|s| s.entry == member || s.slot == member || Some(s.entry) == entry_of);
            for r in self.refs_to(member) {
                if bodies.iter().any(|&(lo, hi)| r.from >= lo && r.from < hi)
                    || (stub_member && r.kind == XrefKind::Data)
                {
                    continue;
                }
                rows.push(r);
            }
        }
        rows.sort_by(|a, b| {
            a.from.cmp(&b.from).then_with(|| a.to.cmp(&b.to)).then_with(|| a.kind.cmp(&b.kind))
        });
        rows
    }

    /// Every address that names the same callable as `vma`, `vma` included: a
    /// forwarding veneer and the pointer slot it jumps through are one import
    /// under two addresses.
    ///
    /// The class is the connected component of the forwarding relation, so two
    /// veneers through one slot are in it together. It is derived from decoded
    /// `jmp [slot]` instructions only — never from two symbols sharing a name,
    /// which would fold genuinely distinct functions together.
    pub fn alias_class(&self, vma: u64) -> BTreeSet<u64> {
        let mut class = BTreeSet::from([vma]);
        let mut queue = vec![vma];
        while let Some(at) = queue.pop() {
            let slot = self.veneers.get(&at).map(|v| v.slot).into_iter();
            let veneers = self.veneers_of_slot.get(&at).into_iter().flatten().copied();
            let peer = self.stub_peers.get(&at).copied();
            for next in slot.chain(veneers).chain(peer) {
                if class.insert(next) {
                    queue.push(next);
                }
            }
        }
        class
    }

    /// [`alias_class`](Self::alias_class) of a function this image defines,
    /// widened by every forwarding veneer whose slot the image's own dynamic
    /// relocations bind to that definition: a shared library calling its own
    /// export through `name@plt` (semantic interposition) reaches the body only
    /// through the stub and its GOT slot. The join is the relocation's symbol
    /// value, never a shared name, and an unrelocated or undefined slot adds nothing.
    pub fn export_alias_class(&self, file: &object::File, entry: u64) -> BTreeSet<u64> {
        let mut class = self.alias_class(entry);
        for stub in self.export_plt.get(&entry).into_iter().flatten() {
            class.extend(self.alias_class(stub.entry));
            class.extend(self.alias_class(stub.slot));
        }
        let (Some(relocs), Some(symbols)) = (file.dynamic_relocations(), file.dynamic_symbol_table())
        else {
            return class;
        };
        let thumb = file.architecture() == object::Architecture::Arm;
        for (slot, reloc) in relocs {
            if !self.veneers_of_slot.contains_key(&slot) || class.contains(&slot) {
                continue;
            }
            let object::RelocationTarget::Symbol(index) = reloc.target() else { continue };
            let Ok(symbol) = symbols.symbol_by_index(index) else { continue };
            let value = if thumb { symbol.address() & !1 } else { symbol.address() };
            if symbol.is_definition() && symbol.kind() == object::SymbolKind::Text && value == entry {
                class.extend(self.alias_class(slot));
            }
        }
        class
    }

    /// Whether a name query for this definition includes this ELF PLT entry.
    pub fn is_export_stub(&self, definition: u64, address: u64) -> bool {
        self.export_plt.get(&definition).is_some_and(|stubs| stubs.iter().any(|s| s.entry == address))
    }

    /// (kuna) The other entry of the ARM PLT stub `entry` is one of: the stub
    /// for its Thumb entry, the Thumb entry for the stub.
    pub fn stub_peer(&self, entry: u64) -> Option<u64> {
        self.stub_peers.get(&entry).copied()
    }

    /// (kuna) Whether `entry` is either entry of a PLT stub the image binds
    /// to a function it defines.
    pub fn enters_export_stub(&self, entry: u64) -> bool {
        let peer = self.stub_peers.get(&entry).copied();
        self.export_plt.values().flatten().any(|s| s.entry == entry || Some(s.entry) == peer)
    }

    /// The fixed pointer slot the forwarding veneer at `entry` jumps through, or
    /// `None` when `entry` is not a veneer.
    pub fn veneer_slot(&self, entry: u64) -> Option<u64> {
        self.veneers.get(&entry).map(|v| v.slot)
    }

    /// Every decoded forwarding veneer and its fixed pointer slot, ordered by
    /// veneer entry. A caller that exposes graph nodes can use this to represent
    /// an ELF fixed-slot target that the loader inventories only through its PLT
    /// entry, including the unnamed PLT0 linkage target.
    pub fn forwarding_veneers(&self) -> Vec<(u64, u64)> {
        self.veneers.iter().map(|(&entry, veneer)| (entry, veneer.slot)).collect()
    }

    /// Everything the single instruction at `vma` references.
    pub fn refs_from_instruction(&self, vma: u64) -> Vec<&Xref> {
        let lo = self.by_source.partition_point(|&i| self.refs[i].from < vma);
        self.by_source[lo..].iter().map(|&i| &self.refs[i]).take_while(|r| r.from == vma).collect()
    }

    /// Everything the function entered at `entry` references: its callees, the
    /// functions it tail-jumps to, and the data it touches.
    ///
    /// Intra-function branches are dropped — a loop edge inside the body is
    /// control flow, not a cross-reference, and listing it would bury the
    /// callees an agent asked for. They remain visible from the other direction
    /// (`refs_to` on the branch target returns them).
    pub fn refs_from_function(&self, entry: u64) -> Vec<&Xref> {
        self.by_source_function
            .get(&entry)
            .map_or(Vec::new(), |rows| {
                rows.iter()
                    .map(|&i| &self.refs[i])
                    .filter(|r| {
                        r.kind != XrefKind::Jump || self.function_containing(r.to) != Some(entry)
                    })
                    .collect()
            })
    }

    /// The function containing `vma`. ARM frame recovery uses reachable bodies;
    /// other walks use the greatest known entry `<= vma`.
    ///
    /// `None` unless the walk actually decoded `vma`, so a data address never
    /// gets attributed to whichever function happens to precede it in memory.
    pub fn function_containing(&self, vma: u64) -> Option<u64> {
        if !self.decoded.contains(&vma) {
            return None;
        }
        self.body_owners.as_ref().map_or_else(
            || self.interior.get(&vma).copied().or_else(|| self.funcs.range(..=vma).next_back().copied()),
            |owners| owners.get(&vma).copied(),
        )
    }

    /// The decoded instruction's owner established by reachable-body analysis.
    /// Returns `None` for walks without retained body owners or instructions
    /// outside those bodies; never estimates ownership from address order.
    pub fn reachable_function_containing(&self, vma: u64) -> Option<u64> {
        self.body_owners.as_ref()?.get(&vma).copied()
    }

    /// Did the walk treat `vma` as a function entry (seeded or CALL-discovered)?
    pub fn is_function_entry(&self, vma: u64) -> bool {
        self.funcs.contains(&vma)
    }

    /// Did the walk decode an instruction at `vma`?
    pub fn is_decoded(&self, vma: u64) -> bool {
        self.decoded.contains(&vma)
    }

    /// (kuna) `picpool`: the address a pointer the image stores in its data
    /// names, filed as the walk files the Thumb pointers it composes
    /// (`thumb_target`). On 32-bit ARM a stored pointer to Thumb code holds
    /// the code's address with bit 0 set, and no instruction starts at an odd
    /// address. So an odd `v` whose even half lies in an executable section is
    ///
    /// - a Thumb pointer, filed at that even half, where the walk decoded an
    ///   instruction or knows a function entry there;
    /// - `None` where it knows neither: `v` may name Thumb code at the even
    ///   half or a byte at `v`, and nothing the walk saw tells which. A caller
    ///   lists such a pointer as stored and says so.
    ///
    /// An odd `v` whose even half lies outside the executable sections is the
    /// address of a byte, such as a string's at an odd address. No instruction
    /// or function entry can be there, so it is filed as stored, as is every
    /// even `v`, and every `v` of another architecture or of an image whose
    /// section addresses are not the runtime ones.
    pub fn stored_pointer(&self, v: u64) -> Option<u64> {
        let entry = v & !1;
        if v & 1 == 0 || !in_range(&self.thumb_code, entry) {
            return Some(v);
        }
        (self.decoded.contains(&entry) || self.funcs.contains(&entry)).then_some(entry)
    }

    /// Does a decoded direct call or branch target `vma` outside the sections the
    /// walk decodes? A call through a slot does not count: its target is the slot.
    pub fn is_stopped_flow_target(&self, vma: u64) -> bool {
        self.stopped.contains(&vma)
    }

    /// The [`is_stopped_flow_target`](Self::is_stopped_flow_target) addresses
    /// the walk decoded no instruction at, in address order: code the descent was
    /// pointed at and stopped short of.
    pub fn undecoded_flow_targets(&self) -> impl Iterator<Item = u64> + '_ {
        self.stopped.iter().copied().filter(|to| !self.decoded.contains(to))
    }

    /// A direct call site the walk decoded for an out-of-section focus address.
    /// Call rows through import slots and inferred indirect calls cannot set it.
    pub fn stopped_direct_call_site(&self, vma: u64) -> Option<u64> {
        self.stopped_direct_calls.get(&vma).copied()
    }

    /// Paint into `arch`'s decode context the mode each `blx` wrote at a
    /// callee, over the instructions the carrying walk decoded there. The walk
    /// itself paints only its rolled-back scope, so a caller that decompiles a
    /// callee before the caller whose decode commits that mode (a headerless
    /// image's callee-first order) publishes it first. Nothing past the decoded
    /// instructions changes.
    pub fn publish_called_modes(&self, arch: &Architecture) {
        let Some(space) = arch.manage().get_default_code_space().map(Rc::clone) else {
            return;
        };
        arch.with_context_db_mut(|db| {
            for &(start, end, mode) in &self.called_spans {
                let start = Address::new(Rc::clone(&space), start);
                let end = Address::new(Rc::clone(&space), end);
                let _ = db.set_variable_region(b"TMode", &start, &end, mode);
            }
        });
    }

    /// How many distinct instructions the walk decoded.
    pub fn instruction_count(&self) -> usize {
        self.insns
    }

    /// Every instruction the walk decoded, as `(vma, length)`, in strictly
    /// ascending address order: the exact set of addresses [`Self::is_decoded`]
    /// accepts (count equals [`Self::instruction_count`]).
    ///
    /// `vma` is an aligned default-code-space byte offset (already scaled by
    /// `code_space.get_word_size()` on word-addressed targets, with no ISA mode
    /// bit such as ARM Thumb bit 0, and without carrying the decode context
    /// mode). `length` is the positive (`>= 1`) byte span returned by
    /// `Translate::one_instruction` — on delay-slot architectures (MIPS, SPARC,
    /// SuperH) it includes any folded delay-slot instruction(s), so it can
    /// exceed `instruction_length` / `disassemble_at`. Two entries may overlap
    /// in byte extent when the walk decoded overlapping byte ranges or when
    /// control flow directly enters a delay slot. Populated by every `build*`
    /// constructor (including [`build_in`]); empty when the architecture has no
    /// default code space.
    pub fn decoded_instructions(&self) -> impl Iterator<Item = (u64, u32)> + '_ {
        self.lengths.iter().copied()
    }

    /// How many instructions each of `entries` reaches by its own descent:
    /// fall-through, branches and the switch cases the walk read, stopping at
    /// every other seeded entry. Code two entries share counts for both, whichever
    /// of them the walk reached it from first. Each count stops at `cap`; every
    /// count is zero unless the index came from [`build_measured`].
    pub fn function_instruction_counts(&self, entries: &[u64], cap: usize) -> Vec<usize> {
        let Some(flow) = &self.flow else {
            return vec![0; entries.len()];
        };
        let mut seen = vec![0u32; flow.insns.len()];
        let mut stack = Vec::new();
        entries
            .iter()
            .enumerate()
            .map(|(i, &entry)| flow.count_from(entry, cap, &mut seen, i as u32 + 1, &mut stack))
            .collect()
    }

    /// Every jump table the walk read.
    pub fn switch_tables(&self) -> &[SwitchTable] {
        &self.switches
    }

    /// Does the walk of the function entered at `entry` decode a **computed
    /// call** — a `CALLIND`, whose destination is a value rather than an
    /// address?
    ///
    /// Such a call files no Call edge (there is no static target to file one
    /// against), so a caller reading [`Self::refs_from_function`] cannot
    /// otherwise tell "this function calls nothing" from "this function's
    /// callee is decided at run time".
    ///
    /// `CALLIND` only. An indirect *branch* is not one: a jump table and a
    /// forwarding veneer's `jmp [slot]` both lift to `BRANCHIND`, and the
    /// veneer's target is recoverable anyway ([`Self::veneer_slot`]). The call
    /// site is attributed by the same ownership rule
    /// [`Self::refs_from_function`] buckets that instruction's references by, so
    /// the two can never name different functions.
    pub fn has_indirect_calls(&self, entry: u64) -> bool {
        self.indirect_callers.contains(&entry)
    }

    /// Every decoded `CALLIND` instruction, in strictly ascending address order:
    /// the exact sites [`Self::has_indirect_calls`] folds onto their containing
    /// functions.
    ///
    /// Each `vma` is an aligned default-code-space byte offset (matching
    /// [`Self::is_decoded`] and [`Self::decoded_instructions`]), and every
    /// listed site satisfies [`Self::is_decoded`]. Membership follows raw
    /// `CPUI_CALLIND` in the instruction's p-code (including loader transfer
    /// stubs reclassified as computed jumps). A site's owner is
    /// [`Self::function_containing`]; a site with no containing function (for
    /// example, outside every reachable body of a walk that keeps bodies) has
    /// none, and no function reports it. Targets or slots the walk resolves for
    /// a site appear in [`Self::refs_from_instruction`]: a fixed slot read or
    /// resolved call-table entry as [`XrefKind::Call`], and a proven immutable
    /// GOT callee as [`XrefKind::Call`] with its slot recorded as
    /// [`XrefKind::Read`]. An unresolved computed call files no
    /// [`XrefKind::Call`] edge during the walk (though [`Self::add_scoped_call`]
    /// may add one afterward). Populated by every `build*` constructor
    /// (including [`build_in`]); empty when the architecture has no default
    /// code space.
    pub fn indirect_call_sites(&self) -> impl Iterator<Item = u64> + '_ {
        self.indirect_call_sites.iter().copied()
    }

    /// (kuna `unreadtable`) Every decoded computed jump that indexes a table of
    /// jump targets the walk read nothing from, in address order: a switch
    /// whose base or range check it could not prove, or an unchecked table.
    /// Whatever is reached only through one was not decoded, so a reference
    /// made there is in no answer. A jump through a pointer, a forwarding
    /// veneer and a return are not ones ([`super::kuna_unreadtable`]).
    ///
    /// With `entry`, only the ones dispatched from the function entered there,
    /// by the ownership rule [`Self::refs_from_function`] buckets references
    /// by. The jumps are classified here rather than by the walk, re-reading
    /// the code above each from `file` through `arch` (the program the index
    /// was built over), so a caller that never asks pays nothing.
    pub fn unread_tables(&self, file: &object::File, arch: &Architecture, entry: Option<u64>) -> Vec<u64> {
        self.unread_tables_in(&ObjectView::new(file), arch, entry)
    }

    /// [`Self::unread_tables`] over any image ([`ImageView`]).
    pub fn unread_tables_in(&self, view: &dyn ImageView, arch: &Architecture, entry: Option<u64>) -> Vec<u64> {
        let asked: Vec<&Unread> =
            self.unread.iter().filter(|u| entry.is_none_or(|e| self.function_containing(u.at) == Some(e))).collect();
        if asked.is_empty() {
            return Vec::new();
        }
        let ptr_width = crate::kuna_imageview::pointer_width(view, arch);
        let (Some(code_space), Some(pool), Some(image)) = (
            arch.manage().get_default_code_space().map(Rc::clone),
            PoolImage::new_in(view, ptr_width),
            kuna_unreadtable::image_in(view, ptr_width),
        ) else {
            return Vec::new();
        };
        let translate = arch.translate();
        let data_space = arch.manage().get_default_data_space().filter(|s| Rc::ptr_eq(s, &code_space)).cloned();
        let exec = super::ExecutableCoverage::from_view(view).ranges;
        let mapped = range_union(crate::kuna_imageview::mapped_ranges(view));
        let preserved = kuna_switchtable::preserved_registers(arch);
        let sp = arch.manage().get_stack_space().and_then(|s| s.get_spacebase(0).ok());
        let reach = kuna_unreadtable::Reach {
            pool: &pool,
            image: &image,
            exec: &exec,
            preserved: &preserved,
            mapped: &mapped,
            sp: sp.map(|b| kuna_switchtable::Key::Reg(b.offset, b.size)),
            funcs: &self.funcs,
        };
        let decoded = |at: u64| self.decoded.contains(&at);
        let probe = translate.decode_context_scope();
        if let Some(scope) = &probe {
            let _ = scope.protect_variable(b"TMode");
            let _ = scope.protect_variable(b"ISA_MODE");
        }
        asked
            .into_iter()
            .filter(|u| {
                let _selection = super::kuna_walkcontext::InstructionMode::select(arch, translate, &code_space, u.at, u.mode);
                let ops = u.ops(arch);
                kuna_unreadtable::indexes_table(translate, &code_space, data_space.as_ref(), &decoded, u.at, &ops, &reach)
            })
            .map(|u| u.at)
            .collect()
    }
}

/// One emitted p-code op, whole: the opcode, the output varnode, and every
/// input. [`super::decode::decode_one`] keeps only `in0` (all the flow
/// classifier needs); the parts it drops are what the data-reference scan is
/// made of — the output says a memory location was written, the later inputs
/// carry the addresses.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FullOp {
    pub(crate) opcode: OpCode,
    pub(crate) out: Option<VarnodeData>,
    pub(crate) ins: Vec<VarnodeData>,
}

/// A capturing [`PcodeEmit`] that keeps every emitted op whole.
///
/// One capture is reused for the whole walk: [`FullCapture::begin`] rewinds the
/// cursor instead of dropping the ops, so each slot's input vector is refilled in
/// place. Allocating per op cost one heap allocation for every p-code op in the
/// program (1.44 M on a 466 KB obfuscated i386 image).
#[derive(Default)]
pub(crate) struct FullCapture {
    ops: Vec<FullOp>,
    /// How many of `ops` the current instruction has filled.
    filled: usize,
}

impl FullCapture {
    /// Start capturing a new instruction over the retained storage.
    pub(crate) fn begin(&mut self) {
        self.filled = 0;
    }

    /// The ops the current instruction emitted.
    pub(crate) fn ops(&self) -> &[FullOp] {
        &self.ops[..self.filled]
    }
}

impl PcodeEmit for FullCapture {
    fn dump(
        &mut self,
        _addr: &Address,
        opc: OpCode,
        outvar: Option<&VarnodeData>,
        vars: &[VarnodeData],
    ) {
        if self.filled == self.ops.len() {
            self.ops.push(FullOp { opcode: opc, out: outvar.cloned(), ins: vars.to_vec() });
        } else {
            let slot = &mut self.ops[self.filled];
            slot.opcode = opc;
            slot.out = outvar.cloned();
            slot.ins.clear();
            slot.ins.extend_from_slice(vars);
        }
        self.filled += 1;
    }
}

/// A capturing [`AssemblyEmit`] for the one instruction being decoded.
#[derive(Default)]
struct AsmCapture {
    text: String,
}

impl AssemblyEmit for AsmCapture {
    fn dump(&mut self, _addr: &Address, mnem: &str, body: &str) {
        self.text.clear();
        self.text.push_str(mnem);
        if !body.is_empty() {
            self.text.push(' ');
            self.text.push_str(body);
        }
    }
}

/// The seed set a STANDALONE reference walk needs: the caller's committed
/// function inventory, plus the `<patternpairs>` prologue starts on the
/// architectures the drivers route through the Listing tier (DIV-20/DIV-68).
///
/// `kuna xrefs` does its own recursive descent ([`build`] follows every direct
/// CALL out of its seeds), so the only thing the analysis-tier Listing walk
/// contributed to a reference query was a richer seed set — and building that
/// Listing means decoding the whole program a second time. Handing the same
/// prologue starts straight to the reference walk keeps the seeds and drops the
/// duplicate decode. x86-64 is untouched (its entry oracles already carry the
/// prologue scan, and the drivers inject nothing there), so the seed set on that
/// architecture is exactly the caller's inventory.
pub fn discovery_seeds(file: &object::File, entries: &[u64], patterns: bool) -> Vec<u64> {
    discovery_seeds_in(&ObjectView::new(file), entries, patterns)
}

/// [`discovery_seeds`] over any image. On a view with no object file the
/// prologue starts are those in its code regions.
pub fn discovery_seeds_in(view: &dyn ImageView, entries: &[u64], patterns: bool) -> Vec<u64> {
    let mut seeds: Vec<u64> = entries.to_vec();
    if patterns && view.architecture() != object::Architecture::X86_64 {
        let execs = crate::kuna_imageview::executable_ranges(view);
        seeds.extend(
            crate::entry::full_pattern_starts_in(view)
                .into_iter()
                .filter(|&vma| execs.iter().any(|&(lo, hi)| vma >= lo && vma < hi)),
        );
    }
    seeds.sort_unstable();
    seeds.dedup();
    seeds
}

/// Walk every function reachable from `seeds` and index every reference edge.
///
/// `file` supplies the section partition (which VMAs are code, which are mapped
/// data); `arch` + `translate` are the live engine the caller already
/// bootstrapped, so the decode reads through the loader that is already attached
/// and honours the same decode-mode context (ARM Thumb / MIPS16) the Listing
/// walk paints. `seeds` is the caller's function inventory — the walk explores
/// the call graph out of it, so a callee the inventory missed is still covered.
///
/// Never fails and never panics past a bad decode: an undecodable address just
/// ends that path, exactly as [`super::walk`] does.
pub fn build(
    file: &object::File,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
) -> XrefIndex {
    build_in(&ObjectView::new(file), arch, translate, seeds)
}

/// [`build`] over any image ([`ImageView`]). What only an object file holds
/// (mapping symbols, the GOT, a PIC base, decode-mode markers) is absent from
/// a view without one, so those refinements stay off; the decode-mode context
/// is whatever the loader painted.
pub fn build_in(
    view: &dyn ImageView,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
) -> XrefIndex {
    descend(view, arch, translate, seeds, &[], (&[], &[]), false, true)
}

/// [`build`], also keeping the successor graph
/// [`XrefIndex::function_instruction_counts`] measures each entry's own body on.
/// It costs one `(vma, len)` row per decoded instruction and one row per branch,
/// which is why the plain walk does not keep it.
pub fn build_measured(
    file: &object::File,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
) -> XrefIndex {
    build_measured_in(&ObjectView::new(file), arch, translate, seeds)
}

/// [`build_measured`] over any image ([`ImageView`]), as [`build_in`] is [`build`].
pub fn build_measured_in(
    view: &dyn ImageView,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
) -> XrefIndex {
    descend(view, arch, translate, seeds, &[], (&[], &[]), true, true)
}

/// [`build_in`] (with `measured`, [`build_measured_in`]) for a whole-program
/// driver's call graph, which orders its decompilation: a gap-walk start inside a
/// sized function symbol is dropped, as over the Listing, instead of walked as
/// that symbol's own code ([`Interior`]), so the order is the Listing's.
pub fn build_call_order_in(
    view: &dyn ImageView,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
    measured: bool,
) -> XrefIndex {
    descend(view, arch, translate, seeds, &[], (&[], &[]), measured, false)
}

/// [`build`], plus the addresses the CALLER named.
///
/// A recursive descent answers for the code it can reach, and the one address a
/// reference query is certainly interested in is the one it was asked about — an
/// entry reached only through a function-pointer table has no direct CALL edge
/// pointing at it, so no seed set built from prologues and symbols reaches it and
/// `--from <that entry>` answers zero references about a function that plainly
/// has some. Each `focus` address is walked as a function of its own, but only
/// AFTER the seeded walk has drained: anything the natural descent claims is
/// already in `decoded` and skipped, so a focus address can only ADD coverage,
/// never re-attribute an instruction some other entry already owns. An address
/// that does not decode is dropped rather than recorded as a function.
pub fn build_with_focus(
    file: &object::File,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
    focus: &[u64],
) -> XrefIndex {
    build_with_focus_in(&ObjectView::new(file), arch, translate, seeds, focus)
}

/// [`build_with_focus`] over any image ([`ImageView`]).
pub fn build_with_focus_in(
    view: &dyn ImageView,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
    focus: &[u64],
) -> XrefIndex {
    descend(view, arch, translate, seeds, focus, (&[], &[]), false, true)
}

/// [`build_with_focus`], where a focus address may also lie in one of
/// `unflagged`: executable memory in a section not marked as code
/// ([`super::kuna_unflaggedcode`]). The caller naming such an address is not
/// enough to read its bytes as instructions; it is decoded when the image says
/// it is code, because a direct call or branch the seeded walk decoded targets
/// it, or because it is one of `declared` (an ELF `STT_FUNC`). Only its own body
/// is decoded: its branches are followed while they stay inside the range it
/// starts in, and a call out of it is filed and walked under the ordinary rules.
pub fn build_with_unflagged_focus(
    file: &object::File,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
    focus: &[u64],
    unflagged: &[(u64, u64)],
    declared: &[u64],
) -> XrefIndex {
    descend(&ObjectView::new(file), arch, translate, seeds, focus, (unflagged, declared), false, true)
}

/// The walk behind every `build*`.
///
/// (kuna `armframes`) On an ARM image a computed jump is tried as an A32
/// `addls pc,pc,rN,lsl #2` / `ldrls pc,[pc,rN,lsl #2]` table
/// ([`super::kuna_a32switch`]) before any other table read, because its
/// PC-relative operand names the dispatch itself rather than a table
/// ([`super::classify::Classified::predicated_skip`]).
///
/// (kuna) On an ARM image the skip any predicated instruction
/// lifts to stays one of its `flows` and is walked, but files no row
/// ([`super::classify::Classified::condition_skip`]). The skip leads `flows`,
/// so only the first flow equal to it is the skip: a predicated branch whose
/// label is the next instruction (`it eq; beq.w`) repeats the target and keeps
/// its row. A skip from an instruction with no fall-through (`bxne lr`,
/// `ldrne pc`, `addls pc`) that runs into another function's entry is the one
/// way into that function, which the call graph counts, so it keeps its
/// `Jump`; it is held with the mode the walk decoded it in, decided over the
/// final entry set after the walk, so the walk order cannot change which rows
/// survive, and rendered in that mode only when kept.
///
/// (kuna) On an ARM image a PLT stub's partial sums are not
/// references, its slot is ([`super::kuna_pltstub`]).
///
/// Only ARM frame recovery publishes decode modes, one instruction span at a
/// time, with the decoder's own mode writes masked ([`super::kuna_walkcontext`]).
/// Every other walk paints and decodes inside a `DecodeContextScope` rolled back
/// on return: a `globalset` there writes a mode up to the next change point, past
/// the code that called for it, and a later walk or decompile would read that
/// mode. On ARM that walk also carries each edge's mode with `TMode` writes
/// masked ([`super::kuna_walkcontext::WalkContext::carrying`]), so a `blx` to a
/// callee below its caller does not turn the rest of the caller or higher seeds
/// into Thumb, and stops fall-through at unconditional calls to no-return
/// functions.
///
/// A gap-walk start strictly inside a sized function symbol is walked as that
/// symbol's code ([`Interior`]) with `interior_walks`, and dropped without.
#[allow(clippy::too_many_arguments)]
fn descend(
    view: &dyn ImageView,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
    focus: &[u64],
    (unflagged, declared): (&[(u64, u64)], &[u64]),
    measure: bool,
    interior_walks: bool,
) -> XrefIndex {
    // A newly reached case can disprove the dispatch that reached it.
    // Discard that walk, including all its speculative descendants. Retry
    // without the rejected sites, then without TOC switches if necessary.
    let mut excluded = Some(HashSet::new());
    let mut late = HashMap::new();
    loop {
        match descend_once(view, arch, translate, seeds, focus, (unflagged, declared), measure, interior_walks, excluded.as_ref(), &late) {
            Ok(index) => return index,
            Err(TocRetry::Called(entries)) => late = entries,
            Err(TocRetry::Rejected(bad)) => {
                // A discarded case may have supplied a late call. Learn
                // these again without the rejected dispatches.
                late.clear();
                excluded = excluded.filter(|set| set.is_empty()).map(|_| bad);
            }
        }
    }
}

enum TocRetry {
    Called(HashMap<u64, u64>),
    Rejected(HashSet<u64>),
}

#[allow(clippy::too_many_arguments)]
fn descend_once(
    view: &dyn ImageView,
    arch: &Architecture,
    translate: &dyn Translate,
    seeds: &[u64],
    focus: &[u64],
    (unflagged, declared): (&[(u64, u64)], &[u64]),
    measure: bool,
    interior_walks: bool,
    excluded: Option<&HashSet<u64>>,
    late: &HashMap<u64, u64>,
) -> Result<XrefIndex, TocRetry> {
    let Some(code_space) = arch.manage().get_default_code_space().map(Rc::clone) else {
        return Ok(empty());
    };

    let pc_reads = kuna_decomp::kuna_pcread::Facts::new(arch);
    let coverage = super::ExecutableCoverage::from_view(view);
    let exec = &coverage.ranges;
    // A relocatable object is laid out synthetically by the loader, so the raw
    // `object` view's section addresses are pre-link and describe a different
    // address space than the seeds live in (`reloc_object::is_synthetically_laid_out`).
    // Detect it structurally instead of by format: if not one seed lands in an
    // executable section, the partition is not the runtime one — decline to gate
    // on it (the decode's own "no bytes here" error bounds the walk) and decline
    // to classify data references against it (they would all be wrong).
    let exec_set = range_union(exec.clone());
    let sections_are_runtime = !exec.is_empty() && seeds.iter().any(|&s| in_range(&exec_set, s));
    let stub_sites: HashSet<u64> =
        arch.loader_transfer_sites.iter().map(Address::get_offset).collect();
    let mapped = if sections_are_runtime { range_union(crate::kuna_imageview::mapped_ranges(view)) } else { Vec::new() };

    let preserve_bodies = sections_are_runtime
        && arch.analysis_funcstart_patterns
        && view.architecture() == object::Architecture::Arm;
    let prologues = preserve_bodies && arch.analysis_armframes && arch.analysis_armframes_full;
    let _private = (!prologues).then(|| translate.decode_context_scope()).flatten();

    // Paint the decode-mode context (ARM `TMode` / MIPS `ISA_MODE`) before the
    // first decode, exactly as the Listing walk does — without it a Thumb
    // function reads as A32 garbage and its references are fiction. Empty (and
    // free) on x86-64 and every language with no decode-mode context.
    let painter = match view.object() {
        Some(file) => ContextPainter::new(file, arch),
        None => ContextPainter::empty(),
    };
    if !painter.is_empty() {
        painter.paint_all(arch, &code_space);
    }

    let mut seed_set: BTreeSet<u64> = seeds.iter().copied().collect();
    if sections_are_runtime {
        seed_set.retain(|&s| in_range(&exec_set, s));
    }

    // Pool, table and veneer readers all use the primary image's byte ranges.
    // Never give them a different memory to match against those ranges.
    let data_space = arch.manage().get_default_data_space();
    let split = data_space.is_some_and(|d| !Rc::ptr_eq(d, &code_space));
    let data_space = data_space.filter(|_| !split).cloned();
    let secondary_map = view.object().is_none() && (0..arch.manage().num_spaces()).any(|id| {
        arch.manage().get_space(id).is_some_and(|s| !Rc::ptr_eq(s, &code_space) && is_processor_memory(s))
    });

    // (kuna) `picbase`: the module's PIC base register, when the program has one
    // this can prove. Detected before the walk because the base a function
    // *inherits* is established in a different function's prologue -- see
    // `kuna_picbase`. `None` (every non-PIC target, every image with no GOT)
    // leaves the walk below byte-identical to the pre-feature one. A 64-bit
    // image forms PC-relative addresses directly (RIP-relative, ADRP), so only
    // a 32-bit one pays for probing every seed's prologue.
    let ptr_width = crate::kuna_imageview::pointer_width(view, arch);
    let picbase: Option<(PicCtx, PicBase)> = if ptr_width != 8 && !mapped.is_empty() {
        PicCtx::new(arch, data_space.as_ref()).and_then(|ctx| {
            kuna_picbase::detect(view.object()?, translate, &code_space, &ctx, &seed_set).map(|b| (ctx, b))
        })
    } else {
        None
    };
    let mut pc_thunks = std::collections::HashMap::new();
    // (kuna) `ppc64toc`: the TOC pointer of a PowerPC64 image with one TOC base.
    // Not for a call order: an address taken through it would reorder the
    // functions of a whole-program decompilation, whose text depends on that.
    let toc = (ptr_width == 8 && !mapped.is_empty() && interior_walks)
        .then(|| kuna_ppc64toc::detect(view.object()?, arch, translate))
        .flatten();

    // (kuna) `poolref`: the read-only half of the image, so a read of a literal
    // pool word can be followed to what it points at. `None` (an image with no
    // read-only mapped section, and every relocatable object, whose sections are
    // not the runtime ones) leaves every reference below exactly as it was.
    let pool = if mapped.is_empty() { None } else { PoolImage::new_in(view, ptr_width) };
    let got_calls = if mapped.is_empty() { None } else {
        view.object().and_then(|file| super::kuna_gotcall::GotCalls::new(file, arch, &exec_set))
    };
    // (kuna) `picpool`: the GOT's file bytes, read through a PC-composed base.
    let got = if mapped.is_empty() { None } else { view.object().and_then(GotImage::new) };
    // (kuna) `pcform`: the addresses an instruction forms from its own address,
    // which the `checkOperands` floor must not drop. `None` unless the image
    // maps something below that floor. See [`super::kuna_pcform`].
    let pcform = PcForm::new(view, pool.as_ref(), &mapped);
    let max_entries = match arch.max_jumptable_size {
        0 => kuna_switchtable::DEFAULT_MAX_ENTRIES,
        n => n as usize,
    };
    let preserved = kuna_switchtable::preserved_registers(arch);
    // (kuna) `regoffset`: the register hard-wired to zero, where the machine has one.
    let zero = ["zero", "g0"].iter().find_map(|name| translate.get_register_data(name).ok());
    let displacements = super::kuna_regoffset::has_displacements_only(view, arch.analysis_regoffset_all);
    // (kuna) `regoffset`: x86's FPU instruction pointer, which every x87 instruction sets to its own address.
    let records = translate.get_register_data("FPUInstructionPointer").ok();
    // In position-independent MIPS code the row waits in `beside` for the walk to show what the register holds.
    let mips = matches!(view.architecture(), object::Architecture::Mips | object::Architecture::Mips64 | object::Architecture::Mips64_N32)
        && super::kuna_regoffset::has_displacements_only(view, false);
    let pages = (displacements && mips).then(|| super::kuna_mipspage::Pages::new(view, pool.as_ref())).flatten();
    let displacements = displacements && !mips;
    let mut beside: Vec<(u64, u64)> = Vec::new();
    let named_set = std::cell::OnceCell::new();
    let named = |at: u64| pool.as_ref().is_some_and(|p| named_set.get_or_init(|| p.code_named_in(view)).contains(&at));
    // (kuna `switchextent`) A dispatch's function spans the seeds around it;
    // its jump tables bound one no range check does (`kuna_switchextent`).
    let function_tables = pool.as_ref().map(super::kuna_switchextent::FunctionTables::new);
    let extent_entries = seed_set.clone();
    let next_table = |from: u64, table: u64| {
        let lo = extent_entries.range(..=from).next_back().copied()?;
        let hi = extent_entries.range(from + 1..).next().copied();
        function_tables.as_ref()?.next_after(translate, &code_space, data_space.as_ref(), &exec, lo, hi, table)
    };
    // (kuna `switchchain`) The seeds around a dispatch bound its function,
    // and the function's own next table, or any other address its code
    // names, bounds a table whatever `switchextent` says.
    let within = |from: u64, table: u64, end: u64, cases: &[u64]| {
        let Some(lo) = extent_entries.range(..=from).next_back().copied() else { return false };
        let hi = extent_entries.range(from + 1..).next().copied();
        let Some(tables) = function_tables.as_ref() else { return false };
        let data = data_space.as_ref();
        cases.iter().all(|&to| to >= lo && hi.is_none_or(|hi| to < hi))
            && tables.next_after(translate, &code_space, data, &exec, lo, hi, table).is_none_or(|next| next >= end)
            && !tables.names_inside(translate, &code_space, data, &exec, lo, hi, table, end)
    };
    let reach = kuna_switchtable::Reach {
        max_entries,
        preserved: &preserved,
        settled: false,
        named: Some(&named),
        next_table: arch.switch_extent.then_some(&next_table),
        entered: None,
        drained: false,
        revalue: false,
        within: Some(&within),
    };
    let arm = view.architecture() == object::Architecture::Arm;
    let pic_image = pool.as_ref().filter(|_| !split).map(|pool| kuna_picpool::Image {
        pool,
        mapped: &mapped,
        extended: view
            .object()
            .is_some_and(|file| [".got", ".got.plt", ".dynamic"].iter().any(|name| file.section_by_name(name).is_some())),
        data_space: data_space.as_ref(),
        got: got.as_ref(),
        preserved: &preserved,
        deref: arm,
    });
    // (kuna) `regcarry`: the register space a carried constant lives in.
    let carry_machine = CarryMachine::new(
        view,
        arch.manage().get_space_by_name("register").filter(|_| !split),
        data_space.as_ref(),
        &preserved,
        &mapped,
        pool.as_ref(),
        ptr_width,
    );
    let got_machine = pool.as_ref().filter(|pool| ptr_width == 4 && view.architecture() == object::Architecture::PowerPc && kuna_ppcgotbase::applies(pool, got.as_ref())).and_then(|pool| {
        let extents = view.object().map(kuna_ppcgotbase::function_extents).unwrap_or_default();
        kuna_ppcgotbase::Machine::new(arch.manage().get_space_by_name("register").cloned(), translate.get_register_data("r30").ok(), data_space.as_ref(), &preserved, pool, got.as_ref(), &mapped, extents)
    });
    let mut gotbase = kuna_ppcgotbase::GotBase::default();
    // (kuna) `ppc64toc`: the rows of the bodies read so far, filed after the walk.
    let mut toc_rows = kuna_ppc64toc::Pending::default();
    let mut toc_dispatches = Vec::new();
    let mut toc_fallthroughs = HashSet::new();
    let mut toc_decode_gap = false;
    // Additional ELFv1 entries justify an ABI argument only for this
    // switch reader. Do not seed walks or change other tables' bounds.
    let mut toc_entries = std::borrow::Cow::Borrowed(&extent_entries);
    if let Some(toc) = &toc {
        for entry in toc.descriptors.keys().filter(|at| !extent_entries.contains(at)) {
            toc_entries.to_mut().insert(*entry);
        }
    }
    let mut toc_called = HashMap::new();
    let mut toc_waiting = HashSet::new();
    let toc_image = std::cell::OnceCell::new();
    let toc_locals = std::cell::OnceCell::new();
    // (kuna) `switchtable`: the dispatches whose read stopped for want of a
    // decoded instruction ending at the key, as `(dispatch, mode, branch)`.
    let mut waiting: HashMap<u64, Vec<(u64, _, VarnodeData)>> = HashMap::new();
    // (kuna `calltable`) Indexed calls with no range check, read once the walk
    // has settled so a table that runs into the next one stops at its cases.
    let mut call_sites: Vec<(u64, VarnodeData)> = Vec::new();
    let thumb_tables = sections_are_runtime
        .then(|| super::kuna_thumbswitch::HalfwordTables::new_in(view, data_space.clone(), max_entries, ptr_width))
        .flatten();
    let a32_tables = pool
        .as_ref()
        .filter(|_| super::kuna_a32switch::applies(view, arch))
        .map(|pool| super::kuna_a32switch::A32Tables::new(arch, pool));

    let mut st = State::new(&seed_set, measure || preserve_bodies);

    // Reused across every decode in the walk (see [`FullCapture`]).
    let mut cap = FullCapture::default();
    let condskip = arm;
    let mut plt_stubs = arm
        .then(|| view.object().and_then(|file| PltStubs::for_file(file, data_space.as_ref(), &mapped)))
        .flatten();
    let mut raw: Vec<RawOp> = Vec::new();

    // Share the decoded partition with prologue recovery and AIF.
    let gapwalk = arch.analysis_aif.enabled();
    let mut fingerprint_contexts = (prologues && gapwalk)
        .then(super::kuna_fingerprintcontext::FingerprintContexts::default);
    let mut prologues_done = false;
    let mut pending_prologues: VecDeque<u64> = VecDeque::new();
    let mut frame_candidates = Vec::new();
    let mut frame_cache = crate::aif::ArmFrames::default();
    let mut frame_partition = None;
    let mut walk_context = if prologues {
        super::kuna_walkcontext::WalkContext::new(true, translate, arch, &code_space, exec)
    } else {
        arm.then(|| {
            // The modes the loader states: explicit-extent paints, retained
            // recovery spans, then (unless the input states the ISA) mapping
            // symbols and function symbols. Paints and section edges bound how
            // far a mode a `blx` wrote reaches.
            let mut known = super::kuna_walkcontext::KnownModes::default();
            for (start, end, mode) in painter.mode_paints() {
                match end {
                    Some(end) => known.paint(start, end, mode),
                    None => known.change(start),
                }
            }
            for &(start, end, mode) in &arch.arm_inventory_modes {
                known.paint(start, end, mode);
            }
            for &(start, end) in exec {
                known.edge(start);
                known.edge(end);
                // The database's own paints (the entry point, the inventory's
                // modes) bound a `blx` write as they bound it in decompilation.
                arch.with_context_db_mut(|db| {
                    let mut at = start;
                    while at < end {
                        let (_, first, last) =
                            db.get_context_bounds(&Address::new(Rc::clone(&code_space), at));
                        if first != 0 {
                            known.bound(first.max(start));
                        }
                        at = last.saturating_add(1).max(at + 1);
                    }
                });
            }
            if let Some(file) = view.object().filter(|_| !arch.input_arm_isa_override) {
                for (start, end, mode) in crate::loader::arm_markers::mapping_mode_runs(file) {
                    known.paint(start, end, mode);
                }
                for (at, mode) in crate::loader::arm_markers::function_symbol_modes(file) {
                    known.point(at, mode);
                }
            }
            super::kuna_walkcontext::WalkContext::carrying(translate, arch, known)
        }).flatten()
    };
    if prologues && arch.analysis_listing && arch.input_arm_isa_override {
        if let Some(context) = &mut walk_context {
            context.seed_inventory_modes(seed_set.iter().copied(), &arch.arm_inventory_modes);
        }
    }
    // The fall-throughs a carrying walk stopped at calls that never return, with
    // the mode each carried, resumed past their pools once nothing else is left.
    let mut halted: VecDeque<(u64, Option<u32>)> = VecDeque::new();
    // The seeds a carrying walk takes up once nothing else is left, because
    // nothing states their mode and no paint reaches them: a call into one, or
    // a `blx` below one, gives it a mode first.
    let mut unstated: VecDeque<u64> = VecDeque::new();
    let mut resumed: Option<Option<u32>> = None;
    let mut called_spans: Vec<(u64, u64, u32)> = Vec::new();
    if walk_context.as_ref().is_some_and(|context| context.is_carrying()) {
        st.reads = Some(HashSet::new());
    }
    let mut frame_context = None;
    let mut frame_modes: Option<super::kuna_framemode::FrameModes> = None;
    let mut frame_reconciled = false;
    let mut gapwalk_done = false;
    let mut partition: Vec<(u64, u32)> = Vec::new();
    // Candidates are undefined in the initial partition; only later decodes can cover them.
    let mut recovered_spans: BTreeMap<u64, u32> = BTreeMap::new();

    let mut func_queue: VecDeque<u64> = seed_set.iter().copied().collect();
    let mut walked: HashSet<u64> = HashSet::new();

    // The caller-named addresses the seeded walk did not already cover, tried one
    // at a time once the queue drains (see [`build_with_focus`]).
    let mut pending_focus: Vec<u64> =
        focus.iter().copied().filter(|f| !seed_set.contains(f)).collect();
    pending_focus.sort_unstable();
    pending_focus.dedup();
    pending_focus.reverse();
    let mut focused: Vec<u64> = Vec::new();
    let unflagged = range_union(unflagged.to_vec());
    let forced: HashSet<u64> = if sections_are_runtime {
        focus.iter().copied()
            .filter(|&f| !in_range(&exec_set, f) && in_range(&unflagged, f))
            .collect()
    } else {
        HashSet::new()
    };
    // Only the focus pass decodes a forced address; the descent that reaches one
    // as a callee first stops at it, as it always has.
    let mut admitted: HashSet<u64> = HashSet::new();
    let mut stopped: BTreeSet<u64> = BTreeSet::new();
    let mut stopped_direct_calls = BTreeMap::<u64, u64>::new();
    // Gap-walk starts strictly inside a sized function symbol, walked as that
    // symbol's own code ([`Interior`]).
    let mut interior_roots: HashMap<u64, Interior> = HashMap::new();
    // The image's ARM and AArch64 mapping symbols, which alone say where an
    // interior walk may decode ([`code_markers`]), read once.
    let mut markers: Option<Vec<(u64, u8)>> = None;

    loop {
        let mut interior: Option<Interior> = None;
        // Drain known entries first, then merge recovered roots and focus addresses
        // in address order. Earlier entries claim their full instruction spans
        // before an interior candidate can become a boundary.
        let entry = match func_queue.pop_front() {
            Some(entry) if seed_set.contains(&entry)
                && walk_context.as_ref().is_some_and(|context| context.defers(entry)) =>
            {
                unstated.push_back(entry);
                continue;
            }
            Some(entry) => entry,
            None if !unstated.is_empty() => unstated.pop_front().unwrap(),
            None if prologues && !prologues_done => {
                prologues_done = true;
                let mut listing = partition_listing(&partition, &st.funcs, &coverage);
                if gapwalk {
                    render_fingerprints(
                        &mut listing, &st.funcs, arch, translate, &code_space,
                        &partition, fingerprint_contexts.as_ref(),
                    );
                }
                let frames = crate::aif::raw_arm_frames(
                    view, &listing, arch, translate, Rc::clone(&code_space), exec, true, None,
                );
                let found = frames.roots.clone();
                frame_cache = frames;
                if !found.is_empty() {
                    gapwalk_done = false;
                    frame_partition = Some(listing);
                    frame_context = translate.context_scope();
                    frame_modes = Some(super::kuna_framemode::FrameModes::new(&found));
                }
                pending_prologues.extend(found.iter().copied());
                frame_candidates = found;
                frame_candidates.sort_unstable();
                continue;
            }
            None if pending_prologues.front().is_some_and(|root| {
                pending_focus.last().is_none_or(|focus| root <= focus)
            }) => {
                let root = pending_prologues.pop_front().unwrap();
                if st.decoded.contains(&root) || partition_covers(&recovered_spans, root) {
                    continue;
                }
                seed_set.insert(root);
                st.funcs.insert(root);
                if let Some(flow) = st.flow.as_mut() {
                    flow.seeds.push(root);
                }
                root
            }
            None => match pending_focus.pop() {
                Some(f) => {
                    let admit = forced.contains(&f) && (declared.contains(&f) || stopped.contains(&f));
                    if st.decoded.contains(&f) || partition_covers(&recovered_spans, f)
                        || (sections_are_runtime && !in_range(&exec_set, f) && !admit)
                    {
                        continue;
                    }
                    if admit {
                        walked.remove(&f);
                        admitted.insert(f);
                    }
                    match interior_roots.get(&f) {
                        Some(&root) => interior = Some(root),
                        None => {
                            st.funcs.insert(f);
                            focused.push(f);
                        }
                    }
                    f
                }
                // (kuna, `aif`) Nothing reachable is left: run the speculative
                // gap-walk over the partition THIS walk left behind, and take up
                // whatever it finds as more entries to walk. See `gap_entries`.
                None if frame_partition.is_some() && (!frame_reconciled
                    || frame_modes.as_ref().is_some_and(|modes| !modes.stale().is_empty())) =>
                {
                    let replacements = if gapwalk {
                        let original = frame_partition.as_ref().unwrap();
                        let candidates = frame_candidates.iter().copied()
                            .filter(|root| st.funcs.contains(root)).collect();
                        let mut corpus = partition_listing(&partition, &st.funcs, &coverage);
                        render_fingerprints(
                            &mut corpus, &st.funcs, arch, translate, &code_space,
                            &partition, fingerprint_contexts.as_ref(),
                        );
                        render_frame_flow(&mut corpus, &st);
                        crate::aif::arm_frame_prefixes(
                            &mut frame_cache, original, &corpus, &candidates, &focused, frame_context.as_ref(),
                            arch, translate, Rc::clone(&code_space),
                        )
                    } else {
                        BTreeMap::new()
                    };
                    let extendable = !replacements.is_empty()
                        && replacements.values().all(|prefix| !st.decoded.contains(prefix))
                        && frame_modes.as_ref().is_some_and(|modes| modes.stale().is_empty()
                            && modes.decoded_as_arm(&replacements))
                        && frame_cache.preserves_frame_bodies(&replacements)
                        && frame_cache.prefixes_in_arm_context(&replacements, arch, &code_space)
                        && frame_context.as_ref().is_some_and(|context| {
                            let _original = context.probe_original();
                            frame_cache.prefixes_in_arm_context(&replacements, arch, &code_space)
                        });
                    if extendable {
                        kuna_prefixreuse::discard_bodies(&mut st, &mut partition, &mut recovered_spans,
                            &mut fingerprint_contexts, frame_modes.as_ref().unwrap(), &replacements);
                        frame_candidates.retain(|root| !replacements.contains_key(root));
                        frame_candidates.extend(replacements.values().copied());
                        frame_candidates.sort_unstable();
                        frame_candidates.dedup();
                        for (&root, &prefix) in &replacements {
                            seed_set.remove(&root);
                            seed_set.insert(prefix);
                            st.funcs.remove(&root);
                            st.funcs.insert(prefix);
                            walked.remove(&prefix);
                            func_queue.push_back(prefix);
                        }
                        if let Some(flow) = &mut st.flow {
                            flow.seeds.retain(|root| !replacements.contains_key(root));
                            flow.seeds.extend(replacements.values().copied());
                        }
                        frame_modes.as_mut().unwrap().replace(&replacements);
                        frame_reconciled = false;
                        gapwalk_done = false;
                        continue;
                    }
                    // Remove obsolete speculative callers before trusting their mode evidence.
                    let stale = if replacements.is_empty() {
                        frame_modes.as_ref().unwrap().stale().clone()
                    } else {
                        BTreeSet::new()
                    };
                    if !replacements.is_empty() || !stale.is_empty() {
                        let reconciled: BTreeSet<_> = frame_candidates.iter().copied()
                            .filter(|root| !replacements.contains_key(root) && !stale.contains(root))
                            .chain(replacements.values().copied()).collect();
                        drop(frame_context.take());
                        frame_context = translate.context_scope();
                        // Replaced bodies can invent callees as well as references.
                        // Rebuild from independent roots, then reconsider newly uncalled frames.
                        seed_set = seeds.iter().copied().filter(|&s| {
                            !sections_are_runtime || in_range(&exec_set, s)
                        }).collect();
                        st = State::new(&seed_set, measure || preserve_bodies);
                        gotbase.reset();
                        toc_rows.reset();
                        toc_dispatches.clear();
                        toc_fallthroughs.clear();
                        toc_decode_gap = false;
                        toc_called.clear();
                        toc_waiting.clear();
                        waiting.clear();
                        call_sites.clear();
                        halted.clear();
                        unstated.clear();
                        called_spans.clear();
                        func_queue = seed_set.iter().copied().collect();
                        frame_candidates = reconciled.into_iter().collect();
                        frame_modes = Some(super::kuna_framemode::FrameModes::new(&frame_candidates));
                        frame_reconciled = false;
                        gapwalk_done = false;
                        pending_prologues = frame_candidates.iter().copied().collect();
                        pending_focus = focus.iter().copied()
                            .filter(|f| !seed_set.contains(f)).collect();
                        pending_focus.sort_unstable();
                        pending_focus.dedup();
                        pending_focus.reverse();
                        focused.clear();
                        admitted.clear();
                        stopped.clear();
                        stopped_direct_calls.clear();
                        walked.clear();
                        if let Some(context) = &mut walk_context { context.reset(); }
                        partition.clear();
                        fingerprint_contexts = gapwalk.then(Default::default);
                        recovered_spans.clear();
                        pc_thunks.clear();
                        interior_roots.clear();
                    } else {
                        frame_reconciled = true;
                    }
                    continue;
                }
                // The bytes after a call that never returns, past the pool
                // words the walk read: code no call reaches (a static function
                // only a pointer names) or code a compiler kept after the call.
                // Taken once every called function has its mode, and before
                // the gap walk guesses entries inside the same bytes.
                None if !halted.is_empty() => {
                    let (fall, mode) = halted.pop_front().unwrap();
                    let read = |at: u64| st.reads.as_ref().is_some_and(|reads| reads.contains(&at));
                    let mut at = fall;
                    if at % 4 == 2 && read(at + 2) {
                        at += 2;
                    }
                    // A `vldr` or `ldrd` literal files no Read row for the
                    // words it loads, so up to two unread words between read
                    // words are still pool.
                    if read(at) {
                        loop {
                            while read(at) {
                                at += 4;
                            }
                            match (1..=2u64).find(|&words| read(at + 4 * words)) {
                                Some(words) => at += 4 * words,
                                None => break,
                            }
                        }
                    }
                    if st.decoded.contains(&at) || walked.contains(&at)
                        || (sections_are_runtime && !in_range(&exec_set, at))
                    {
                        continue;
                    }
                    resumed = Some(mode);
                    at
                }
                None if gapwalk && !gapwalk_done => {
                    gapwalk_done = true;
                    let mut found = gap_entries(
                        arch,
                        translate,
                        &code_space,
                        &partition,
                        &st.funcs,
                        &coverage,
                        fingerprint_contexts.as_ref(),
                        frame_partition.as_ref(),
                        Some(&crate::aif::kuna_aifbracket::BracketEvidence::from_view(view, exec, ptr_width)),
                        st.refs.iter().filter(|r| r.secondary.is_none() && matches!(r.kind, XrefKind::Data | XrefKind::Read)).map(|r| r.to).collect(),
                    );
                    if let Some(file) = view.object().filter(|_| !interior_walks) {
                        crate::entry::drop_inside_sized_bodies(file, &mut found);
                    } else if let Some(file) = view.object() {
                        let owners = crate::entry::sized_owners(file, &found);
                        let marks: &[(u64, u8)] = if owners.is_empty() { &[] } else { markers.get_or_insert_with(|| code_markers(file)) };
                        if marks.is_empty() {
                            // No mapping symbol says which bytes are code: keep the drop.
                            found.retain(|start| !owners.contains_key(start));
                        } else {
                            let sections: Vec<(u64, u64)> =
                                file.sections().map(|s| (s.address(), s.address().saturating_add(s.size()))).collect();
                            found.retain(|&start| {
                                let Some(&(owner, end)) = owners.get(&start) else { return true };
                                if !st.funcs.contains(&owner) {
                                    return false;
                                }
                                // Only the mapping symbol that covers the start (the
                                // last at or below it in its section) says its bytes
                                // are code, and how they decode.
                                let Some(&(section, _)) = sections.iter().find(|&&(lo, hi)| lo <= start && start < hi) else {
                                    return false;
                                };
                                let below = marks.partition_point(|&(at, _)| at <= start);
                                let mode = match below.checked_sub(1).map(|i| marks[i]).filter(|&(at, _)| at >= section) {
                                    Some((_, b'a')) => Some(0),
                                    Some((_, b't')) => Some(1),
                                    Some((_, b'x')) => None,
                                    _ => return false,
                                };
                                interior_roots.insert(start, Interior { owner, end, mode });
                                true
                            });
                        }
                    }
                    pending_focus.extend(found.into_iter().rev());
                    continue;
                }
                // (kuna `calltable`) Nothing fell into these dispatches: a
                // pointer table with no range check above it is a call table
                // or nothing.
                None if arch.analysis_calltable && !waiting.is_empty() && pool.is_some() => {
                    let settled = kuna_switchtable::Reach { settled: true, ..reach };
                    let mut left: Vec<_> = waiting.drain().flat_map(|(_, sites)| sites).collect();
                    left.sort_unstable_by_key(|&(vma, ..)| vma);
                    for (vma, _, branch) in left {
                        let read = kuna_switchtable::register_targets(
                            translate, &code_space, data_space.as_ref(), &|a| st.decoded.contains(&a), vma, &branch,
                            pool.as_ref().unwrap(), &exec, &settled,
                        );
                        if !read.unbounded {
                            continue;
                        }
                        let run = kuna_calltable::call_table_run(read.cases, arm, |t| {
                            st.decoded.contains(&t) && !st.funcs.contains(&t)
                        });
                        if !kuna_calltable::is_call_table(&run, true, |t| st.funcs.contains(&t)) {
                            continue;
                        }
                        let text = assembly(translate, vma, &code_space);
                        for t in run.into_iter().collect::<BTreeSet<u64>>() {
                            st.file(vma, t, XrefKind::Call, &text);
                            if st.funcs.insert(t) {
                                func_queue.push_back(t);
                            }
                        }
                    }
                    continue;
                }
                None if !call_sites.is_empty() && pool.is_some() => {
                    for (vma, callind) in std::mem::take(&mut call_sites) {
                        let read = kuna_switchtable::register_targets(
                            translate, &code_space, data_space.as_ref(), &|a| st.decoded.contains(&a), vma, &callind,
                            pool.as_ref().unwrap(), &exec, &reach,
                        );
                        let run = kuna_calltable::call_table_run(read.cases, arm, |t| {
                            st.decoded.contains(&t) && !st.funcs.contains(&t)
                        });
                        let text = assembly(translate, vma, &code_space);
                        for t in run.into_iter().collect::<BTreeSet<u64>>() {
                            st.file(vma, t, XrefKind::Call, &text);
                            if st.funcs.insert(t) {
                                func_queue.push_back(t);
                            }
                        }
                    }
                    continue;
                }
                None => {
                    if let Some(context) = frame_context.take() {
                        context.commit();
                    }
                    break;
                }
            },
        };
        if !walked.insert(entry) {
            continue;
        }
        let resumed_mode = resumed.take();
        // An interior walk decodes in the mode its covering mapping symbol states.
        let entry_mode = match interior {
            Some(root) => root.mode,
            None => walk_context.as_ref().and_then(|context| match resumed_mode {
                Some(mode) => context.carried(entry, mode),
                None if prologues => context.entry(entry),
                None => Some(context.start(arch, &code_space, entry)),
            }),
        };
        // The function this walk's code belongs to: the containing symbol's for an
        // interior start, which a switch the walk did not read enters.
        let function = interior.map_or(entry, |root| root.owner);
        if interior.is_some() {
            st.carry.enter(entry);
        }
        // An interior walk's fall-throughs past a call, and the callees it waits
        // to walk until it is known not to have decoded data.
        let mut after_call: HashSet<u64> = HashSet::new();
        let mut callees: Vec<u64> = Vec::new();
        let mut insn_queue = VecDeque::from([(entry, entry_mode)]);
        let mut toc_jumps = VecDeque::new();
        let body_range = admitted.contains(&entry)
            .then(|| unflagged[unflagged.partition_point(|&(lo, _)| lo <= entry) - 1]);
        // (kuna) `switchtable`: the dispatches this body's decoding filled the gap
        // above, to read again once it drains.
        let mut woken: Vec<(u64, _, VarnodeData)> = Vec::new();
        // (kuna `switchflow`) The dispatches whose range check compares against
        // a register, read one at a time once nothing else is left to decode;
        // (kuna `guardvalue`) and those whose index's checks up the run are
        // read then, tagged.
        let mut deferred: VecDeque<(u64, _, VarnodeData, bool)> = VecDeque::new();
        let drained = kuna_switchtable::Reach { drained: true, ..reach };
        let revalued = kuna_switchtable::Reach { revalue: true, ..reach };
        // Only collected when a base exists: the admission rule needs the whole
        // body before any of it can be attributed (`kuna_picbase::scope`), and
        // buffering it costs nothing on the overwhelmingly common `None` path.
        let mut body: Vec<kuna_picbase::BaseCandidate> = Vec::new();
        // (kuna) `ppc64toc`: this body's instructions and the addresses its
        // branches go to, read once it drains.
        let mut toc_body: Vec<kuna_ppc64toc::Insn> = Vec::new();
        let mut toc_joins: Vec<u64> = Vec::new();
        // (kuna) `picpool`: the pool words this body is carrying towards the
        // `add` that turns each into an address. Per function, because the values
        // it tracks are live only inside one straight-line run.
        let mut picpool = PicPool::default();
        // (kuna) `picpool`: `poolref` rows for pool words still in flight, filed
        // once the body drains unless a PC fold consumed the word.
        let mut held: Vec<(u64, u64, String)> = Vec::new();
        st.carry.begin_body();
        // (kuna) `switchtable`: a dispatch can be decoded before the code that
        // falls into it -- breadth-first, or by a `.cold` fragment's jump back
        // into its parent's loop ahead of the parent's own walk -- and the slice
        // back from it stops at the gap. Whichever body later decodes the
        // instruction ending at the gap reaches the dispatch by falling into
        // it, so once that body drains it reads the table again and walks the
        // cases as its own.
        while let Some((vma, mode)) = insn_queue.pop_front().or_else(|| {
            let p = pool.as_ref()?;
            loop {
                let (batch, reach) = if !woken.is_empty() {
                    (std::mem::take(&mut woken), &reach)
                } else if let Some((vma, mode, branch, revalue)) = deferred.pop_front() {
                    (vec![(vma, mode, branch)], if revalue { &revalued } else { &drained })
                } else {
                    break;
                };
                for (vma, mode, branch) in batch {
                    let mut read = kuna_switchtable::TableRead::default();
                    if let Some(tables) = &a32_tables {
                        let decoded = |at: u64| st.decoded.contains(&at);
                        read = tables.targets(translate, &code_space, exec, &decoded, vma);
                    }
                    let predicated = a32_tables.is_some() && is_predicated(translate, &code_space, vma);
                    if read.cases.is_empty() && read.stated.is_none() && read.gap.is_none() && !predicated {
                        read = branch_cases(
                            translate,
                            &code_space,
                            data_space.as_ref(),
                            &st,
                            vma,
                            Some(&branch),
                            p,
                            exec,
                            reach,
                            thumb_tables.as_ref(),
                        );
                    }
                    if read.deferred || read.revalue {
                        deferred.push_back((vma, mode, branch, read.revalue));
                        continue;
                    }
                    if read.unbounded || (read.cases.is_empty() && read.stated.is_none()) {
                        if let Some(gap) = read.gap {
                            waiting.entry(gap).or_default().push((vma, mode, branch));
                        }
                        continue;
                    }
                    let text = if read.cases.is_empty() { String::new() } else { assembly(translate, vma, &code_space) };
                    st.take_switch(vma, function, &read.cases, read.stated, max_entries, &text);
                    picpool.cases(vma, &read.cases);
                    if toc.is_some() {
                        toc_joins.extend(&read.cases);
                        toc_rows.cases(vma, &read.cases);
                    }
                    if got_machine.is_some() {
                        gotbase.cases(vma, &read.cases);
                    }
                    insn_queue.extend(read.cases.iter().map(|&target| {
                        let target_mode = walk_context
                            .as_ref()
                            .and_then(|context| context.carried(target, mode));
                        (target, target_mode)
                    }));
                }
                if !insn_queue.is_empty() {
                    break;
                }
            }
            insn_queue.pop_front()
        }).or_else(|| toc_jumps.pop_front()) {
            if st.decoded.contains(&vma) {
                continue; // already decoded (the VisitStat dedup)
            }
            // Never walk out of this function into another *known* entry: the
            // instructions past that boundary belong to that function's own walk,
            // and mis-attributing them would put a callee's call sites under this
            // caller's name.
            if vma != entry && seed_set.contains(&vma) {
                continue;
            }
            // A recovered frame stops at another pending frame unless its own
            // validated body claimed that instruction.
            if vma != entry
                && frame_candidates.binary_search(&entry).is_ok()
                && frame_candidates.binary_search(&vma).is_ok()
                && !frame_cache.body_covers(entry, vma)
            {
                st.refused.insert(vma);
                continue;
            }
            if sections_are_runtime && !in_range(&exec_set, vma)
                && !body_range.is_some_and(|(lo, hi)| vma >= lo && vma < hi)
            {
                continue; // out of bounds (the `flow.rs` gate)
            }
            if interior.is_some_and(|root| vma < root.owner || vma >= root.end) {
                continue; // an interior walk stays in its symbol
            }
            let selection = walk_context.as_ref()
                .and_then(|context| context.select(arch, &code_space, vma, mode));
            if let Some(contexts) = &mut fingerprint_contexts {
                contexts.record(partition.len(), arch, &Address::new(Rc::clone(&code_space), vma), selection.as_ref());
            }
            let cached = frame_cache.replay(vma, translate, &code_space, &mut cap);
            let Some(len) = cached.or_else(|| decode(translate, vma, &code_space, &mut cap)) else {
                // A branch past an unlifted instruction can bypass the
                // high half even when no decoded edge enters the addi.
                toc_decode_gap |= toc.is_some() && in_range(&exec_set, vma);
                continue; // undecodable (or zero-length): stop this path
            };
            // Finish direct paths first. A longer default path can branch
            // past the guard, invalidating the dispatch and forcing a retry
            // of the entire image. Revisit just the bctr on an empty queue.
            if toc.is_some() && !insn_queue.is_empty()
                && cap.ops().last().is_some_and(|op| op.opcode == OpCode::CPUI_BRANCHIND)
                && toc.as_ref().zip(pool.as_ref()).is_some_and(|(toc, p)| {
                    kuna_ppc64switch::Dispatch::at(vma, p, toc, &toc_entries, arch.switch_stable_byte).is_some()
                })
            {
                toc_jumps.push_back((vma, mode));
                continue;
            }
            // Bytes under `$d` are data. An interior walk stops there; reaching
            // them other than past a call, it was decoding data.
            if interior.is_some() && under_data(markers.as_deref().unwrap_or_default(), vma, u64::from(len)) {
                if !after_call.contains(&vma) {
                    st.bad_roots.insert(entry);
                }
                continue;
            }
            let commits = if walk_context.is_some() && cached.is_none() {
                translate.last_context_commits()
            } else { Vec::new() };
            if let Some(selection) = &selection { selection.accept(len); }
            if let (Some(context), Some(mode)) = (walk_context.as_ref(), mode) {
                if context.is_carrying() && context.written_at(entry) == Some(mode) {
                    called_spans.push((vma, vma.saturating_add(u64::from(len)), mode));
                }
            }
            if let Some(modes) = &mut frame_modes {
                modes.record(entry, vma, len, mode);
            }
            st.record_decoded(vma, len);
            if interior.is_some() {
                st.interior.insert(vma, InteriorInsn { owner: function, root: entry });
            }
            if gapwalk || prologues {
                partition.push((vma, len));
            }
            if prologues_done {
                recovered_spans.insert(vma, len);
            }

            raw.clear();
            raw.extend(
                cap.ops()
                    .iter()
                    .map(|op| RawOp { opcode: op.opcode, in0: op.ins.first().cloned() }),
            );
            let mut c = classify(&raw, vma, len);
            c.follow_pc_read(pc_reads.as_ref(), translate, &code_space, vma, seeds);
            if stub_sites.contains(&vma) {
                c.flow = FlowType {
                    kind: FlowKind::ComputedJump, is_jump: true, is_computed: true, is_indirect: true,
                    ..Default::default()
                };
                c.fall_through = None;
                c.flows.clear();
                c.call_count = 0;
            }
            let proven_call = if c.flow.is_call && c.calls().is_empty() {
                got_calls.as_ref().zip(data_space.as_ref())
                    .and_then(|(calls, data)| calls.target(cap.ops(), data))
            } else {
                None
            };
            let proven_call = proven_call.filter(|_| {
                !super::kuna_gotcall::has_stated_callee(arch, &code_space, vma)
            });
            if let Some((_, target)) = proven_call {
                c.flows.insert(0, target);
                c.call_count = 1;
            }
            let skip = a32_tables.as_ref().and_then(|_| c.predicated_skip(vma, len));
            let mut condition = condskip.then(|| c.condition_skip(&raw, vma, len)).flatten();
            if let Some(fall) = c.fall_through.filter(|_| !waiting.is_empty()) {
                woken.extend(waiting.remove(&fall).into_iter().flatten());
            }
            if let Some(flow) = st.flow.as_mut() {
                flow.insns.push((vma, len, c.fall_through.is_some()));
                flow.jumps.extend(c.branches().iter().map(|&to| (vma, to)));
            }
            let formed = pcform.as_ref().map_or_else(Formed::default, |p| p.formed(vma, len));
            // A bare immediate cannot identify a memory on a split map.
            let mut spaced = Vec::new();
            if split || secondary_map {
                mapped_operands(arch, cap.ops(), &code_space, split, &mapped, &mut spaced);
            }
            let mut drefs = if split || mapped.is_empty() {
                Vec::new()
            } else {
                let fall_through = vma.wrapping_add(len as u64);
                let delayed = || has_delay_slot(translate, vma, &code_space, len);
                let site = super::kuna_regoffset::Site { vma, zeros: zero.as_slice(), displacements, records: records.as_slice() };
                let refs = data_refs(cap.ops(), data_space.as_ref(), &mapped, fall_through, pool.as_ref(), &formed, &delayed, &site);
                if pages.is_some() {
                    let site = super::kuna_regoffset::Site { displacements: true, ..site };
                    let offsets = refs.iter().filter(|&&(to, kind)| kind == XrefKind::Data && super::kuna_regoffset::is_offset(cap.ops(), to, &site));
                    beside.extend(offsets.map(|&(to, _)| (vma, to)));
                }
                refs
            };
            if let Some((slot, _)) = proven_call {
                super::kuna_gotcall::resolved_slot_reads(&mut drefs, slot);
            }
            // (kuna) `regcarry`: the address a register pair forms across
            // instructions. See [`super::kuna_regcarry`].
            if let Some(m) = &carry_machine {
                st.carry.step(m, kuna_regcarry::Insn {
                    vma,
                    ops: cap.ops(),
                    fall: c.fall_through,
                    branches: c.branches(),
                    calls: c.flow.is_call,
                    formed,
                });
            }
            // (kuna) `picpool`: the address a PC-relative literal-pool pair forms,
            // which is in neither of its two instructions on its own. See
            // [`super::kuna_picpool`].
            let seeded = pic_image.as_ref().and_then(|img| {
                let insn = Insn {
                    vma,
                    len,
                    fall: c.fall_through,
                    ops: cap.ops(),
                    branches: c.branches(),
                };
                picpool.step(img, insn, || insn_queue.iter().map(|&(at, _)| at).collect())
            });
            if let Some(m) = &got_machine {
                gotbase.step(m, vma, len as u32, c.fall_through, c.branches(), cap.ops());
            }
            let pointer = seeded.and_then(|word| {
                let i = drefs.iter().position(|&r| r == (word, XrefKind::Data))?;
                Some(drefs.remove(i).0)
            });
            // Every row this instruction produces carries the same render, and an
            // instruction that produces none needs no render at all.
            let only_skip = match c.flows.as_slice() {
                [t] if Some(*t) == condition => true,
                flows => flows.iter().all(|&t| Some(t) == skip),
            };
            let mut text = if only_skip && drefs.is_empty() && spaced.is_empty() && pointer.is_none() {
                String::new()
            } else {
                assembly(translate, vma, &code_space)
            };
            if let Some(word) = pointer {
                held.push((vma, word, text.clone()));
            }
            if let Some(stubs) = plt_stubs.as_mut() {
                for (from, to, text) in stubs.step(vma, len, cap.ops(), &mut drefs, &text) {
                    st.file(from, to, XrefKind::Data, &text);
                }
                if text.is_empty() && !drefs.is_empty() {
                    text = assembly(translate, vma, &code_space);
                }
            }

            if cap.ops().iter().any(|op| op.opcode == OpCode::CPUI_CALLIND) {
                st.indirect_call_sites.insert(vma);
            }

            for (index, &target) in c.flows.iter().enumerate() {
                let is_call = index < c.call_count;
                let kind = if is_call { XrefKind::Call } else { XrefKind::Jump };
                let outside_walk = sections_are_runtime && !in_range(&exec_set, target);
                if !is_call && condition == Some(target) {
                    condition = None;
                    if c.fall_through.is_none() {
                        st.skips.push((vma, target, function, mode));
                    }
                } else if is_call || condskip || Some(target) != skip {
                    st.file(vma, target, kind, &text);
                    if outside_walk && is_call && focus.contains(&target)
                        && raw.iter().any(|op| {
                            op.opcode == OpCode::CPUI_CALL && absolute_branch_target(op) == Some(target)
                        })
                    {
                        stopped_direct_calls.entry(target)
                            .and_modify(|site| *site = (*site).min(vma))
                            .or_insert(vma);
                    }
                }
                if outside_walk {
                    stopped.insert(target);
                }
                if is_call {
                    // A direct call and an independent descriptor must name
                    // the same code. Exclude PC capture and resolved callind.
                    if arch.switch_extent && toc.as_ref().is_some_and(|t| t.descriptors.contains_key(&target))
                        && target != vma.wrapping_add(u64::from(len)) && !extent_entries.contains(&target)
                        && raw.iter().any(|op| op.opcode == OpCode::CPUI_CALL && absolute_branch_target(op) == Some(target))
                        // An absolute branch cannot follow a shared object's load bias.
                        && (view.object().is_some_and(|f| f.kind() == object::ObjectKind::Executable)
                            || pool.as_ref().and_then(|p| p.word32_at(vma)).is_some_and(|w| w & 2 == 0))
                    {
                        // A newly opened case may itself call the guard.
                        // On replay require the original, independent caller.
                        if late.get(&target).is_none_or(|&from| from == vma) {
                            toc_called.entry(target).or_insert(vma);
                        }
                    }
                    let target_mode = walk_context.as_ref()
                        .and_then(|context| context.successor(target, mode, &commits));
                    if let Some(context) = &mut walk_context {
                        context.called(target, target_mode);
                        context.wrote(target, target_mode, &commits);
                    }
                    if let Some(modes) = &mut frame_modes { modes.called(target, target_mode); }
                    if interior.is_some() {
                        callees.push(target);
                    } else {
                        st.funcs.insert(target);
                        func_queue.push_back(target);
                    }
                } else {
                    let target_mode = walk_context.as_ref()
                        .and_then(|context| context.successor(target, context.carried(target, mode), &commits));
                    if pool.is_some() {
                        st.entries.record(target, vma);
                    }
                    insn_queue.push_back((target, target_mode));
                }
            }
            // An interior walk keeps a no-return call's fall-through: `$d` stops
            // it at a pool and it stays in its symbol, which a resumed root would not.
            let halts = interior.is_none()
                && c.flow.is_call
                && !c.flow.is_conditional
                && walk_context.as_ref().is_some_and(|context| {
                    context.halts(arch, &code_space, &c.flows, c.call_count)
                });
            if let Some(fall) = c.fall_through.filter(|_| halts) {
                let fall_mode = walk_context.as_ref().and_then(|context| context.carried(fall, mode));
                halted.push_back((fall, fall_mode));
            }
            if let Some(fall) = c.fall_through.filter(|_| !halts) {
                // Fall-through is not a reference; it is only a walk successor.
                let fall_mode = walk_context.as_ref()
                    .and_then(|context| context.successor(fall, context.carried(fall, mode), &commits));
                if interior.is_some() && c.flow.is_call {
                    after_call.insert(fall);
                }
                insn_queue.push_back((fall, fall_mode));
            }

            // (kuna) `switchtable`: a computed jump has no static successor, so
            // the descent stops dead at every switch dispatch and the case
            // bodies -- and every reference they form -- are invisible. Read the
            // table the jump indexes and take its entries up as successors of
            // THIS function: a case body is the dispatcher's own code. See
            // [`super::kuna_switchtable`].
            if c.flows.iter().all(|&t| Some(t) == skip) && c.flow.is_computed && c.flow.is_jump && !c.flow.is_call {
                if let Some(p) = pool.as_ref() {
                    let a32 = a32_tables.as_ref().map_or_else(kuna_switchtable::TableRead::default, |tables| {
                        let decoded = |at: u64| st.decoded.contains(&at);
                        tables.decoded_targets(translate, &code_space, exec, &decoded, vma, cap.ops(), len)
                    });
                    let branch = cap
                        .ops()
                        .iter()
                        .find(|o| o.opcode == OpCode::CPUI_BRANCHIND)
                        .and_then(|o| o.ins.first());
                    let (mut cases, mut stated) = (a32.cases, a32.stated);
                    if let (Some(gap), Some(branch)) = (a32.gap, branch) {
                        waiting.entry(gap).or_default().push((vma, mode, branch.clone()));
                    }
                    let unpredicated = c.flows.is_empty();
                    let mut unbounded = false;
                    for &(base, kind) in &drefs {
                        if unpredicated && kind == XrefKind::Data && stated.is_none() && a32.gap.is_none() {
                            let mut run = kuna_switchtable::targets(base, vma, p, exec, None, max_entries);
                            // A table the jump names in its operand (`jmp
                            // *T(,%rax,8)`) has the entries the range check
                            // above it states, read as one reached through a
                            // register is. A mask does not bound it: the `and`
                            // may end one case body falling into a loop's
                            // latch, which re-dispatches every case. With no
                            // check it runs to the first word that is not
                            // code, and (kuna `switchextent`) ends where the
                            // next table begins.
                            if !run.is_empty() {
                                let read = branch_cases(
                                    translate,
                                    &code_space,
                                    data_space.as_ref(),
                                    &st,
                                    vma,
                                    branch,
                                    p,
                                    exec,
                                    &reach,
                                    thumb_tables.as_ref(),
                                );
                                if read.table == Some(base) && read.stated.is_some() && !read.masked && !read.cases.is_empty() {
                                    run = read.cases;
                                } else if arch.switch_extent {
                                    let lo = extent_entries.range(..=vma).next_back().copied().unwrap_or(vma);
                                    let hi = extent_entries.range(vma + 1..).next().copied();
                                    let within = |to: u64| to >= lo && hi.is_none_or(|hi| to < hi);
                                    let end = kuna_switchtable::run_end(base, p, &run, next_table(vma, base), &named, within);
                                    run.truncate(end);
                                }
                            }
                            cases.extend(run);
                        }
                    }
                    // The base is on an instruction of its own and the entries
                    // are displacements on every x86-64 compiler, so ask what the
                    // branch register holds when the operand carried nothing.
                    if unpredicated && cases.is_empty() && stated.is_none() && a32.gap.is_none() {
                        let read = branch_cases(
                            translate,
                            &code_space,
                            data_space.as_ref(),
                            &st,
                            vma,
                            branch,
                            p,
                            exec,
                            &reach,
                            thumb_tables.as_ref(),
                        );
                        let dispatch = if toc.is_some() && read.cases.is_empty()
                            && excluded.is_some_and(|set| !set.contains(&vma))
                        {
                            toc.as_ref().and_then(|toc| {
                                // A user focus can seed a walk, but it is
                                // not evidence of an incoming ABI argument.
                                let site = kuna_ppc64switch::Dispatch::at(vma, p, toc, &toc_entries, arch.switch_stable_byte)?;
                                if toc.descriptors.range(site.first + 4..=site.jump).next().is_some() { return None; }
                                if !st.straight(&site) { return None; }
                                let file = view.object()?;
                                // A declared ELFv2 local entry must not bypass the load.
                                if !site.inferred && site.first < site.guard {
                                    let locals = toc_locals.get_or_init(|| kuna_ppc64switch::local_entries(file));
                                    if locals.range(site.first + 4..=site.jump).next().is_some() { return None; }
                                }
                                let image = toc_image.get_or_init(|| kuna_ppc64switch::Image::new(file)).as_ref()?;
                                let cases = site.cases(file, image, p, exec, max_entries, arch.switch_extent)?;
                                if site.inferred && !extent_entries.contains(&site.first) {
                                    if site.first != site.guard || !image.descriptor(file, toc, site.guard) { return None; }
                                    if !toc_called.contains_key(&site.guard) && !late.contains_key(&site.guard) {
                                        toc_waiting.insert(site.guard);
                                        return None;
                                    }
                                }
                                Some((site, cases))
                            })
                        } else { None };
                        if let Some((site, targets)) = dispatch {
                            cases = targets;
                            stated = Some(site.count);
                            toc_dispatches.push(site);
                        } else {
                            if let (Some(gap), Some(branch)) = (read.gap, branch) {
                                if read.cases.is_empty() && read.stated.is_none() {
                                    waiting.entry(gap).or_default().push((vma, mode, branch.clone()));
                                }
                            }
                            if let Some(branch) = branch.filter(|_| read.deferred || read.revalue) {
                                deferred.push_back((vma, mode, branch.clone(), read.revalue));
                            }
                            (cases, stated) = (read.cases, read.stated);
                            unbounded = read.unbounded;
                        }
                    }
                    // A dispatch that names no address rendered nothing above,
                    // and a row whose instruction column is blank does not say
                    // which jump reached the case body.
                    if !cases.is_empty() && text.is_empty() {
                        text = assembly(translate, vma, &code_space);
                    }
                    // (kuna `calltable`) A table whose distinct targets are other
                    // functions' entries (40% of a checked table, all of an
                    // unchecked one) dispatches tail calls, not cases of this
                    // function.
                    if unbounded && arch.analysis_calltable {
                        cases = kuna_calltable::call_table_run(cases, arm, |t| {
                            st.decoded.contains(&t) && !st.funcs.contains(&t)
                        });
                    }
                    let call_table = arch.analysis_calltable
                        && kuna_calltable::is_call_table(&cases, stated.is_none(), |t| st.funcs.contains(&t) && t != function);
                    if call_table {
                        for t in cases.iter().copied().collect::<BTreeSet<u64>>() {
                            st.file(vma, t, XrefKind::Call, &text);
                            if interior.is_some() {
                                callees.push(t);
                            } else if st.funcs.insert(t) {
                                func_queue.push_back(t);
                            }
                        }
                    } else if !unbounded {
                        st.take_switch(vma, function, &cases, stated, max_entries, &text);
                        picpool.cases(vma, &cases);
                        if toc.is_some() {
                            toc_joins.extend(&cases);
                            toc_rows.cases(vma, &cases);
                        }
                        if got_machine.is_some() {
                            gotbase.cases(vma, &cases);
                        }
                        insn_queue.extend(cases.iter().map(|&target| {
                            let target_mode = walk_context
                                .as_ref()
                                .and_then(|context| context.carried(target, mode));
                            (target, target_mode)
                        }));
                    }
                    let unread = !call_table && (unbounded || cases.is_empty());
                    if branch.is_some_and(|b| unread && kuna_switchtable::key_of(b, data_space.as_ref()).is_some()) {
                        st.unread.push(Unread::new(vma, mode, cap.ops()));
                    }
                }
            }
            // (kuna `calltable`) An indexed call through a table of function
            // pointers calls every entry of the table.
            if arch.analysis_calltable && c.flows.is_empty() && c.flow.is_computed && c.flow.is_call {
                let callind = cap.ops().iter().find(|o| o.opcode == OpCode::CPUI_CALLIND).and_then(|o| o.ins.first());
                if let (Some(p), Some(callind)) = (pool.as_ref(), callind) {
                    let mut read = kuna_switchtable::register_targets(
                        translate, &code_space, data_space.as_ref(), &|a| st.decoded.contains(&a), vma, callind, p, &exec, &reach,
                    );
                    if read.stated.is_none() && !read.cases.is_empty() {
                        call_sites.push((vma, callind.clone()));
                        read.cases.clear();
                    }
                    read.cases.retain(|&t| !(arm && t & 1 == 1));
                    if !read.cases.is_empty() && text.is_empty() {
                        text = assembly(translate, vma, &code_space);
                    }
                    for t in read.cases.into_iter().collect::<BTreeSet<u64>>() {
                        st.file(vma, t, XrefKind::Call, &text);
                        if interior.is_some() {
                            callees.push(t);
                        } else if st.funcs.insert(t) {
                            func_queue.push_back(t);
                        }
                    }
                }
            }

            for &(to, kind) in &drefs {
                st.file(vma, to, kind, &text);
            }
            for (secondary, to, kind) in spaced {
                st.file_in(vma, secondary, to, kind, &text);
            }
            // (kuna) `ppc64toc`: what the TOC pass reads of this instruction.
            if let Some(toc) = &toc {
                // A conditional return (`beqlr`) is a branch to its own end.
                let end = vma.wrapping_add(u64::from(len));
                let flow = kuna_ppc64toc::Flow {
                    end,
                    call: c.flow.is_call,
                    falls: c.fall_through.is_some() || c.branches().contains(&end),
                    branches: !c.branches().is_empty(),
                };
                // A fall-through may be decoded before the call.
                if flow.falls && toc_entries.contains(&end) {
                    toc_fallthroughs.insert(end);
                }
                toc_body.push(kuna_ppc64toc::summarize(toc, vma, flow, &c.flows, cap.ops()));
                toc_joins.extend(c.branches().iter().filter(|&&to| to != end));
            }
            // Both halves the deferred base-relative pass needs are pure
            // functions of this instruction's ops, so they are computed here
            // rather than by buffering (and cloning) the whole p-code.
            if let Some((ctx, base)) = &picbase {
                let fall_through = vma.wrapping_add(u64::from(len));
                let mut refs = kuna_picbase::refs_through_base(cap.ops(), base, ctx, &mapped, fall_through);
                // (kuna) `regoffset`: the instruction's own address kept for the processor.
                if refs.contains(&(vma, XrefKind::Data)) {
                    let site = super::kuna_regoffset::Site { vma, zeros: zero.as_slice(), displacements: false, records: records.as_slice() };
                    if super::kuna_regoffset::is_offset(cap.ops(), vma, &site) {
                        refs.retain(|&r| r != (vma, XrefKind::Data));
                    }
                }
                body.push(kuna_picbase::BaseCandidate {
                    vma,
                    writes_base: kuna_picbase::writes_base(cap.ops(), base),
                    refs,
                });
            }
        }

        if !st.bad_roots.contains(&entry) {
            for target in callees {
                st.funcs.insert(target);
                func_queue.push_back(target);
            }
        }
        for (from, to, text) in plt_stubs.iter_mut().flat_map(PltStubs::drain) {
            st.file(from, to, XrefKind::Data, &text);
        }
        let verdict = picpool.finish(&st.refused);
        for (vma, word, text) in held {
            if !verdict.displaced.contains(&vma) {
                st.file(vma, word, XrefKind::Data, &text);
            }
        }
        // Rendered here for the same reason as `picbase`'s rows below: few
        // instructions compose an address. An odd address whose even half is
        // code waits for the whole walk to say whether it is a Thumb pointer.
        for &(vma, to, kind) in &verdict.refs {
            let text = assembly(translate, vma, &code_space);
            if arm && to & 1 == 1 && in_range(&exec_set, to & !1) {
                st.thumb_refs.push((vma, to, kind, text));
            } else {
                st.file(vma, to, kind, &text);
            }
        }

        // (kuna) `ppc64toc`: the references this body forms through the TOC
        // pointer, held until the walk ends.
        if let Some(toc) = &toc {
            toc_body.sort_by_key(|i| i.vma);
            toc_joins.sort_unstable();
            toc_rows.body(toc, &toc_body, &toc_joins, &mapped);
        }

        // (kuna) `picbase`: the references this body forms THROUGH the base
        // register, filed only where the body cannot have changed it.
        if let Some((ctx, base)) = &picbase {
            body.sort_by_key(|c| c.vma);
            if let Some(scope) =
                kuna_picbase::scope(translate, &code_space, ctx, &mut pc_thunks, base, &body)
            {
                for cand in &body {
                    if cand.refs.is_empty() || !scope.admits(cand.vma) {
                        continue;
                    }
                    // Rendered here, not in the walk: an admitted instruction
                    // that forms a reference is rare, and rendering every
                    // buffered instruction up front was a second full SLEIGH
                    // parse of the whole program on any image with a PIC base
                    // (an i386 `__x86.get_pc_thunk` binary: 154,608 renders to
                    // file 151 references).
                    let text = assembly(translate, cand.vma, &code_space);
                    for &(to, kind) in &cand.refs {
                        st.file(cand.vma, to, kind, &text);
                    }
                }
            }
            let _ = ctx;
        }
    }
    // (kuna) `regcarry`: a carried reference holds only where nothing joined
    // the run that carried it, which the whole walk has to have been seen for.
    let mut carried_text: HashMap<u64, String> = HashMap::new();
    for (vma, to, kind) in st.carry.finish(&st.funcs) {
        let text = carried_text
            .entry(vma)
            .or_insert_with(|| assembly(translate, vma, &code_space))
            .clone();
        if arm && to & 1 == 1 && in_range(&exec_set, to & !1) {
            st.thumb_refs.push((vma, to, kind, text));
        } else {
            st.file(vma, to, kind, &text);
        }
    }
    if let Some(m) = &got_machine {
        for (vma, to, kind) in gotbase.finish(m, &st.funcs) {
            st.file(vma, to, kind, &assembly(translate, vma, &code_space));
        }
    }
    let mut superseded: HashSet<(u64, u64)> = st.carry.superseded(&st.funcs).into_iter().collect();
    // (kuna) `ppc64toc`: rendered here, since few instructions form a row.
    if let Some((toc, file)) = toc.as_ref().zip(view.object()) {
        let rows = toc_rows.finish(toc, &st.funcs, file);
        let rejected: HashSet<u64> = toc_dispatches.iter()
            .filter(|site| !st.straight(site) || rows.binary_search(&site.source).is_err()
                || (site.inferred && toc_fallthroughs.contains(&site.first))
                || (site.inferred && !extent_entries.contains(&site.first) && !toc_called.contains_key(&site.first)))
            .map(|site| site.jump)
            .collect();
        if !rejected.is_empty() { return Err(TocRetry::Rejected(rejected)); }
        // A helper reached from the default arm may call a guard we
        // already walked. Replay once with calls seen independently of
        // those cases. As above, the final walk must still see each call.
        if late.is_empty() && !toc_waiting.is_empty() {
            toc_called.retain(|entry, _| toc_waiting.contains(entry));
            if !toc_called.is_empty() { return Err(TocRetry::Called(toc_called)); }
        }
        // The same proof as a TOC switch needs stable code and a single
        // path into the second instruction. PIC already omits these offsets.
        if let Some(pool) = pool.as_ref().filter(|_| !displacements && !toc_decode_gap) {
            let unbranched = |at| matches!(st.entries.at(at), kuna_switchflow::Entry::Unentered);
            // A focus alone cannot establish the incoming value of r12.
            let global_entry = |at| extent_entries.contains(&at) && unbranched(at) && !toc_fallthroughs.contains(&at);
            for (half, lo) in toc_rows.entry_offsets(toc, file, pool, &mapped, global_entry) {
                if st.funcs.contains(&half) || file.entry() == half || !unbranched(half) {
                    continue;
                }
                // A query in an unflagged section skips the other functions
                // there, including any branches they make into the pair.
                if !in_range(&exec_set, half) || !in_range(&exec_set, half - 4) { continue; }
                if toc_image.get_or_init(|| kuna_ppc64switch::Image::new(file)).is_none() {
                    break;
                }
                superseded.insert((half, lo));
            }
        }
        for (vma, to, kind) in rows {
            st.file(vma, to, kind, &assembly(translate, vma, &code_space));
        }
    }
    st.unfile_data(&superseded);
    // (kuna) `regoffset`: MIPS rows beside a register that holds no page of the GOT.
    if let Some(pages) = pages.filter(|_| !beside.is_empty()) {
        let flow = |r: &&Xref| matches!(r.kind, XrefKind::Jump | XrefKind::Call);
        let flows: Vec<(u64, u64)> = st.refs.iter().filter(flow).map(|r| (r.from, r.to)).collect();
        let walk = super::kuna_mipspage::Walk { decoded: &st.decoded, funcs: &st.funcs, exec: &exec_set, flows: &flows };
        let displaced = pages.displaced(&beside, &walk);
        st.unfile_data(&displaced);
    }
    // A focus address that did not decode is not a function: recording it as one
    // would answer `sub_<addr>` for a byte in the middle of a string.
    for f in focused {
        if !st.decoded.contains(&f) {
            st.funcs.remove(&f);
        }
    }
    // (kuna) `picpool`: a Thumb pointer is its entry with bit 0 set. See
    // [`thumb_target`].
    let thumb_refs = std::mem::take(&mut st.thumb_refs);
    if !thumb_refs.is_empty() {
        let markers = view.object().map(mapping_markers).unwrap_or_default();
        for (vma, to, kind, text) in thumb_refs {
            let to = thumb_target(to, &st, &markers);
            st.file(vma, to, kind, &text);
        }
    }

    for (from, to, entry, mode) in std::mem::take(&mut st.skips) {
        if to != entry && st.funcs.contains(&to) {
            let _selection = walk_context
                .as_ref()
                .and_then(|c| c.select(arch, &code_space, from, mode));
            let text = assembly(translate, from, &code_space);
            st.file(from, to, XrefKind::Jump, &text);
        }
    }

    // The forwarding relation, over the entries the walk actually decoded. It
    // re-decodes at most `MAX_VENEER_INSNS` instructions per entry (a veneer is
    // one or two), which is a rounding error beside the walk itself, and keeps
    // the detection readable instead of threading a per-entry prefix through the
    // BFS above.
    let mut veneers: BTreeMap<u64, Veneer> = BTreeMap::new();
    if !mapped.is_empty() {
        for &entry in &st.funcs {
            if !st.decoded.contains(&entry) {
                continue;
            }
            if let Some(v) =
                veneer_at(translate, &code_space, entry, data_space.as_ref(), &mapped)
            {
                veneers.insert(entry, v);
            }
        }
    }

    let mut index = st.finish(veneers, preserve_bodies);
    for (thumb, stub) in view.object().map(crate::loader::elf_plt::arm_thumb_entries).unwrap_or_default() {
        index.stub_peers.insert(thumb, stub);
        index.stub_peers.insert(stub, thumb);
    }
    for stub in view.object().map(crate::loader::elf_plt::defined::stubs).unwrap_or_default() {
        index.export_plt.entry(stub.definition).or_default().push(stub);
    }
    if !measure {
        index.flow = None;
    }
    index.stopped = stopped;
    index.stopped_direct_calls = stopped_direct_calls;
    if arm && sections_are_runtime {
        index.thumb_code = exec_set;
    }
    called_spans.sort_unstable();
    for span in called_spans {
        match index.called_spans.last_mut() {
            Some(last) if last.1 == span.0 && last.2 == span.2 => last.1 = span.1,
            _ => index.called_spans.push(span),
        }
    }
    Ok(index)
}

/// Ghidra's `MINIMUM_FUNCTION_COUNT`, mirrored here so the partition is not even
/// assembled for a program the gap-walk would decline to fingerprint.
const AIF_MIN_FUNCTIONS: usize = 20;

/// The functions the speculative gap-walk (`aif`) finds in what THIS walk left
/// undecoded.
///
/// A function reached only through a function-pointer table has no direct CALL
/// edge, so a recursive descent structurally cannot reach it and every reference
/// it makes is missing from the answer — on a stripped i386 PE, 61 of the 174
/// callers of one function. That recall is what the analysis-tier Listing was
/// buying a reference query, and it is the only thing it was buying one: the
/// Listing's own walk duplicates this one over the same bytes. Assembling the
/// partition from the decode already done keeps the recall and drops the
/// duplicate decode.
///
/// The gap-walk fingerprints each candidate against the prologues of the already
/// -discovered functions, so only the two leading instructions of each are
/// rendered here.
#[allow(clippy::too_many_arguments)]
fn gap_entries(
    arch: &Architecture,
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    partition: &[(u64, u32)],
    funcs: &BTreeSet<u64>,
    coverage: &super::ExecutableCoverage,
    contexts: Option<&super::kuna_fingerprintcontext::FingerprintContexts>,
    frame: Option<&super::Listing>,
    bracket: Option<&crate::aif::kuna_aifbracket::BracketEvidence>,
    named: BTreeSet<u64>,
) -> Vec<u64> {
    if funcs.len() < AIF_MIN_FUNCTIONS || partition.is_empty() {
        return Vec::new();
    }
    let mut listing = partition_listing(partition, funcs, coverage);
    // (kuna `aiflinear`) The words decoded code reads or forms as a value are
    // data, a switch's table among them: the linear decode stops at one.
    listing.set_named_data(named);
    let _probe = crate::aif::arm_gap_probe_scope(translate);
    render_fingerprints(&mut listing, funcs, arch, translate, code_space, partition, contexts);
    let poolslide = (arch.analysis_aifpoolslide && crate::loadimage_object::is_arm32_language(&arch.archid))
        .then_some(arch);
    if let Some(prior) = frame {
        crate::aif::run_aif_after_frames(
            &listing, prior, translate, Rc::clone(code_space),
            arch.analysis_aif.strict(), arch.analysis_aif.corroborate(), bracket,
            poolslide, None, None,
        )
    } else {
        crate::aif::run_aif(
            &listing, translate, Rc::clone(code_space), listing.exec_ranges(),
            arch.analysis_aif.strict(), arch.analysis_aif.corroborate(), bracket,
            poolslide,
        )
    }
}

/// Reuse recorded successors and calls to assess independent frame support.
fn render_frame_flow(listing: &mut super::Listing, state: &State) {
    if let Some(flow) = &state.flow {
        for &(at, len, falls) in &flow.insns {
            if falls {
                listing.insns.get_mut(&at).unwrap().fall_through = Some(at.wrapping_add(u64::from(len)));
            }
        }
        for &(from, to) in &flow.jumps {
            listing.insns.get_mut(&from).unwrap().flows.push(to);
        }
    }
    for call in state.refs.iter().filter(|r| r.kind == XrefKind::Call) {
        let insn = listing.insns.get_mut(&call.from).unwrap();
        insn.flow.is_call = true;
        insn.flows.insert(insn.call_count as usize, call.to);
        insn.call_count += 1;
    }
}

fn render_fingerprints(
    listing: &mut super::Listing,
    funcs: &BTreeSet<u64>,
    arch: &Architecture,
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    partition: &[(u64, u32)],
    contexts: Option<&super::kuna_fingerprintcontext::FingerprintContexts>,
) {
    if let Some(contexts) = contexts {
        contexts.render(listing, partition, arch, translate, code_space);
        return;
    }
    for &entry in funcs {
        let mut vma = entry;
        for _ in 0..2 {
            let Some(len) = listing.insns.get(&vma).map(|insn| insn.len) else {
                break;
            };
            let text = assembly(translate, vma, code_space);
            let mnemonic = listing
                .insns
                .intern_mnemonic(text.split_whitespace().next().unwrap_or_default());
            listing.insns.get_mut(&vma).unwrap().mnemonic = mnemonic;
            vma = vma.wrapping_add(u64::from(len));
        }
    }
}

fn partition_covers(partition: &BTreeMap<u64, u32>, vma: u64) -> bool {
    partition.range(..=vma).next_back()
        .is_some_and(|(&start, &len)| vma - start < u64::from(len))
}

fn partition_listing(
    partition: &[(u64, u32)],
    funcs: &BTreeSet<u64>,
    coverage: &super::ExecutableCoverage,
) -> super::Listing {
    let mut insns = super::kuna_insnstore::InstructionStore::default();
    for &(addr, len) in partition {
        insns.insert(
            addr,
            super::Insn {
                addr,
                len,
                call_count: 0,
                fall_through: None,
                flow: super::FlowType::default(),
                flows: Vec::new(),
                mnemonic: String::new().into(),
                operands: String::new(),
                pcode: None,
            },
        );
    }
    super::Listing::from_partition_store(
        insns,
        funcs
            .iter()
            .map(|&entry| {
                (
                    entry,
                    super::DiscoveredFunction {
                        entry,
                        name: None,
                        from_symbol: false,
                        has_no_return: false,
                        call_fixup: None,
                    },
                )
            })
            .collect(),
        coverage.clone(),
    )
}

/// A forwarding veneer: the fixed pointer slot it jumps through, and the VMA one
/// past its own last instruction. The extent is what lets the unified answer
/// exclude the veneer's own forwarding jump without excluding the unrelated code
/// that happens to sit after it in memory.
#[derive(Debug, Clone, Copy)]
struct Veneer {
    slot: u64,
    end: u64,
}

/// How many instructions a forwarding veneer may take to reach its indirect
/// jump. One covers the MinGW `FF 25` import thunk and the legacy ELF `.plt`
/// entry, which lead with the jump; two covers a CET `.plt.sec` entry
/// (`endbr64; jmp *GOT(%rip)`) and a PLT0 resolver stub. Deliberately no more
/// than that: measured over every veneer in the fixture corpus, nothing needs a
/// third instruction, and each one of slack widens the relation from "this
/// function IS the jump" to "this function ends in one", which would fold a
/// tail-calling wrapper into the callable it forwards to.
const MAX_VENEER_INSNS: usize = 2;

/// The forwarding veneer entered at `entry`, or `None` when `entry` is not one.
///
/// A veneer is a function whose control leaves through a single indirect jump to
/// whatever a **decode-time constant** address holds: `jmp qword ptr
/// [__imp_VirtualProtect]` in a PE, `jmp *malloc@GOT(%rip)` in an ELF PLT. The
/// constant-address requirement is what separates a veneer from a jump table —
/// `jmp [rax*8 + table]` computes its address and lifts to a `LOAD` through a
/// temporary, never to a `BRANCHIND` on a `ram` varnode — and it is why the
/// relation can be read straight out of the p-code with no format knowledge.
///
/// The scan follows fall-through from `entry` and refuses at the first static
/// branch, call or return, so only a straight run into the indirect jump counts.
fn veneer_at(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    entry: u64,
    data_space: Option<&Rc<AddrSpace>>,
    mapped: &[(u64, u64)],
) -> Option<Veneer> {
    let mut vma = entry;
    let mut cap = FullCapture::default();
    for _ in 0..MAX_VENEER_INSNS {
        let len = decode(translate, vma, code_space, &mut cap)?;
        let raw: Vec<RawOp> = cap
            .ops()
            .iter()
            .map(|op| RawOp { opcode: op.opcode, in0: op.ins.first().cloned() })
            .collect();
        let c = classify(&raw, vma, len);
        if !c.flows.is_empty() || c.flow.is_call || c.flow.kind == FlowKind::Return {
            return None;
        }
        if let Some(op) = cap.ops().iter().find(|o| o.opcode == OpCode::CPUI_BRANCHIND) {
            let vn = op.ins.first()?;
            let in_data = matches!((&vn.space, data_space), (Some(s), Some(d)) if Rc::ptr_eq(s, d));
            let end = vma.wrapping_add(u64::from(len));
            return (in_data && in_range(mapped, vn.offset))
                .then_some(Veneer { slot: vn.offset, end });
        }
        vma = c.fall_through?;
    }
    None
}

/// A gap-walk start strictly inside a sized function symbol, walked as that
/// symbol's own code: its instructions belong to `owner`, the walk decodes none
/// at or past `end`, and it decodes in `mode` (the mapping symbol's at or below
/// it inside the symbol, else the symbol's own).
#[derive(Clone, Copy)]
struct Interior {
    owner: u64,
    end: u64,
    mode: Option<u32>,
}

/// An instruction an [`Interior`] walk from `root` decoded.
#[derive(Clone, Copy)]
struct InteriorInsn {
    owner: u64,
    root: u64,
}

/// The ARM (`$a`, `$t`, `$d`) and AArch64 (`$x`, `$d`) mapping symbols, sorted.
pub(super) fn code_markers(file: &object::File) -> Vec<(u64, u8)> {
    let mut out: Vec<(u64, u8)> = file
        .symbols()
        .filter_map(|sym| {
            let kind = match sym.name_bytes().ok()? {
                [b'$', kind @ (b'a' | b't' | b'd' | b'x')] | [b'$', kind @ (b'a' | b't' | b'd' | b'x'), b'.', ..] => *kind,
                _ => return None,
            };
            Some((sym.address(), kind))
        })
        .collect();
    out.sort_unstable();
    out
}

/// Does `[vma, vma + len)` reach bytes a `$d` mapping symbol in `markers` marks?
fn under_data(markers: &[(u64, u8)], vma: u64, len: u64) -> bool {
    let below = markers.partition_point(|&(at, _)| at <= vma);
    below.checked_sub(1).is_some_and(|i| markers[i].1 == b'd')
        || markers[below..].iter().take_while(|&&(at, _)| at < vma.saturating_add(len)).any(|&(_, kind)| kind == b'd')
}

/// The accumulating state of [`build`].
struct State {
    /// Every row filed, in filing order; sorted and deduplicated once, in
    /// [`State::finish`].
    refs: Vec<Xref>,
    /// The instruction texts the rows share.
    texts: HashSet<Arc<str>>,
    /// Membership only (the `VisitStat` dedup), so it is hashed rather than
    /// ordered: it is probed once per successor edge over the whole program.
    decoded: HashSet<u64>,
    /// Every instruction decoded with its `Translate::one_instruction` byte
    /// span, in decode order. Prefix reuse or interior-data withdrawal drops
    /// withdrawn entries via [`State::withdraw`]; [`State::finish`] sorts by
    /// address and keeps the last decode if any address was recorded twice.
    lengths: Vec<(u64, u32)>,
    /// True if [`State::record_decoded`] recorded an address already in
    /// [`State::decoded`] without an intervening [`State::withdraw`].
    has_dup_lengths: bool,
    funcs: BTreeSet<u64>,
    /// VMAs of the decoded `CALLIND` instructions; kept, and folded onto their
    /// containing function, in [`State::finish`].
    indirect_call_sites: BTreeSet<u64>,
    flow: Option<FlowGraph>,
    switches: Vec<SwitchTable>,
    /// (kuna) `picpool`: instructions a recovered frame's walk refused to enter.
    /// The frame's own edges into one are in no other body's record, so a body
    /// that decodes it later cannot trust what it carries there.
    refused: HashSet<u64>,
    /// (kuna) `regcarry`: the register constants in flight and the references
    /// they wait to file.
    carry: kuna_regcarry::Tracker,
    /// Condition skips `(from, to, entry, mode)` held until the walk ends: one
    /// files a `Jump` only when `to` is then another function's entry, and only
    /// then is `from` rendered, in the `mode` the walk decoded it in.
    skips: Vec<(u64, u64, u64, Option<u32>)>,
    /// (kuna `picpool`) Odd composed addresses `(from, to, kind, text)` held
    /// until the walk ends, when [`thumb_target`] can say which are Thumb
    /// pointers. Held here so a restarted or partly discarded walk drops them.
    thumb_refs: Vec<(u64, u64, XrefKind, String)>,
    /// (kuna `switchflow`) The decoded branches and switch cases into each
    /// address, for the table reads that step back across a block boundary.
    entries: kuna_switchflow::Entries,
    /// (kuna `unreadtable`) The computed jumps no read resolved when decoded;
    /// [`State::finish`] keeps the ones no later read did.
    unread: Vec<Unread>,
    /// Each instruction an [`Interior`] walk decoded.
    interior: HashMap<u64, InteriorInsn>,
    /// The interior walks that reached bytes under `$d` other than past a call.
    bad_roots: HashSet<u64>,
    /// The addresses `Read` rows load from, kept only for a carrying ARM walk:
    /// the pool words it steps over after a call that never returns.
    reads: Option<HashSet<u64>>,
}

/// (kuna `unreadtable`) A decoded computed jump on a register that no read
/// resolved to a table: its address, decode mode and p-code, each varnode
/// held as (space index, offset, size) so the index stays shareable across
/// threads.
pub(super) struct Unread {
    pub(super) at: u64,
    pub(super) mode: Option<u32>,
    ops: Vec<(OpCode, Option<Slot>, Vec<Slot>)>,
}

type Slot = (i32, u64, u32);

impl Unread {
    fn new(at: u64, mode: Option<u32>, ops: &[FullOp]) -> Self {
        let slot = |vn: &VarnodeData| (vn.space.as_ref().map_or(-1, |s| s.get_index()), vn.offset, vn.size);
        let ops = ops.iter().map(|op| (op.opcode, op.out.as_ref().map(slot), op.ins.iter().map(slot).collect())).collect();
        Unread { at, mode, ops }
    }

    /// The p-code again, its spaces looked up in `arch`.
    pub(super) fn ops(&self, arch: &Architecture) -> Vec<FullOp> {
        let manage = arch.manage();
        let vn = |&(space, offset, size): &Slot| VarnodeData {
            space: (space >= 0).then(|| manage.get_space(space).cloned()).flatten(),
            offset,
            size,
        };
        self.ops
            .iter()
            .map(|(opcode, out, ins)| FullOp { opcode: *opcode, out: out.as_ref().map(vn), ins: ins.iter().map(vn).collect() })
            .collect()
    }
}

impl State {
    fn straight(&self, site: &kuna_ppc64switch::Dispatch) -> bool {
        // A local-entry call may supply an ABI argument at the compare.
        // It must never bypass a load that established the selector width.
        (site.first..=site.jump).step_by(4).all(|at| {
            self.decoded.contains(&at)
                && (at == site.first || (site.inferred && at == site.guard) || !self.funcs.contains(&at))
                && ((at == site.first && !site.inferred)
                    || matches!(self.entries.at(at), kuna_switchflow::Entry::Unentered))
        })
    }

    fn new(seeds: &BTreeSet<u64>, keep_flow: bool) -> Self {
        Self {
            refs: Vec::new(),
            texts: HashSet::new(),
            decoded: HashSet::new(),
            lengths: Vec::new(),
            has_dup_lengths: false,
            funcs: seeds.clone(),
            indirect_call_sites: BTreeSet::new(),
            flow: keep_flow.then(|| FlowGraph {
                seeds: seeds.iter().copied().collect(),
                ..FlowGraph::default()
            }),
            switches: Vec::new(),
            refused: HashSet::new(),
            carry: kuna_regcarry::Tracker::default(),
            skips: Vec::new(),
            thumb_refs: Vec::new(),
            entries: kuna_switchflow::Entries::default(),
            unread: Vec::new(),
            interior: HashMap::new(),
            bad_roots: HashSet::new(),
            reads: None,
        }
    }

    /// Note that the walk decoded the instruction at `vma` with byte span `len`.
    fn record_decoded(&mut self, vma: u64, len: u32) {
        debug_assert!(len > 0);
        if !self.decoded.insert(vma) {
            self.has_dup_lengths = true;
        }
        self.lengths.push((vma, len));
    }

    /// (kuna) `switchtable`: record the computed jump at `vma` in `function` as a
    /// switch over `cases` (stating `stated` of them) and file a `Jump` to each
    /// case body.
    fn take_switch(
        &mut self,
        vma: u64,
        function: u64,
        cases: &[u64],
        stated: Option<usize>,
        max_entries: usize,
        text: &str,
    ) {
        let over = stated.is_some_and(|n| n > max_entries);
        if !cases.is_empty() || over {
            self.switches.push(SwitchTable {
                dispatch: vma,
                function,
                cases: stated,
                read: cases.len(),
                truncated: over || (stated.is_none() && cases.len() >= max_entries),
            });
        }
        if let Some(flow) = self.flow.as_mut() {
            flow.jumps.extend(cases.iter().map(|&to| (vma, to)));
        }
        for &target in cases {
            self.entries.record(target, vma);
            self.carry.enter(target);
            self.file(vma, target, XrefKind::Jump, text);
        }
    }

    fn file(&mut self, from: u64, to: u64, kind: XrefKind, instruction: &str) {
        self.file_in(from, None, to, kind, instruction);
    }

    fn file_in(&mut self, from: u64, secondary: Option<i32>, to: u64, kind: XrefKind, instruction: &str) {
        if secondary.is_none() && kind == XrefKind::Read {
            if let Some(reads) = &mut self.reads {
                reads.insert(to);
            }
        }
        let instruction = match self.texts.get(instruction) {
            Some(text) => Arc::clone(text),
            None => {
                let text: Arc<str> = instruction.into();
                self.texts.insert(Arc::clone(&text));
                text
            }
        };
        self.refs.push(Xref { from, to, secondary, kind, instruction });
    }

    /// Withdraw every `Data` row whose `(from, to)` is in `pairs`, in one pass.
    fn unfile_data(&mut self, pairs: &HashSet<(u64, u64)>) {
        if !pairs.is_empty() {
            self.refs.retain(|r| r.kind != XrefKind::Data || !pairs.contains(&(r.from, r.to)));
        }
    }

    /// Forget the instructions in `removed`: what they decoded, the rows they
    /// filed and what the walk keeps about them.
    pub(super) fn withdraw(&mut self, removed: &HashSet<u64>) {
        if removed.is_empty() {
            return;
        }
        self.decoded.retain(|at| !removed.contains(at));
        self.lengths.retain(|(at, _)| !removed.contains(at));
        self.refs.retain(|r| !removed.contains(&r.from));
        self.indirect_call_sites.retain(|at| !removed.contains(at));
        self.carry.discard(removed);
        self.skips.retain(|(from, _, _, _)| !removed.contains(from));
        self.thumb_refs.retain(|(from, _, _, _)| !removed.contains(from));
        self.switches.retain(|table| !removed.contains(&table.dispatch));
        self.interior.retain(|at, _| !removed.contains(at));
        if let Some(flow) = &mut self.flow {
            flow.insns.retain(|(at, _, _)| !removed.contains(at));
            flow.jumps.retain(|(at, _)| !removed.contains(at));
        }
    }

    /// Withdraw everything an interior walk that reached bytes under `$d` other
    /// than past a call decoded: that walk was decoding data.
    fn withdraw_interior_data(&mut self) {
        let bad = std::mem::take(&mut self.bad_roots);
        let removed: HashSet<u64> = self.interior.iter()
            .filter(|&(_, insn)| bad.contains(&insn.root))
            .map(|(&at, _)| at)
            .collect();
        if !removed.is_empty() {
            self.withdraw(&removed);
        }
    }

    /// Use the same owners for incoming rows, outgoing buckets and computed calls.
    fn finish(mut self, veneers: BTreeMap<u64, Veneer>, preserve_bodies: bool) -> XrefIndex {
        self.withdraw_interior_data();
        if let Some(flow) = self.flow.as_mut() {
            flow.seeds.sort_unstable();
            flow.seeds.dedup();
            flow.insns.sort_unstable_by_key(|&(vma, _, _)| vma);
            flow.jumps.sort_unstable();
        }
        let mut body_owners = self.flow.as_ref().filter(|_| preserve_bodies)
            .map(|flow| flow.body_owners(&self.funcs));
        // An interior instruction no entry reaches is its symbol's.
        let interior = std::mem::take(&mut self.interior);
        let interior = match body_owners.as_mut() {
            Some(owners) => {
                for (vma, insn) in interior {
                    owners.entry(vma).or_insert(insn.owner);
                }
                HashMap::new()
            }
            None => interior.into_iter().map(|(vma, insn)| (vma, insn.owner)).collect(),
        };
        let owner = |vma| body_owners.as_ref().map_or_else(
            || interior.get(&vma).copied().or_else(|| self.funcs.range(..=vma).next_back().copied()),
            |owners| owners.get(&vma).copied(),
        );
        let mut refs = std::mem::take(&mut self.refs);
        refs.sort_by_key(|r| (r.secondary, r.to, r.from, r.kind));
        refs.dedup_by_key(|r| (r.secondary, r.to, r.from, r.kind));
        refs.shrink_to_fit();
        let mut by_source: Vec<usize> = (0..refs.len()).collect();
        by_source.sort_unstable_by_key(|&i| (refs[i].from, refs[i].to, refs[i].kind));
        let mut by_source_function: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
        for run in by_source.chunk_by(|&a, &b| refs[a].from == refs[b].from) {
            if let Some(entry) = owner(refs[run[0]].from) {
                by_source_function.entry(entry).or_default().extend_from_slice(run);
            }
        }
        for rows in by_source_function.values_mut() {
            rows.sort_unstable();
        }
        self.indirect_call_sites.retain(|vma| self.decoded.contains(vma));
        let indirect_callers: BTreeSet<u64> = self
            .indirect_call_sites
            .iter()
            .filter_map(|from| owner(*from))
            .collect();
        let indirect_call_sites: Vec<u64> = self.indirect_call_sites.into_iter().collect();
        let insns = self.decoded.len();
        let mut lengths = self.lengths;
        if !self.has_dup_lengths && lengths.len() == insns {
            lengths.sort_unstable_by_key(|&(vma, _)| vma);
        } else {
            lengths.retain(|(vma, _)| self.decoded.contains(vma));
            // Stable, so the last decode of an address stays last among its equals.
            lengths.sort_by_key(|&(vma, _)| vma);
            lengths.dedup_by(|later, kept| {
                let same = later.0 == kept.0;
                if same {
                    *kept = *later;
                }
                same
            });
        }
        lengths.shrink_to_fit();
        debug_assert_eq!(lengths.len(), insns);
        debug_assert!(lengths.iter().all(|(vma, _)| self.decoded.contains(vma)));
        debug_assert!(lengths.windows(2).all(|w| w[0].0 < w[1].0));
        let mut veneers_of_slot: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for (&entry, v) in &veneers {
            veneers_of_slot.entry(v.slot).or_default().push(entry);
        }
        let read: BTreeSet<u64> = self.switches.iter().map(|s| s.dispatch).collect();
        let called: BTreeSet<u64> = self.unread.iter().map(|u| u.at).collect();
        let called: BTreeSet<u64> =
            refs.iter().filter(|r| r.kind == XrefKind::Call && called.contains(&r.from)).map(|r| r.from).collect();
        let mut unread = std::mem::take(&mut self.unread);
        unread.retain(|u| !read.contains(&u.at) && !called.contains(&u.at) && self.decoded.contains(&u.at));
        unread.sort_by_key(|u| u.at);
        unread.dedup_by_key(|u| u.at);
        XrefIndex {
            refs,
            by_source,
            by_source_function,
            scoped_callers: BTreeMap::new(),
            decoded: self.decoded,
            lengths,
            funcs: self.funcs,
            body_owners,
            interior,
            indirect_callers,
            indirect_call_sites,
            veneers,
            export_plt: BTreeMap::new(),
            veneers_of_slot,
            stub_peers: BTreeMap::new(),
            insns,
            flow: self.flow,
            switches: self.switches,
            unread,
            stopped: BTreeSet::new(),
            stopped_direct_calls: BTreeMap::new(),
            called_spans: Vec::new(),
            thumb_code: Vec::new(),
        }
    }
}

/// (kuna) `picpool`: the address an odd value `v` whose even half is in an
/// executable section names. It is a Thumb pointer, filed at `v & !1`, when the
/// walk decoded code or knows a function there, or when the nearest ARM mapping
/// symbol at or below it is `$t`; a `$d` or `$a` there makes it a datum at an
/// odd address (a string in a `.rodata` linked into `.text`), filed as it is.
/// An image with no mapping symbols says nothing, and the Thumb pointer, by far
/// the commoner of the two, is assumed.
fn thumb_target(v: u64, st: &State, markers: &[(u64, u8)]) -> u64 {
    let entry = v & !1;
    if st.decoded.contains(&entry) || st.funcs.contains(&entry) {
        return entry;
    }
    let at = markers.partition_point(|&(a, _)| a <= entry);
    match at.checked_sub(1).map(|i| markers[i].1) {
        Some(b'd' | b'a') => v,
        _ => entry,
    }
}

/// (kuna) `picpool`: the ARM mapping symbols (`$a`, `$t`, `$d`), by address.
fn mapping_markers(file: &object::File) -> Vec<(u64, u8)> {
    let mut out: Vec<(u64, u8)> = file
        .symbols()
        .filter_map(|sym| Some((sym.address(), mapping_kind(sym.name().ok()?)?)))
        .collect();
    out.sort_unstable();
    out
}

/// The kind byte of an ARM mapping symbol name (`$a`, `$t`, `$d`, or one of
/// them followed by `.` and anything), read by byte so no other name can split
/// a character.
fn mapping_kind(name: &str) -> Option<u8> {
    match name.as_bytes() {
        [b'$', kind @ (b'a' | b't' | b'd')] | [b'$', kind @ (b'a' | b't' | b'd'), b'.', ..] => Some(*kind),
        _ => None,
    }
}

fn empty() -> XrefIndex {
    XrefIndex {
        refs: Vec::new(),
        by_source: Vec::new(),
        by_source_function: BTreeMap::new(),
        scoped_callers: BTreeMap::new(),
        decoded: HashSet::new(),
        lengths: Vec::new(),
        funcs: BTreeSet::new(),
        body_owners: None,
        interior: HashMap::new(),
        indirect_callers: BTreeSet::new(),
        indirect_call_sites: Vec::new(),
        veneers: BTreeMap::new(),
        export_plt: BTreeMap::new(),
        veneers_of_slot: BTreeMap::new(),
        stub_peers: BTreeMap::new(),
        insns: 0,
        flow: None,
        switches: Vec::new(),
        unread: Vec::new(),
        stopped: BTreeSet::new(),
        stopped_direct_calls: BTreeMap::new(),
        called_spans: Vec::new(),
        thumb_code: Vec::new(),
    }
}

/// (kuna) `switchtable`: the case bodies of the computed jump at `vma` that
/// branches on `branch`, read through its register chain or as a Thumb
/// `tbb`/`tbh` table.
#[allow(clippy::too_many_arguments)]
fn branch_cases(
    translate: &dyn Translate,
    code_space: &Rc<AddrSpace>,
    data_space: Option<&Rc<AddrSpace>>,
    st: &State,
    vma: u64,
    branch: Option<&VarnodeData>,
    pool: &PoolImage,
    exec: &[(u64, u64)],
    reach: &kuna_switchtable::Reach,
    thumb_tables: Option<&super::kuna_thumbswitch::HalfwordTables<'_>>,
) -> kuna_switchtable::TableRead {
    let decoded = |at: u64| st.decoded.contains(&at);
    let entered = |at: u64| {
        if st.funcs.contains(&at) { kuna_switchflow::Entry::Several } else { st.entries.at(at) }
    };
    let reach = kuna_switchtable::Reach { entered: Some(&entered), ..*reach };
    let mut read = match branch {
        Some(branch) => kuna_switchtable::register_targets(
            translate, code_space, data_space, &decoded, vma, branch, pool, exec, &reach,
        ),
        None => kuna_switchtable::TableRead::default(),
    };
    // (kuna) `thumbswitch`: a Thumb `tbb`/`tbh` reads offsets, not addresses.
    // See [`super::kuna_thumbswitch`].
    if read.cases.is_empty() && read.stated.is_none() {
        if let Some(tables) = thumb_tables {
            (read.cases, read.stated) = tables.targets(translate, code_space, exec, &decoded, vma);
        }
    }
    read
}

/// A memory the processor addresses: no register file, overlay or container
/// for what is not in memory.
fn is_processor_memory(space: &AddrSpace) -> bool {
    space.get_type() == spacetype::IPTR_PROCESSOR
        && space.get_delay() != 0
        && !space.is_other_space()
        && !space.is_overlay()
}

/// Storage offsets are bytes; a constant LOAD/STORE pointer counts target words.
fn mapped_operands(
    arch: &Architecture,
    ops: &[FullOp],
    code: &Rc<AddrSpace>,
    split: bool,
    mapped: &[(u64, u64)],
    out: &mut Vec<(Option<i32>, u64, XrefKind)>,
) {
    let mut record = |space: &Rc<AddrSpace>, offset, kind, direct_size: Option<u32>| {
        if !is_processor_memory(space) {
            return;
        }
        // Some processors place the register file in memory. A register
        // operand is not an explicit load/store through that memory.
        if direct_size.is_some_and(|size| !arch.translate().get_register_name(space, offset, size as i32).is_empty()) {
            return;
        }
        if Rc::ptr_eq(space, code) {
            if split && in_range(mapped, offset) {
                out.push((None, offset, kind));
            }
        } else {
            // The operand names the memory, whether or not the image holds it.
            out.push((Some(space.get_index()), offset, kind));
        }
    };
    for op in ops {
        if let Some(v) = &op.out {
            if let Some(space) = &v.space {
                record(space, v.offset, XrefKind::Write, Some(v.size));
            }
        }
        let indirect = matches!(op.opcode, OpCode::CPUI_LOAD | OpCode::CPUI_STORE);
        for (i, v) in op.ins.iter().enumerate() {
            if i == 0 && matches!(op.opcode, OpCode::CPUI_BRANCH | OpCode::CPUI_CBRANCH | OpCode::CPUI_CALL) {
                continue;
            }
            let Some(space) = &v.space else { continue };
            if indirect && i == 1 && space.get_type() == spacetype::IPTR_CONSTANT {
                let Ok(id) = i32::try_from(op.ins[0].offset) else { continue };
                let Some(target) = arch.manage().get_space(id) else { continue };
                let Some(offset) = v.offset.checked_mul(u64::from(target.get_word_size())) else { continue };
                let kind = if op.opcode == OpCode::CPUI_LOAD { XrefKind::Read } else { XrefKind::Write };
                record(target, offset, kind, None);
            } else {
                record(space, v.offset, XrefKind::Read, Some(v.size));
            }
        }
    }
}

/// Whether the instruction at `vma` is predicated: its p-code holds a `CBRANCH`.
fn is_predicated(translate: &dyn Translate, code_space: &Rc<AddrSpace>, vma: u64) -> bool {
    let mut cap = FullCapture::default();
    decode(translate, vma, code_space, &mut cap).is_some()
        && cap.ops().iter().any(|op| op.opcode == OpCode::CPUI_CBRANCH)
}

/// Decode the instruction at `vma` into `cap`, keeping every input varnode, and
/// return its byte length.
///
/// A translator panic on exotic bytes is contained to `None` — a query surface
/// must never take the process down over one bad address.
pub(crate) fn decode(
    translate: &dyn Translate,
    vma: u64,
    code_space: &Rc<AddrSpace>,
    cap: &mut FullCapture,
) -> Option<u32> {
    let addr = Address::new(Rc::clone(code_space), vma);
    cap.begin();
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        translate.one_instruction(cap, &addr)
    }));
    match decoded {
        Ok(Ok(len)) if len > 0 => Some(len as u32),
        _ => None,
    }
}

/// Render the instruction at `vma`, best-effort (empty when the render errs).
///
/// This is a SECOND full SLEIGH parse of the address — `print_assembly` shares no
/// resolved state with `one_instruction` — so the walk pays it only where a row
/// will actually carry the text. On a 466 KB obfuscated i386 image (154,638
/// instructions) rendering every decode cost 0.22 s of a 1.3 s walk, and the
/// large majority of instructions file no reference at all.
fn assembly(translate: &dyn Translate, vma: u64, code_space: &Rc<AddrSpace>) -> String {

    let addr = Address::new(Rc::clone(code_space), vma);
    let mut asm = AsmCapture::default();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = translate.print_assembly(&mut asm, &addr);
    }));
    asm.text
}

/// The data references one instruction's p-code carries.
///
/// Two projections, per the module header: a varnode in the default data space
/// (`data_space`) is a direct memory access — an input reads it, an output
/// writes it — and a constant-space input that survives the
/// `ScalarOperandAnalyzer` value filter is a materialized address.
///
/// Some operand positions are skipped because their constant is not an address
/// at all: a `LOAD`/`STORE` `in0` is the address-space id, a `CALLOTHER` `in0`
/// the userop index, a *direct* flow op's `in0` the branch target (already filed
/// as a Call/Jump edge).
///
/// An **indirect** flow op is deliberately not in that set. `BRANCHIND`/`CALLIND`
/// `in0` is the varnode the destination is read *out of*, not a static target,
/// and [`classify`] files no edge for it — so skipping it loses the reference
/// outright. It is a `ram` varnode exactly in the shape this query exists to
/// answer: SLEIGH lifts `JMP qword ptr [__imp_VirtualProtect]` (a PE import
/// veneer) and `jmp *malloc@GOT(%rip)` (an ELF PLT entry) to `goto [rm64]`,
/// i.e. one `BRANCHIND` whose `in0` is the import slot, and dropping it left
/// every import veneer in the program referencing nothing at all.
///
/// A slot an indirect flow op takes its destination from carries that flow's
/// kind rather than a read of the pointer. Thus `CALL qword ptr
/// [__imp_HeapAlloc]` is a [`XrefKind::Call`] ([`is_indirect_call_slot`]), while
/// a forwarding veneer's `JMP qword ptr [__imp_X]` is a [`XrefKind::Jump`]. The
/// latter is both the edge consumed by the call graph and the same relation
/// exposed as `forwardsTo`; [`XrefIndex::refs_to_unified`] still removes it from
/// inbound alias-class queries so it is not counted as an external caller.
///
/// `fall_through` (`vma + len`) is skipped as a value where it is a return
/// address ([`is_return_address`]): a call materializes the address it returns
/// to, and every architecture spells that as this instruction's fall-through —
/// x86 stores the constant to the stack, ARM copies it into `LR`, MIPS into
/// `$ra`. Reported, it would put a phantom data reference on the instruction
/// after every single call site. AArch64 spells it as a sum instead — `bl` and
/// `blr` lift `x30 = inst_start + 4` to one `INT_ADD` of two constants — so in
/// an instruction that [`links`], an op that adds two constants into the
/// fall-through is the same return address, and neither half of it (the first
/// is the `bl`'s own address) is a reference. `delayed` says whether the
/// instruction ends past a delay slot ([`has_delay_slot`]); it is asked only of
/// an instruction that moves its fall-through whole and does not branch
/// ([`links`], [`branches`]).
///
/// A constant below the `checkOperands` floor is still an address where the
/// instruction computed it from its own address: `formed`, the values
/// [`super::kuna_pcform`] recomputes from the encoding (`adr`, `lea [rip]`).
#[allow(clippy::too_many_arguments)]
fn data_refs(
    ops: &[FullOp],
    data_space: Option<&Rc<AddrSpace>>,
    mapped: &[(u64, u64)],
    fall_through: u64,
    pool: Option<&PoolImage>,
    formed: &Formed,
    delayed: &dyn Fn() -> bool,
    site: &super::kuna_regoffset::Site,
) -> Vec<(u64, XrefKind)> {
    let mut out = Vec::new();
    let linked = links(ops);
    let never_taken = || !branches(ops) && delayed();
    // (kuna) `poolref`: the second edge a literal-pool load forms, from this same
    // instruction to the address the pool word holds. See [`super::kuna_poolref`].
    // `width` is how many bytes the instruction READ, which a `LOAD`'s address
    // varnode does not carry -- it is pointer-sized whatever the access is, so
    // `ldrh r0,[0x1003c]` would read as a pointer-sized load of the pool word.
    let follow = |out: &mut Vec<(u64, XrefKind)>, at: u64, width: Option<u32>| {
        if let Some(target) = width.and_then(|w| pool.and_then(|p| p.follow(at, w, mapped))) {
            out.push((target, XrefKind::Data));
        }
    };
    let read_width = |op: &FullOp, slot: usize, vn: &VarnodeData| match op.opcode {
        OpCode::CPUI_LOAD if slot == 1 => op.out.as_ref().map(|o| o.size),
        OpCode::CPUI_STORE => None,
        _ => Some(vn.size),
    };
    // Space identity is pointer identity throughout the engine (`VarnodeData`'s
    // own `PartialEq` compares spaces that way), so match on the `Rc`, never on
    // the space's name or index.
    let in_data_space = |vn: &VarnodeData| {
        matches!((&vn.space, data_space), (Some(s), Some(d)) if Rc::ptr_eq(s, d))
            && in_range(mapped, vn.offset)
    };
    for op in ops {
        if let Some(vn) = &op.out {
            if in_data_space(vn) {
                out.push((vn.offset, XrefKind::Write));
            }
        }
        if linked && is_return_address_sum(op, fall_through) {
            continue;
        }
        for (i, vn) in op.ins.iter().enumerate() {
            let is_target_slot = i == 0
                && matches!(
                    op.opcode,
                    OpCode::CPUI_LOAD
                        | OpCode::CPUI_STORE
                        | OpCode::CPUI_CALLOTHER
                        | OpCode::CPUI_BRANCH
                        | OpCode::CPUI_CBRANCH
                        | OpCode::CPUI_CALL
                );
            if is_target_slot {
                continue;
            }
            if in_data_space(vn) {
                let kind = if op.opcode == OpCode::CPUI_BRANCHIND {
                    XrefKind::Jump
                } else if is_indirect_call_slot(ops, vn) {
                    XrefKind::Call
                } else {
                    XrefKind::Read
                };
                out.push((vn.offset, kind));
                follow(&mut out, vn.offset, read_width(op, i, vn));
                continue;
            }
            let Some(space) = &vn.space else { continue };
            if space.get_type() != spacetype::IPTR_CONSTANT {
                continue;
            }
            let value = vn.offset;
            if !(looks_like_address(value) || formed.contains(value)) || !in_range(mapped, value) {
                continue;
            }
            let kind = match op.opcode {
                OpCode::CPUI_LOAD if i == 1 => XrefKind::Read,
                OpCode::CPUI_STORE if i == 1 => XrefKind::Write,
                _ => XrefKind::Data,
            };
            if kind == XrefKind::Data
                && value == fall_through
                && is_return_address(op, i, linked, &never_taken)
            {
                continue;
            }
            // (kuna) `regoffset`: a displacement from a register or from the PC.
            // See [`super::kuna_regoffset`].
            if kind == XrefKind::Data
                && !formed.contains(value)
                && super::kuna_regoffset::is_offset(ops, value, site)
            {
                continue;
            }
            out.push((value, kind));
            if kind == XrefKind::Read {
                follow(&mut out, value, read_width(op, i, vn));
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Does this instruction leave a return address behind? It does when it
/// transfers control — a `CALL`/`CALLIND`, a `BRANCH` to an address, a
/// `BRANCHIND`, or a `CALLOTHER` trap — since whatever it writes that equals its
/// fall-through is where control comes back. Not every link is a `CALL`: x86's
/// `call $+5` lifts to a push and a `BRANCH`, PowerPC's `bcl 20,31,$+4` and
/// RISC-V's `jal t0` to a link-register write and a `BRANCH`, a RISC-V PLT
/// entry's `jalr t1,t3` to a `BRANCHIND`, and x86-64's `syscall` saves it in
/// `RCX` beside a `CALLOTHER`. A p-code-relative `BRANCH` stays inside the
/// instruction and transfers nothing.
pub(super) fn links(ops: &[FullOp]) -> bool {
    ops.iter().any(|op| match op.opcode {
        OpCode::CPUI_CALL | OpCode::CPUI_CALLIND | OpCode::CPUI_BRANCHIND | OpCode::CPUI_CALLOTHER => {
            true
        }
        OpCode::CPUI_BRANCH => op.ins.first().is_some_and(|vn| {
            vn.space.as_ref().is_some_and(|s| s.get_type() != spacetype::IPTR_CONSTANT)
        }),
        _ => false,
    })
}

/// Is the constant `op` takes in `slot`, which equals the instruction's
/// fall-through, the return address the instruction leaves rather than an
/// address it forms (GH #1360)? An instruction that [`links`] (`linked`) leaves
/// one. One that does not forms its fall-through only where it moves that
/// constant whole — `adr x0,.+4` and `lea rax,[rip]` copy it into a register,
/// `push offset next` stores it — and is no branch. A fall-through combined
/// with another constant is one half of a link value: A32 `mov lr,pc` lifts to
/// `lr = inst_next + 4` for the `bx` after it, microMIPS `bgezal` to `ra =
/// inst_next | 1`. MIPS `nal` (`bltzal $zero`) is a branch never taken, which
/// lifts to nothing but `ra = inst_next`; only a delay slot behind an
/// instruction with no branch (`never_taken`) says it is one, on MIPS64 as on
/// MIPS32. A delay slot behind a branch is just another instruction: SuperH
/// `rts; mova` forms the address after it.
fn is_return_address(op: &FullOp, slot: usize, linked: bool, never_taken: &dyn Fn() -> bool) -> bool {
    let whole = op.ins.len() == 1 || (op.opcode == OpCode::CPUI_STORE && slot == 2);
    linked || !whole || never_taken()
}

/// Does the instruction leave for an address other than by [`links`]: a
/// `CBRANCH` there, or a `RETURN`? A p-code-relative `CBRANCH` (MIPS `movz`)
/// stays inside the instruction.
fn branches(ops: &[FullOp]) -> bool {
    ops.iter().any(|op| match op.opcode {
        OpCode::CPUI_RETURN => true,
        OpCode::CPUI_CBRANCH => op.ins.first().is_some_and(|vn| {
            vn.space.as_ref().is_some_and(|s| s.get_type() != spacetype::IPTR_CONSTANT)
        }),
        _ => false,
    })
}

/// Does the instruction at `vma` end past a delay slot? Its `len` is where it
/// falls through to, and only a branch has a slot between its own encoding and
/// that address.
fn has_delay_slot(translate: &dyn Translate, vma: u64, code_space: &Rc<AddrSpace>, len: u32) -> bool {
    let addr = Address::new(Rc::clone(code_space), vma);
    let own = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        translate.instruction_length(&addr)
    }));
    matches!(own, Ok(Ok(n)) if n > 0 && (n as u32) < len)
}

/// Does `op` add two constants into `fall_through` (AArch64's `x30 =
/// inst_start + 4`)? Only a link's value: a Thumb-2 `vldr s0,[pc,#8]` reads
/// `pc` as the same sum, and that is not a return address. See [`data_refs`].
fn is_return_address_sum(op: &FullOp, fall_through: u64) -> bool {
    let constant = |vn: &VarnodeData| {
        vn.space.as_ref().is_some_and(|s| s.get_type() == spacetype::IPTR_CONSTANT)
    };
    let (Some(out), [a, b]) = (&op.out, op.ins.as_slice()) else { return false };
    let mask = if out.size >= 8 { u64::MAX } else { (1u64 << (8 * out.size)) - 1 };
    op.opcode == OpCode::CPUI_INT_ADD
        && constant(a)
        && constant(b)
        && a.offset.wrapping_add(b.offset) & mask == fall_through
}

/// How many single-instruction `COPY`s may stand between a `CALLIND` and the
/// memory operand it reads its destination out of. One covers x86's `CALL m64`;
/// the slack past it is a scan over one instruction's ops and costs nothing, but
/// it stays small so a long chain of temporaries inside a multi-operand
/// instruction cannot be read as the operand fetch.
pub(super) const MAX_SLOT_COPIES: usize = 4;

/// Does the indirect `CALL` in this one instruction read its destination out of
/// `slot`?
///
/// `JMP qword ptr [__imp_X]` puts the slot in the flow op's own `in0`, but the
/// call spelling does not: `CALL qword ptr [__imp_X]` lifts to `$U = COPY
/// (ram,slot,8); ...; CALLIND $U`, so the slot is a `COPY` away from the op and
/// the generic direct-memory-operand arm files the whole import call as a plain
/// read of a pointer. Walking the chain is what tells that call site from an
/// instruction that merely loads a global.
fn is_indirect_call_slot(ops: &[FullOp], slot: &VarnodeData) -> bool {
    let Some(dest) = ops
        .iter()
        .find(|op| op.opcode == OpCode::CPUI_CALLIND)
        .and_then(|op| op.ins.first())
    else {
        return false;
    };
    let mut cur = dest;
    for _ in 0..MAX_SLOT_COPIES {
        if cur == slot {
            return true;
        }
        let Some(def) = ops
            .iter()
            .find(|o| o.opcode == OpCode::CPUI_COPY && o.out.as_ref() == Some(cur))
        else {
            return false;
        };
        let Some(next) = def.ins.first() else { return false };
        cur = next;
    }
    false
}

/// `ScalarOperandAnalyzer.checkOperands`' value filter.
pub(super) fn looks_like_address(value: u64) -> bool {
    value >= MIN_ADDRESS_VALUE && !MASK_VALUES.contains(&value)
}

/// The `[lo, hi)` ranges an address must land in to be a data reference: every
/// section the image maps at runtime, code included (an immediate that
/// materializes a function entry is the address-taken case, and is exactly what
/// makes an indirect-call target findable).
///
/// (kuna) An image with NO section table at all presents no sections, so this
/// would answer "nothing is mapped" and every data reference in it would be
/// discarded while its control flow survived — a sectionless PIE's strings come
/// back owner-less and `xrefs --to` a string reports zero. The program header is
/// the other, independent description of the same image and *is* the runtime
/// layout there, so fall back to it, exactly as [`crate::entry::executable_sections`]
/// does. Only the no-section-table arm takes the fallback: an image that has
/// sections which are not the runtime layout (a relocatable object) is declined
/// before this is ever called.
///
/// (kuna) A Mach-O section carries no allocation bit, and `object` classifies
/// only a dozen `(segment, section)` name pairs, so `__DATA_CONST,__got`,
/// `__la_symbol_ptr`, `__DATA_CONST,__const`, `__cfstring`, `__objc_selrefs` and
/// `__TEXT,__stubs` read as unknown and every reference into them was dropped
/// (GH #1376). dyld maps every section of a loaded segment, so on Mach-O each
/// section is mapped except a debug one.
pub(crate) fn mapped_ranges(file: &object::File) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    if file.sections().next().is_none() {
        // `object`'s ELF segment iterator already yields only `PT_LOAD`, which
        // is by definition mapped; a format with no segment view yields none and
        // leaves the answer empty, as before.
        for seg in file.segments() {
            let (lo, size) = (seg.address(), seg.size());
            if size == 0 {
                continue;
            }
            out.push((lo, lo.saturating_add(size)));
        }
        out.sort_unstable();
        return out;
    }
    for sec in file.sections() {
        let (lo, size) = (sec.address(), sec.size());
        if lo == 0 || size == 0 {
            continue;
        }
        if is_mapped_section(&sec) {
            out.push((lo, lo.saturating_add(size)));
        }
    }
    out.sort_unstable();
    out
}

/// Whether the loader maps `sec`: allocated on ELF, not debug on Mach-O, and a
/// code or data kind elsewhere.
pub(crate) fn is_mapped_section(sec: &object::Section) -> bool {
    match sec.flags() {
        object::SectionFlags::Elf { sh_flags } => sh_flags & SHF_ALLOC != 0,
        object::SectionFlags::MachO { flags } => {
            flags & object::macho::S_ATTR_DEBUG == 0 && sec.kind() != SectionKind::Debug
        }
        _ => matches!(
            sec.kind(),
            SectionKind::Text
                | SectionKind::Data
                | SectionKind::ReadOnlyData
                | SectionKind::ReadOnlyDataWithRel
                | SectionKind::ReadOnlyString
                | SectionKind::UninitializedData
                | SectionKind::Common
        ),
    }
}

/// Does `vma` land in any `[lo, hi)` of `ranges`? They must be sorted by start
/// and disjoint, as [`range_union`] leaves them, so one binary search answers.
pub(super) fn in_range(ranges: &[(u64, u64)], vma: u64) -> bool {
    let n = ranges.partition_point(|&(lo, _)| lo <= vma);
    n > 0 && vma < ranges[n - 1].1
}

/// The same address set as `ranges`, as the sorted, disjoint spans [`in_range`]
/// searches: overlapping and touching ranges are merged.
pub(crate) fn range_union(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (lo, hi) in ranges {
        match out.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use kuna_base::space::{spacetype, AddrSpace};
    use kuna_num::opcodes::OpCode;
    use kuna_num::pcoderaw::VarnodeData;

    use super::*;

    #[test]
    fn string_ranges_match_bytewise_primary_references() {
        let mut index = empty();
        let edge = |from, to, secondary| Xref {
            from,
            to,
            secondary,
            kind: XrefKind::Read,
            instruction: "".into(),
        };
        index.refs = vec![
            edge(1, 0, None),
            edge(4, 8, None),
            edge(2, 10, None),
            edge(7, 10, None),
            edge(4, 11, None),
            edge(5, 12, None),
            edge(8, u64::MAX - 1, None),
            edge(9, u64::MAX, None),
            edge(6, 10, Some(1)),
        ];
        for (addr, len) in [(0u64, 1), (8, 4), (9, 0), (9, 3), (13, 9), (u64::MAX - 2, 8)] {
            let range = addr..addr.saturating_add(len);
            let by_byte = range.clone().flat_map(|at| index.refs_to(at)).map(|r| r.from);
            assert!(index.refs_into(range).map(|r| r.from).eq(by_byte));
        }
    }

    /// Only `$a`, `$t`, `$d` and their `.`-suffixed forms are mapping symbols,
    /// and a `$` name with a multi-byte character after it is read without
    /// slicing through that character.
    #[test]
    fn mapping_symbol_names_are_read_by_byte() {
        for (name, kind) in [("$a", b'a'), ("$t", b't'), ("$d", b'd'), ("$t.foo", b't'), ("$d.realdata", b'd')] {
            assert_eq!(mapping_kind(name), Some(kind), "{name}");
        }
        for name in ["$", "$x", "$é", "$\u{e9}t", "$ta", "$t_", "t", "", "é"] {
            assert_eq!(mapping_kind(name), None, "{name:?}");
        }
    }

    /// A throwaway `(ram, constant)` space pair. `ram` stands in for the default
    /// data space; its index is what [`data_refs`] is told to match.
    fn spaces() -> (Rc<AddrSpace>, Rc<AddrSpace>) {
        (
            Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR)),
            Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_CONSTANT)),
        )
    }

    fn vn(space: &Rc<AddrSpace>, offset: u64) -> VarnodeData {
        VarnodeData { space: Some(Rc::clone(space)), offset, size: 8 }
    }

    fn op(opcode: OpCode, out: Option<VarnodeData>, ins: Vec<VarnodeData>) -> FullOp {
        FullOp { opcode, out, ins }
    }

    const MAPPED: [(u64, u64); 2] = [(0x1000, 0x2000), (0x4000, 0x4100)];

    /// A read-only literal pool at 0x1000: a mapped address, a number, a mapped
    /// address. See [`super::super::kuna_poolref`].
    const POOL: [u8; 12] = [
        0x00, 0x40, 0x00, 0x00, 0x2a, 0x00, 0x00, 0x00, 0x10, 0x40, 0x00, 0x00,
    ];

    fn pool_image() -> PoolImage<'static> {
        PoolImage::from_ranges(vec![(0x1000, 0x100c, &POOL[..])], 4, true).unwrap()
    }

    /// Run [`data_refs`] with `ram` as the default data space and a fall-through
    /// no op under test materializes.
    fn refs(ram: &Rc<AddrSpace>, ops: &[FullOp]) -> Vec<(u64, XrefKind)> {
        data_refs(ops, Some(ram), &MAPPED, 0, None, &Formed::default(), &|| false, &super::super::kuna_regoffset::Site::none())
    }

    /// The shape a constant-address memory operand actually lifts to: a direct
    /// data-space varnode. An input reads it, an output writes it.
    #[test]
    fn a_direct_data_space_varnode_is_a_read_or_a_write() {
        let (ram, _cst) = spaces();
        let load = op(OpCode::CPUI_COPY, None, vec![vn(&ram, 0x4014)]);
        assert_eq!(refs(&ram, &[load]), vec![(0x4014, XrefKind::Read)]);
        let store = op(OpCode::CPUI_COPY, Some(vn(&ram, 0x4010)), vec![]);
        assert_eq!(refs(&ram, &[store]), vec![(0x4010, XrefKind::Write)]);
    }

    /// GH #1364: below the `checkOperands` floor a mapped constant is a
    /// reference only where the instruction computed it from its own address
    /// (`adr x0, 0x378` in a dylib's first page); `mov x0, #0x378` is a number.
    #[test]
    fn a_pc_relative_constant_below_the_floor_is_a_reference() {
        let (ram, cst) = spaces();
        let low = [(0x300, 0x2000)];
        let copy = [op(OpCode::CPUI_COPY, None, vec![vn(&cst, 0x378)])];
        let formed = data_refs(&copy, Some(&ram), &low, 0x3a4, None, &Formed::one(0x378), &|| false, &super::super::kuna_regoffset::Site::none());
        assert_eq!(formed, vec![(0x378, XrefKind::Data)]);
        assert!(data_refs(&copy, Some(&ram), &low, 0x3a4, None, &Formed::default(), &|| false, &super::super::kuna_regoffset::Site::none()).is_empty());
        let unmapped = [op(OpCode::CPUI_COPY, None, vec![vn(&cst, 0x200)])];
        assert!(data_refs(&unmapped, Some(&ram), &low, 0x3a4, None, &Formed::one(0x200), &|| false, &super::super::kuna_regoffset::Site::none()).is_empty());
    }

    /// A branch/call target is also a data-space varnode, and it is already
    /// filed as control flow — it must never come back as a read.
    #[test]
    fn a_flow_ops_target_is_not_a_data_reference() {
        let (ram, cst) = spaces();
        for opcode in [OpCode::CPUI_CALL, OpCode::CPUI_BRANCH, OpCode::CPUI_CBRANCH] {
            assert!(
                refs(&ram, &[op(opcode, None, vec![vn(&ram, 0x1030)])]).is_empty(),
                "{opcode:?} target leaked as a data reference"
            );
            assert!(
                refs(&ram, &[op(opcode, None, vec![vn(&cst, 0x1030)])]).is_empty(),
                "{opcode:?} constant target leaked as a data reference"
            );
        }
    }

    /// An *indirect* flow op's `in0` is the opposite case: it is the varnode the
    /// destination is read out of, not a static target, and no Call/Jump edge is
    /// filed for it. This is the whole import-veneer shape — `JMP qword ptr
    /// [__imp_X]` is one `BRANCHIND` on the slot — so skipping it loses the only
    /// reference the instruction makes. A veneer's forwarding jump is a jump
    /// edge to the slot; unified inbound queries remove that alias-internal edge.
    #[test]
    fn an_indirect_flow_ops_operand_is_the_slot_it_reads() {
        let (ram, _cst) = spaces();
        // `CALLIND` straight off the slot is not a shape x86 emits, but the
        // walk must not depend on which of the two it gets.
        for (opcode, kind) in
            [(OpCode::CPUI_BRANCHIND, XrefKind::Jump), (OpCode::CPUI_CALLIND, XrefKind::Call)]
        {
            assert_eq!(
                refs(&ram, &[op(opcode, None, vec![vn(&ram, 0x1030)])]),
                vec![(0x1030, kind)],
                "{opcode:?} lost the slot it jumps through"
            );
        }
        // A register destination is neither a slot nor an address.
        let regs = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL));
        let ops = [op(OpCode::CPUI_BRANCHIND, None, vec![vn(&regs, 0x10)])];
        assert!(refs(&ram, &ops).is_empty());
    }

    /// `CALL qword ptr [__imp_X]` never puts the slot in the flow op's own
    /// `in0`: SLEIGH copies the operand into a temporary first, and reading the
    /// chain is the only thing that tells the import call from a plain load of
    /// a global.
    #[test]
    fn a_call_through_a_slot_is_a_call_edge_across_the_copy() {
        let (ram, _cst) = spaces();
        let tmp = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL));
        let ops = [
            op(OpCode::CPUI_COPY, Some(vn(&tmp, 0x100)), vec![vn(&ram, 0x1030)]),
            op(OpCode::CPUI_CALLIND, None, vec![vn(&tmp, 0x100)]),
        ];
        assert_eq!(refs(&ram, &ops), vec![(0x1030, XrefKind::Call)]);

        // The same instruction reading an unrelated global still reads it: only
        // the operand the destination actually comes from becomes an edge.
        let ops = [
            op(OpCode::CPUI_COPY, Some(vn(&tmp, 0x100)), vec![vn(&ram, 0x1030)]),
            op(OpCode::CPUI_COPY, Some(vn(&tmp, 0x200)), vec![vn(&ram, 0x4010)]),
            op(OpCode::CPUI_CALLIND, None, vec![vn(&tmp, 0x100)]),
        ];
        assert_eq!(
            refs(&ram, &ops),
            vec![(0x1030, XrefKind::Call), (0x4010, XrefKind::Read)]
        );
    }

    #[test]
    fn a_resolved_call_keeps_both_physical_slot_reads_without_a_stale_call_edge() {
        let (ram, _cst) = spaces();
        let tmp = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL));
        let ops = [
            op(OpCode::CPUI_COPY, Some(vn(&tmp, 0x100)), vec![vn(&ram, 0x1030)]),
            op(OpCode::CPUI_COPY, Some(vn(&tmp, 0x100)), vec![vn(&ram, 0x4010)]),
            op(OpCode::CPUI_COPY, Some(vn(&ram, 0x4020)), vec![vn(&tmp, 0x200)]),
            op(OpCode::CPUI_CALLIND, None, vec![vn(&tmp, 0x100)]),
        ];
        let mut references = refs(&ram, &ops);
        assert_eq!(references, vec![
            (0x1030, XrefKind::Call), (0x4010, XrefKind::Read), (0x4020, XrefKind::Write),
        ]);
        super::super::kuna_gotcall::resolved_slot_reads(&mut references, 0x4010);
        assert_eq!(references, vec![
            (0x1030, XrefKind::Read), (0x4010, XrefKind::Read), (0x4020, XrefKind::Write),
        ]);
        let outside_sections = [
            op(OpCode::CPUI_COPY, Some(vn(&tmp, 0x100)), vec![vn(&ram, 0x3000)]),
            op(OpCode::CPUI_CALLIND, None, vec![vn(&tmp, 0x100)]),
        ];
        let mut references = refs(&ram, &outside_sections);
        assert!(references.is_empty());
        super::super::kuna_gotcall::resolved_slot_reads(&mut references, 0x3000);
        assert_eq!(references, vec![(0x3000, XrefKind::Read)]);
    }

    /// The chain is bounded: a temporary the flow op reaches only through more
    /// than [`MAX_SLOT_COPIES`] copies is not read as the operand fetch.
    #[test]
    fn the_copy_chain_to_a_slot_is_bounded() {
        let (ram, _cst) = spaces();
        let tmp = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL));
        let mut ops =
            vec![op(OpCode::CPUI_COPY, Some(vn(&tmp, 0)), vec![vn(&ram, 0x1030)])];
        for i in 0..MAX_SLOT_COPIES as u64 {
            ops.push(op(OpCode::CPUI_COPY, Some(vn(&tmp, i + 1)), vec![vn(&tmp, i)]));
        }
        ops.push(op(OpCode::CPUI_CALLIND, None, vec![vn(&tmp, MAX_SLOT_COPIES as u64)]));
        assert_eq!(refs(&ram, &ops), vec![(0x1030, XrefKind::Read)]);
    }

    /// A `LOAD` through a constant pointer is a read of that address; the
    /// space-id `in0` (a huge constant) must never be mistaken for one.
    #[test]
    fn load_through_a_constant_pointer_is_a_read() {
        let (ram, cst) = spaces();
        let ops = [op(OpCode::CPUI_LOAD, None, vec![vn(&cst, 0x1b), vn(&cst, 0x4010)])];
        assert_eq!(refs(&ram, &ops), vec![(0x4010, XrefKind::Read)]);
    }

    /// A `STORE` through a constant pointer is a write of the pointer, and the
    /// stored value is judged on its own merits.
    #[test]
    fn store_reports_the_pointer_it_writes_through() {
        let (ram, cst) = spaces();
        let ops = [op(
            OpCode::CPUI_STORE,
            None,
            vec![vn(&cst, 0x1b), vn(&cst, 0x4010), vn(&cst, 0x1900)],
        )];
        assert_eq!(
            refs(&ram, &ops),
            vec![(0x1900, XrefKind::Data), (0x4010, XrefKind::Write)]
        );
    }

    /// Every architecture materializes a call's return address as this
    /// instruction's fall-through, and it is never a reference: not beside a
    /// `CALL` (x86 `call` pushes it, A32 `bl` copies it to `lr`), nor beside the
    /// `BRANCH` of x86 `call $+5` and PowerPC `bcl 20,31,$+4`, the `BRANCHIND`
    /// of a RISC-V PLT's `jalr t1,t3`, or x86-64 `syscall`'s `CALLOTHER`; nor
    /// where nothing branches but the value is a link: A32 `mov lr,pc` adds the
    /// fall-through to 4, and MIPS `nal` copies it into `ra` from behind a delay
    /// slot.
    #[test]
    fn a_calls_own_return_address_is_never_a_data_reference() {
        let (ram, cst) = spaces();
        let reg = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR));
        let r = |offset| VarnodeData { space: Some(Rc::clone(&reg)), offset, size: 4 };
        let fall = || vn(&cst, 0x1104);
        let push = op(OpCode::CPUI_STORE, None, vec![vn(&cst, 0x1b), r(0x10), fall()]);
        let to_lr = op(OpCode::CPUI_COPY, Some(r(0x58)), vec![fall()]);
        let call = op(OpCode::CPUI_CALL, None, vec![vn(&ram, 0x1180)]);
        let to_next = op(OpCode::CPUI_BRANCH, None, vec![vn(&ram, 0x1104)]);
        let links = [
            ("x86 call", vec![push.clone(), call.clone()]),
            ("A32 bl", vec![to_lr.clone(), call]),
            ("x86 call $+5", vec![push, to_next.clone()]),
            ("PowerPC bcl 20,31,$+4", vec![to_lr, to_next]),
            (
                "RISC-V jalr t1,t3",
                vec![
                    op(OpCode::CPUI_COPY, Some(r(0x30)), vec![fall()]),
                    op(OpCode::CPUI_BRANCHIND, None, vec![r(0xe0)]),
                ],
            ),
            (
                "x86-64 syscall",
                vec![
                    op(OpCode::CPUI_COPY, Some(r(0x8)), vec![fall()]),
                    op(OpCode::CPUI_CALLOTHER, None, vec![vn(&cst, 5)]),
                ],
            ),
            ("A32 mov lr,pc", vec![op(OpCode::CPUI_INT_ADD, Some(r(0x58)), vec![fall(), vn(&cst, 4)])]),
        ];
        for (what, ops) in &links {
            let decoded = || panic!("{what}: a link needs no second decode");
            assert!(data_refs(ops, Some(&ram), &MAPPED, 0x1104, None, &Formed::default(), &decoded, &super::super::kuna_regoffset::Site::none()).is_empty(), "{what}");
        }
        let nal = [op(OpCode::CPUI_COPY, Some(r(0x7c)), vec![fall()])];
        assert!(data_refs(&nal, Some(&ram), &MAPPED, 0x1104, None, &Formed::default(), &|| true, &super::super::kuna_regoffset::Site::none()).is_empty());
        let nal_movz = [
            op(OpCode::CPUI_COPY, Some(r(0x7c)), vec![fall()]),
            op(OpCode::CPUI_CBRANCH, None, vec![vn(&cst, 2), r(0x200)]),
        ];
        assert!(data_refs(&nal_movz, Some(&ram), &MAPPED, 0x1104, None, &Formed::default(), &|| true, &super::super::kuna_regoffset::Site::none()).is_empty());
    }

    /// A delay slot behind a branch is an ordinary instruction: SuperH `rts;
    /// mova` and `bt/s; mova` form the address right after the slot in `r0`.
    #[test]
    fn an_address_formed_in_a_branchs_delay_slot_is_a_data_reference() {
        let (ram, cst) = spaces();
        let reg = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR));
        let r = |offset| VarnodeData { space: Some(Rc::clone(&reg)), offset, size: 4 };
        let mova = op(OpCode::CPUI_COPY, Some(r(0)), vec![vn(&cst, 0x1104)]);
        for (what, flow) in [
            ("rts", op(OpCode::CPUI_RETURN, None, vec![r(0x188)])),
            ("bt/s", op(OpCode::CPUI_CBRANCH, None, vec![vn(&ram, 0x1180), r(0x200)])),
        ] {
            let ops = [mova.clone(), flow];
            assert_eq!(
                data_refs(&ops, Some(&ram), &MAPPED, 0x1104, None, &Formed::default(), &|| true, &super::super::kuna_regoffset::Site::none()),
                vec![(0x1104, XrefKind::Data)],
                "{what}"
            );
        }
    }

    /// An instruction that transfers no control and moves its own fall-through
    /// whole has formed that address (GH #1360): AArch64 `adr x0,.+4` and x86-64
    /// `lea rax,[rip]` copy it, `mov eax,offset next` zero-extends it, `push
    /// offset next` stores it, and a predicated A32 `adreq` only branches to skip
    /// itself.
    #[test]
    fn an_address_formed_at_the_fall_through_is_a_data_reference() {
        let (ram, cst) = spaces();
        let reg = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR));
        let r = |offset| VarnodeData { space: Some(Rc::clone(&reg)), offset, size: 4 };
        let fall = || vn(&cst, 0x1104);
        let formed = [
            ("adr x0,.+4", vec![op(OpCode::CPUI_COPY, Some(r(0)), vec![fall()])]),
            ("mov eax,offset next", vec![op(OpCode::CPUI_INT_ZEXT, Some(r(0)), vec![fall()])]),
            (
                "push offset next",
                vec![
                    op(OpCode::CPUI_INT_SUB, Some(r(0x10)), vec![r(0x10), vn(&cst, 8)]),
                    op(OpCode::CPUI_STORE, None, vec![vn(&cst, 0x1b), r(0x10), fall()]),
                ],
            ),
            (
                "A32 adreq r0,.+4",
                vec![
                    op(OpCode::CPUI_CBRANCH, None, vec![vn(&ram, 0x1104), r(0x200)]),
                    op(OpCode::CPUI_COPY, Some(r(0)), vec![fall()]),
                ],
            ),
        ];
        for (what, ops) in &formed {
            assert_eq!(
                data_refs(ops, Some(&ram), &MAPPED, 0x1104, None, &Formed::default(), &|| false, &super::super::kuna_regoffset::Site::none()),
                vec![(0x1104, XrefKind::Data)],
                "{what}"
            );
        }
    }

    /// An AArch64 `bl`/`blr` lifts its link value as `x30 = inst_start + 4`: the
    /// sum is the fall-through, so neither constant is the instruction
    /// referencing itself. A real self-reference (`adr x0,.`) is reported. The
    /// instruction's own address in a sum is the PC wherever the instruction
    /// is known (`regoffset`), and was a self-reference without that.
    #[test]
    fn an_aarch64_link_value_is_never_a_data_reference() {
        use super::super::kuna_regoffset::Site;
        let (ram, cst) = spaces();
        let reg = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_PROCESSOR));
        let x30 = VarnodeData { space: Some(Rc::clone(&reg)), offset: 0xf0, size: 8 };
        let x0 = VarnodeData { space: Some(Rc::clone(&reg)), offset: 0, size: 8 };
        let here = Site { vma: 0x1100, zeros: &[], displacements: false, records: &[] };
        let refs = |ops: &[FullOp], site: &Site| data_refs(ops, Some(&ram), &MAPPED, 0x1104, None, &Formed::default(), &|| false, site);
        let bl = [
            op(OpCode::CPUI_INT_ADD, Some(x30), vec![vn(&cst, 0x1100), vn(&cst, 4)]),
            op(OpCode::CPUI_CALL, None, vec![vn(&ram, 0x1180)]),
        ];
        assert!(refs(&bl, &Site::none()).is_empty());
        let adr = [op(OpCode::CPUI_COPY, Some(x0.clone()), vec![vn(&cst, 0x1100)])];
        assert_eq!(refs(&adr, &here), vec![(0x1100, XrefKind::Data)]);
        let add_pc = [op(OpCode::CPUI_INT_ADD, Some(x0.clone()), vec![vn(&cst, 0x1100), vn(&cst, 0x10)])];
        let pc_read = [op(OpCode::CPUI_INT_ADD, Some(x0), vec![vn(&cst, 0x1100), vn(&cst, 4)])];
        for ops in [&add_pc, &pc_read] {
            assert!(refs(ops, &here).is_empty());
            assert_eq!(refs(ops, &Site::none()), vec![(0x1100, XrefKind::Data)]);
        }
    }

    /// (kuna) `poolref`: a pointer-sized read of a read-only word files the
    /// address that word holds, from the same instruction. The ARM shape — the
    /// `LOAD`'s address is a direct `ram` varnode and its OUTPUT carries the
    /// access width.
    #[test]
    fn a_literal_pool_load_also_references_what_the_pool_word_holds() {
        let (ram, cst) = spaces();
        let pool = pool_image();
        let mut out = vn(&ram, 0x4020);
        out.size = 4;
        let load = op(
            OpCode::CPUI_LOAD,
            Some(out),
            vec![vn(&cst, 0x1b), vn(&ram, 0x1000)],
        );
        assert_eq!(
            data_refs(&[load], Some(&ram), &MAPPED, 0, Some(&pool), &Formed::default(), &|| false, &super::super::kuna_regoffset::Site::none()),
            vec![(0x1000, XrefKind::Read), (0x4000, XrefKind::Data), (0x4020, XrefKind::Write)]
        );
    }

    /// `ldrh r0,[pool]` reads a number out of the pool, not a pointer — and the
    /// `LOAD`'s address varnode is pointer-sized either way, so the width has to
    /// come from the output.
    #[test]
    fn a_narrow_load_of_a_pool_word_files_only_the_read() {
        let (ram, cst) = spaces();
        let pool = pool_image();
        let mut out = vn(&ram, 0x4020);
        out.size = 2;
        let load = op(
            OpCode::CPUI_LOAD,
            Some(out),
            vec![vn(&cst, 0x1b), vn(&ram, 0x1000)],
        );
        assert_eq!(
            data_refs(&[load], Some(&ram), &MAPPED, 0, Some(&pool), &Formed::default(), &|| false, &super::super::kuna_regoffset::Site::none()),
            vec![(0x1000, XrefKind::Read), (0x4020, XrefKind::Write)]
        );
    }

    /// The x86 shape: the operand is a direct `ram` varnode input of a `COPY`,
    /// which carries its own access width.
    #[test]
    fn a_direct_ram_read_of_a_pool_word_follows_it_too() {
        let (ram, _cst) = spaces();
        let pool = pool_image();
        let mut src = vn(&ram, 0x1008);
        src.size = 4;
        let copy = op(OpCode::CPUI_COPY, None, vec![src]);
        assert_eq!(
            data_refs(&[copy], Some(&ram), &MAPPED, 0, Some(&pool), &Formed::default(), &|| false, &super::super::kuna_regoffset::Site::none()),
            vec![(0x1008, XrefKind::Read), (0x4010, XrefKind::Data)]
        );
    }

    /// Without the read-only image nothing is followed — the pre-feature answer.
    #[test]
    fn no_pool_image_leaves_every_reference_as_it_was() {
        let (ram, _cst) = spaces();
        let mut src = vn(&ram, 0x1008);
        src.size = 4;
        let copy = op(OpCode::CPUI_COPY, None, vec![src]);
        assert_eq!(refs(&ram, &[copy]), vec![(0x1008, XrefKind::Read)]);
    }

    /// The `LEA` shape: a materialized address is address-taken data, even when
    /// it points into code — that is what makes an indirect-call target findable.
    #[test]
    fn a_materialized_code_address_is_a_data_reference() {
        let (ram, cst) = spaces();
        let ops = [op(OpCode::CPUI_COPY, None, vec![vn(&cst, 0x13c9)])];
        assert_eq!(refs(&ram, &ops), vec![(0x13c9, XrefKind::Data)]);
    }

    /// The upstream `checkOperands` filter: small integers and byte masks are
    /// numbers, not addresses, however well they land in a mapped range — and an
    /// unmapped value is rejected even though it clears the filter.
    #[test]
    fn small_integers_byte_masks_and_unmapped_values_are_not_addresses() {
        let (ram, cst) = spaces();
        for value in [0x8, 0xff, 0xffff, 0xfff, 0x9000] {
            let ops = [op(OpCode::CPUI_COPY, None, vec![vn(&cst, value)])];
            assert!(refs(&ram, &ops).is_empty(), "{value:#x} accepted as an address");
        }
    }

    /// A register/temp input lives in neither space and is never an address.
    #[test]
    fn varnodes_outside_the_data_and_constant_spaces_are_ignored() {
        let (ram, _cst) = spaces();
        let regs = Rc::new(AddrSpace::new_for_decode(spacetype::IPTR_INTERNAL));
        let ops = [op(OpCode::CPUI_INT_ADD, Some(vn(&regs, 0x10)), vec![vn(&regs, 0x1040)])];
        assert!(refs(&ram, &ops).is_empty());
    }

    /// The PE/ELF import shape, hand-built: a veneer at `0x1030` jumping through
    /// the slot at `0x4008`, one call site on the veneer and one slot read
    /// somewhere else. Both addresses must answer with both references, and
    /// neither may report the veneer's own forwarding jump as a caller.
    fn import_index() -> XrefIndex {
        let mk = |from, to, kind| Xref { from, to, secondary: None, kind, instruction: "".into() };
        let edges = [
            mk(0x1102, 0x1030, XrefKind::Call), // a direct call to the veneer
            mk(0x1030, 0x4008, XrefKind::Jump), // the veneer's own jmp [slot]
            mk(0x1200, 0x4008, XrefKind::Read), // a call straight through the slot
        ];
        let mut st = State {
            refs: Vec::new(),
            texts: HashSet::new(),
            decoded: HashSet::from([0x1030, 0x1102, 0x1200]),
            lengths: vec![(0x1030, 6), (0x1102, 5), (0x1200, 6)],
            has_dup_lengths: false,
            funcs: BTreeSet::from([0x1000, 0x1030, 0x1180]),
            indirect_call_sites: BTreeSet::new(),
            flow: None,
            switches: Vec::new(),
            refused: HashSet::new(),
            carry: kuna_regcarry::Tracker::default(),
            skips: Vec::new(),
            thumb_refs: Vec::new(),
            entries: kuna_switchflow::Entries::default(),
            unread: Vec::new(),
            interior: HashMap::new(),
            bad_roots: HashSet::new(),
            reads: None,
        };
        for e in edges {
            st.file(e.from, e.to, e.kind, "");
        }
        // The veneer is the single 6-byte `jmp [0x4008]` at 0x1030.
        st.finish(BTreeMap::from([(0x1030, Veneer { slot: 0x4008, end: 0x1036 })]), false)
    }

    /// The alias class is the veneer plus its slot, and it is symmetric: asking
    /// either address is asking the same question.
    #[test]
    fn a_veneer_and_its_slot_are_one_alias_class() {
        let index = import_index();
        let class = BTreeSet::from([0x1030, 0x4008]);
        assert_eq!(index.alias_class(0x1030), class);
        assert_eq!(index.alias_class(0x4008), class);
        assert_eq!(index.veneer_slot(0x1030), Some(0x4008));
        // Everything that is not an import is a class of one.
        assert_eq!(index.alias_class(0x1000), BTreeSet::from([0x1000]));
        assert!(index.veneer_slot(0x1000).is_none());
    }

    /// Both members answer with both real references, and the forwarding jump —
    /// the edge that defines the class — is never one of them.
    #[test]
    fn both_ends_of_an_import_answer_with_every_real_reference() {
        let index = import_index();
        for at in [0x1030u64, 0x4008] {
            let rows = index.refs_to_unified(at);
            let got: Vec<(u64, u64)> = rows.iter().map(|r| (r.from, r.to)).collect();
            assert_eq!(
                got,
                vec![(0x1102, 0x1030), (0x1200, 0x4008)],
                "asking 0x{at:x} gave the wrong references"
            );
        }
        // The per-address buckets are untouched: `refs_to` still answers for the
        // literal address, which is what `strings` and the call graph read.
        assert_eq!(index.refs_to(0x1030).len(), 1);
        assert_eq!(index.refs_to(0x4008).len(), 2);
    }

    /// A computed call belongs to the function that CONTAINS it, which is the
    /// rule `refs_from_function` buckets by. The walk can reach an instruction
    /// while descending from a different entry — a fall-through into a body some
    /// later CALL names as its own function — and attributing the call site to
    /// that descent would make the two answers name different functions.
    #[test]
    fn a_computed_call_is_attributed_to_the_function_containing_it() {
        let mut st = State {
            refs: Vec::new(),
            texts: HashSet::new(),
            decoded: HashSet::from([0x1188]),
            lengths: vec![(0x1188, 2)],
            has_dup_lengths: false,
            funcs: BTreeSet::from([0x1000, 0x1030, 0x1180]),
            indirect_call_sites: BTreeSet::from([0x1188]),
            flow: None,
            switches: Vec::new(),
            refused: HashSet::new(),
            carry: kuna_regcarry::Tracker::default(),
            skips: Vec::new(),
            thumb_refs: Vec::new(),
            entries: kuna_switchflow::Entries::default(),
            unread: Vec::new(),
            interior: HashMap::new(),
            bad_roots: HashSet::new(),
            reads: None,
        };
        st.file(0x1188, 0x4008, XrefKind::Read, "");
        let index = st.finish(BTreeMap::new(), false);
        assert!(index.has_indirect_calls(0x1180), "the call site lost its own function");
        assert!(!index.has_indirect_calls(0x1030), "attributed to the preceding entry");
        assert_eq!(index.indirect_call_sites().collect::<Vec<_>>(), [0x1188]);
        // And it lands in the same bucket the instruction's references do.
        assert_eq!(index.refs_from_function(0x1180).len(), 1);
    }

    /// The gcc `.cold` shape: the fragment at 0x1000 sits below its parent at
    /// 0x2000 and jumps into the middle of it, so the walk decodes the parent's
    /// tail from the fragment before the parent is walked. The parent's own
    /// descent still counts its whole body, the fragment counts the tail it
    /// reaches too, and a descent stops at the other entry's first instruction.
    #[test]
    fn each_entry_counts_its_own_descent_whatever_order_the_walk_claimed_it_in() {
        let fragment = [(0x1000, 1, true), (0x1001, 5, false)];
        let tail = [(0x2004, 1, true), (0x2005, 1, true), (0x2006, 1, false)];
        let head = [(0x2000, 2, true), (0x2002, 2, true)];
        let mut insns: Vec<(u64, u32, bool)> = fragment.to_vec();
        insns.extend(tail);
        insns.extend(head);
        insns.push((0x3000, 1, false));
        let st = State {
            refs: Vec::new(),
            texts: HashSet::new(),
            decoded: insns.iter().map(|&(vma, _, _)| vma).collect(),
            lengths: insns.iter().map(|&(vma, len, _)| (vma, len)).collect(),
            has_dup_lengths: false,
            funcs: BTreeSet::from([0x1000, 0x2000, 0x3000]),
            indirect_call_sites: BTreeSet::new(),
            flow: Some(FlowGraph {
                insns,
                jumps: vec![(0x2006, 0x3000), (0x1001, 0x2004)],
                seeds: vec![0x3000, 0x1000, 0x3000, 0x2000],
            }),
            switches: Vec::new(),
            refused: HashSet::new(),
            carry: kuna_regcarry::Tracker::default(),
            skips: Vec::new(),
            thumb_refs: Vec::new(),
            entries: kuna_switchflow::Entries::default(),
            unread: Vec::new(),
            interior: HashMap::new(),
            bad_roots: HashSet::new(),
            reads: None,
        };
        let index = st.finish(BTreeMap::new(), true);
        assert_eq!(index.function_containing(0x1001), Some(0x1000));
        assert_eq!(index.function_containing(0x2004), Some(0x2000));
        assert_eq!(index.function_containing(0x3000), Some(0x3000));
        assert_eq!(index.function_instruction_counts(&[0x2000, 0x1000, 0x3000], usize::MAX), [5, 5, 1]);
        assert_eq!(index.function_instruction_counts(&[0x2000], 3), [3]);
        assert_eq!(index.function_instruction_counts(&[0x4000], usize::MAX), [0]);

        let unmeasured = import_index();
        assert_eq!(unmeasured.function_instruction_counts(&[0x1000], usize::MAX), [0]);
    }

    /// Prefix reuse discards a replaced root's body and the walk decodes the
    /// extended caller again: both `decoded_instructions` and
    /// `indirect_call_sites` follow `decoded`, dropping discarded sites,
    /// keeping the re-decoded length, preserving overlapping starts, and
    /// folding multiple `CALLIND` sites in one function onto one owner.
    #[test]
    fn decoded_instructions_and_indirect_call_sites_follow_a_prefix_reuse_discard() {
        let mut st = State::new(&BTreeSet::from([0x1000, 0x2000, 0x3000]), false);
        let mut modes = crate::listing::kuna_framemode::FrameModes::new(&[0x1000]);
        let mut partition = Vec::new();
        for (root, vma, len, mode) in [
            (0x1000, 0x1000, 4, 0),
            (0x1000, 0x1004, 4, 0),
            (0x1000, 0x1008, 4, 0),
            (0x2000, 0x2000, 4, 1),
            (0x2000, 0x2002, 2, 1),
            (0x3000, 0x3000, 4, 0),
        ] {
            st.record_decoded(vma, len);
            modes.record(root, vma, len, Some(mode));
            partition.push((vma, len));
        }
        st.indirect_call_sites.insert(0x1008);
        st.indirect_call_sites.insert(0x3000);
        let replacements = BTreeMap::from([(0x1000, 0x0ff8)]);
        kuna_prefixreuse::discard_bodies(
            &mut st,
            &mut partition,
            &mut BTreeMap::new(),
            &mut None,
            &modes,
            &replacements,
        );
        assert!(!st.decoded.contains(&0x1004), "the replaced body is discarded");
        assert!(!st.indirect_call_sites.contains(&0x1008), "the replaced CALLIND is discarded");
        // The rewalk from the extended caller reaches 0x1000 and 0x1004 again,
        // here with 0x1004 read as a 2-byte instruction, and stops there.
        for (vma, len) in [(0x0ff8, 4), (0x0ffc, 4), (0x1000, 4), (0x1004, 2)] {
            st.record_decoded(vma, len);
        }
        // Two CALLIND sites inside the same extended caller fold onto one owner.
        st.indirect_call_sites.extend([0x1000, 0x0ffc]);
        st.funcs.remove(&0x1000);
        st.funcs.insert(0x0ff8);
        let index = st.finish(BTreeMap::new(), false);
        let listed: Vec<(u64, u32)> = index.decoded_instructions().collect();
        assert_eq!(
            listed,
            [(0x0ff8, 4), (0x0ffc, 4), (0x1000, 4), (0x1004, 2), (0x2000, 4), (0x2002, 2), (0x3000, 4)]
        );
        assert_eq!(listed.len(), index.instruction_count());
        assert!(listed.iter().all(|&(vma, _)| index.is_decoded(vma)));
        assert!(!index.is_decoded(0x1008));
        assert_eq!(index.indirect_call_sites().collect::<Vec<_>>(), [0x0ffc, 0x1000, 0x3000]);
        assert!(index.has_indirect_calls(0x0ff8));
        assert!(!index.has_indirect_calls(0x2000));
        assert!(index.has_indirect_calls(0x3000));
    }

    /// Re-recording an already-decoded address without withdrawing keeps the
    /// last length, `finish` drops indirect call sites outside the final
    /// decoded set while keeping unowned decoded sites, and `empty()` yields
    /// empty sequences for both accessors.
    #[test]
    fn indirect_call_sites_filter_against_decoded_and_keep_unowned_decoded_sites() {
        let mut st = State::new(&BTreeSet::from([0x2000]), true);
        st.record_decoded(0x1000, 4);
        st.record_decoded(0x2000, 4);
        st.record_decoded(0x2000, 2);
        if let Some(flow) = st.flow.as_mut() {
            flow.insns.push((0x1000, 4, false));
            flow.insns.push((0x2000, 2, false));
        }
        // 0x1000 is decoded but unreachable from any entry (unowned in preserve_bodies),
        // 0x2000 is decoded and owned by 0x2000, and 0x3000 is not decoded at all.
        st.indirect_call_sites.extend([0x1000, 0x2000, 0x3000]);
        let index = st.finish(BTreeMap::new(), true);
        assert_eq!(index.decoded_instructions().collect::<Vec<_>>(), [(0x1000, 4), (0x2000, 2)]);
        assert_eq!(index.indirect_call_sites().collect::<Vec<_>>(), [0x1000, 0x2000]);
        assert_eq!(index.function_containing(0x1000), None);
        assert!(index.is_decoded(0x1000));
        assert_eq!(index.function_containing(0x2000), Some(0x2000));
        assert!(index.has_indirect_calls(0x2000));
        assert!(!index.is_decoded(0x3000));

        let blank = empty();
        assert!(blank.decoded_instructions().next().is_none());
        assert!(blank.indirect_call_sites().next().is_none());
    }

    /// Off an alias class, unifying is exactly `refs_to`.
    #[test]
    fn a_plain_target_is_unaffected_by_unification() {
        let index = import_index();
        assert_eq!(index.refs_to_unified(0x1102).len(), 0);
        let direct: Vec<_> = index.refs_to(0x1030).iter().collect();
        let mut plain = import_index();
        plain.veneers.clear();
        plain.veneers_of_slot.clear();
        assert_eq!(plain.refs_to_unified(0x1030).len(), direct.len());
    }

    /// A section-less image is classified against its program header. With no
    /// section table [`mapped_ranges`] would otherwise answer "nothing is
    /// mapped", and every data operand in the image — the `LEA RDI,[0x2000]`
    /// this fixture is built around — would be discarded while its control flow
    /// survived.
    #[test]
    fn mapped_ranges_falls_back_to_load_segments_without_a_section_table() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sectionless_x86_64");
        let data = std::fs::read(path).unwrap();
        let file = object::File::parse(&*data).unwrap();
        assert!(file.sections().next().is_none(), "fixture grew a section table");
        let mapped = mapped_ranges(&file);
        assert_eq!(mapped, vec![(0x1000, 0x100d), (0x2000, 0x200e)]);
        assert!(in_range(&mapped, 0x2000), "the string the LEA forms reads as unmapped");
    }

    /// A binary search over the union answers every address exactly as the
    /// pairwise rule over the raw ranges does.
    #[test]
    fn in_range_over_the_union_matches_the_pairwise_rule() {
        let ranges =
            vec![(0x60, 0x40), (0x10, 0x20), (0x20, 0x30), (0x0, 0x18), (0x50, 0x50), (0x38, 0x3c)];
        let union = range_union(ranges.clone());
        assert!(union.windows(2).all(|w| w[0].1 < w[1].0), "{union:x?}");
        for vma in 0..0x70 {
            let want = ranges.iter().any(|&(lo, hi)| vma >= lo && vma < hi);
            assert_eq!(in_range(&union, vma), want, "{vma:#x}");
        }
        assert!(!in_range(&range_union(Vec::new()), 0));
    }

    /// The fallback is the no-section-table arm only: an image that has sections
    /// is still classified against them, so the segments' coarser spans (a
    /// `PT_LOAD` also covers inter-section padding and the ELF header) never
    /// widen the oracle on an ordinary linked image.
    #[test]
    fn mapped_ranges_answers_from_the_sections_when_there_are_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fauxware");
        let data = std::fs::read(path).unwrap();
        let file = object::File::parse(&*data).unwrap();
        let mapped = mapped_ranges(&file);
        assert!(!mapped.is_empty());
        let sections: Vec<(u64, u64)> =
            file.sections().map(|s| (s.address(), s.address() + s.size())).collect();
        for r in &mapped {
            assert!(sections.contains(r), "{r:x?} is not any section's span");
        }
        assert!(!in_range(&mapped, 0), "the ELF header read as mapped data");
    }

    /// GH #1376: `object` names no kind for `__DATA_CONST,__got`, and dyld maps
    /// it like every other section of a loaded segment.
    #[test]
    fn every_section_of_a_macho_segment_is_mapped() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/gotcall_macho_arm64");
        let data = std::fs::read(path).unwrap();
        let file = object::File::parse(&*data).unwrap();
        let got = file.section_by_name("__got").unwrap();
        assert_eq!(got.kind(), SectionKind::Unknown, "object learned the section's kind");
        assert!(in_range(&range_union(mapped_ranges(&file)), got.address()), "the GOT slot reads as unmapped");
    }

    /// `finish` collapses the `(from, to, kind)` triple: one row per site.
    #[test]
    fn duplicate_edges_from_one_site_collapse() {
        let mut st = State::new(&BTreeSet::from([0x1000]), false);
        st.file(0x1102, 0x1030, XrefKind::Call, "first");
        st.file(0x1102, 0x1030, XrefKind::Call, "second");
        st.file(0x1010, 0x1030, XrefKind::Jump, "");
        let index = st.finish(BTreeMap::new(), false);
        let rows = index.refs_to(0x1030);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].from, 0x1010);
        assert_eq!((rows[1].from, &*rows[1].instruction), (0x1102, "first"));
        assert_eq!(index.refs_from_instruction(0x1102).len(), 1);
        assert_eq!(index.refs_from_function(0x1000).len(), 2);
    }

    /// The interior walk from 0x1108 reached bytes under `$d` other than past a
    /// call, so all it decoded is withdrawn; the walk from 0x1100 is kept.
    #[test]
    fn an_interior_walk_into_data_is_withdrawn() {
        let mut st = State::new(&BTreeSet::from([0x1000]), false);
        for (at, root) in [(0x1100, 0x1100), (0x1104, 0x1100), (0x1108, 0x1108), (0x110c, 0x1108)] {
            st.record_decoded(at, 4);
            st.interior.insert(at, InteriorInsn { owner: 0x1000, root });
            st.file(at, 0x2000 + at, XrefKind::Data, "");
        }
        st.indirect_call_sites.extend([0x1104, 0x110c]);
        st.bad_roots.insert(0x1108);
        let index = st.finish(BTreeMap::new(), false);
        let from: Vec<u64> = index.refs_from_function(0x1000).iter().map(|r| r.from).collect();
        assert_eq!(from, [0x1100, 0x1104]);
        assert!(!index.decoded.contains(&0x110c) && index.decoded.contains(&0x1104));
        assert_eq!(index.decoded_instructions().collect::<Vec<_>>(), [(0x1100, 4), (0x1104, 4)]);
        assert_eq!(index.indirect_call_sites().collect::<Vec<_>>(), [0x1104]);
    }

    /// A Thumb entry is part of its stub: what its own `bx pc` files is no
    /// reference to the import, and an export's entry address in data is
    /// dropped as its stub's is.
    #[test]
    fn a_thumb_entry_is_no_caller_of_its_stub() {
        let mut st = State::new(&BTreeSet::from([0x1000]), false);
        st.file(0x1ac, 0x1ac, XrefKind::Data, "bx pc");
        st.file(0x1000, 0x1ac, XrefKind::Jump, "b.w 0x1ac");
        st.file(0x1004, 0x1b0, XrefKind::Call, "blx 0x1b0");
        st.file(0x1008, 0x1bc, XrefKind::Data, "");
        st.file(0x100c, 0x1bc, XrefKind::Jump, "b.w 0x1bc");
        let mut index = st.finish(BTreeMap::new(), false);
        for (entry, stub) in [(0x1ac, 0x1b0), (0x1bc, 0x1c0)] {
            index.stub_peers.insert(entry, stub);
            index.stub_peers.insert(stub, entry);
        }
        let stub = crate::loader::elf_plt::defined::Stub { definition: 0x1e4, entry: 0x1c0, slot: 0x2010, end: 0x1cc };
        index.export_plt.insert(0x1e4, vec![stub]);
        let from = |class: BTreeSet<u64>| index.refs_to_class(&class).iter().map(|r| r.from).collect::<Vec<_>>();
        assert_eq!(from(index.alias_class(0x1b0)), [0x1000, 0x1004]);
        assert_eq!(from(BTreeSet::from([0x1e4, 0x1bc, 0x1c0, 0x2010])), [0x100c]);
        assert!(index.enters_export_stub(0x1bc) && index.enters_export_stub(0x1c0) && !index.enters_export_stub(0x1ac));
    }

    /// `$d` covers `[0x1008, 0x1010)`: an instruction at or into it reaches data.
    #[test]
    fn data_is_what_a_d_mapping_symbol_covers() {
        let markers = [(0x1000, b'a'), (0x1008, b'd'), (0x1010, b't')];
        assert!(!under_data(&markers, 0x1000, 4) && !under_data(&markers, 0x1010, 2));
        assert!(under_data(&markers, 0x1006, 4) && under_data(&markers, 0x100c, 2));
        assert!(!under_data(&markers, 0xff0, 4), "below every marker");
    }

    /// `.text` is `[0x1000, 0x1100)` on a 32-bit ARM image, where the walk
    /// decoded an instruction at 0x1040 and knows a function at 0x1060: a
    /// stored pointer one past either is that code's, at its even address; one
    /// past 0x1080, where it decoded nothing, is undecided. An even pointer,
    /// an odd one into data and any pointer of another architecture's walk are
    /// filed as stored.
    #[test]
    fn a_stored_thumb_pointer_is_filed_at_its_code_or_undecided() {
        let mut index = empty();
        index.thumb_code = vec![(0x1000, 0x1100)];
        index.decoded.insert(0x1040);
        index.funcs.insert(0x1060);
        assert_eq!(index.stored_pointer(0x1041), Some(0x1040));
        assert_eq!(index.stored_pointer(0x1061), Some(0x1060));
        assert_eq!(index.stored_pointer(0x1081), None);
        assert_eq!(index.stored_pointer(0x1080), Some(0x1080));
        assert_eq!(index.stored_pointer(0x2001), Some(0x2001));
        index.thumb_code.clear();
        assert_eq!(index.stored_pointer(0x1041), Some(0x1041));
        assert_eq!(index.stored_pointer(0x1081), Some(0x1081));
    }
}
