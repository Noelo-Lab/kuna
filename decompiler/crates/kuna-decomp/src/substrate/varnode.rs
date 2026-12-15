//! Port of `decompiler/cpp/varnode.{hh,cc}` (W3, item `w3-ir-varnode`) — the
//! `Varnode` and `VarnodeBank` classes: the fundamental \e variable of the
//! p-code IR and its per-function container.
//!
//! ## ADR 0001 (IR arenas) realization
//!
//! The C++ `Varnode` is a heap object cross-referenced by raw pointers:
//! `def` is a `PcodeOp *`, `descend` is a `list<PcodeOp *>` of consumers, and
//! `VarnodeBank` keeps two `std::set`s of `Varnode *` with each node caching
//! its own `set::iterator` into both trees.  Per ADR 0001 the Rust port stores
//! `Varnode`s in a `Funcdata`-owned slotmap arena keyed by [`VarnodeId`]; here
//! [`VarnodeBank`] owns that arena directly (the bank *is* the varnode store).
//! `def` becomes `Option<OpId>`, `descend` a [`SmallVec`] of [`OpId`] with the
//! exact C++ `push_back`/erase-by-value order. Each node caches its indexed
//! class and definition sequence to reconstruct its [`LocKey`] and [`DefKey`].
//!
//! ## ADR 0002 (ordered containers) realization
//!
//! `loc_tree` holds all Varnodes in location order. The definition index
//! keeps the input range current and builds its write range only on demand.
//! Free Varnodes have the same relative
//! order in both indexes, so definition queries use a filtered location view
//! for their free tail instead of maintaining duplicate entries.
//!
//! [`LocKey::cmp`]/[`DefKey::cmp`] preserve `VarnodeCompareLocDef`/`DefLoc`
//! (`varnode.cc:34-79`), including input < written < free, the creation-index
//! tie-break for frees, and SeqNum's uniq-only equality. Keys contain plain
//! integer ordering fields, with the free creation index sharing the written
//! sequence's uniq slot. Constructed range bounds mirror the C++ `searchvn`
//! assignments and lower_bound/upper_bound operations.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::rc::Rc;

use kuna_base::address::{mach_extreme, Address, SeqNum};
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager};
use kuna_base::types::{int2, int4, uint2, uint4, uintb, uintm, Wrap};
use crate::kuna_checkedarena::Arena;
use smallvec::SmallVec;

use crate::cover::{Cover, CoverContext};
use crate::dtype::{type_metatype, Datatype};
use crate::context::{HighVariableId, OpId, VarnodeId};

/// Boolean attributes of a [`Varnode`] (C++ `Varnode::varnode_flags`).
///
/// Verbatim transcription of the C++ `enum varnode_flags` (`varnode.hh:78-116`).
pub mod varnode_flags {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint4;

    /// Prevents infinite loops
    pub const mark: uint4 = 0x01;
    /// The varnode is constant
    pub const constant: uint4 = 0x02;
    /// This varnode is an annotation and has no dataflow
    pub const annotation: uint4 = 0x04;
    /// This varnode has no ancestor
    pub const input: uint4 = 0x08;
    /// This varnode has a defining op (def is nonzero)
    pub const written: uint4 = 0x10;
    /// This varnode has been inserted in a tree (output of an op, or a
    /// constant, or an input)
    pub const insert: uint4 = 0x20;
    /// This varnode is a temporary variable
    pub const implied: uint4 = 0x40;
    /// This varnode \e CANNOT be a temporary variable
    pub const explict: uint4 = 0x80;

    /// The Dataype of the Varnode is locked
    pub const typelock: uint4 = 0x100;
    /// The Name of the Varnode is locked
    pub const namelock: uint4 = 0x200;
    /// There are no aliases pointing to this varnode
    pub const nolocalalias: uint4 = 0x400;
    /// This varnode's value is volatile
    pub const volatil: uint4 = 0x800;

    /// Varnode address is specially mapped by the loader
    pub const externref: uint4 = 0x1000;
    /// Varnode is stored at a readonly location
    pub const readonly: uint4 = 0x2000;
    /// Persists after (and before) function
    pub const persist: uint4 = 0x4000;
    /// High-level variable is tied to address
    pub const addrtied: uint4 = 0x8000;
    /// Input which is unaffected by the function
    pub const unaffected: uint4 = 0x10000;
    /// This is a base register for an address space
    pub const spacebase: uint4 = 0x20000;
    /// If all uses of illegalinput varnode are inputs to INDIRECT
    pub const indirectonly: uint4 = 0x40000;
    /// (could be) Directly affected by a valid input
    pub const directwrite: uint4 = 0x80000;
    /// Varnode is used to force variable into an address
    pub const addrforce: uint4 = 0x100000;

    /// Varnode has a database entry associated with it
    pub const mapped: uint4 = 0x200000;
    /// The value in this Varnode is created indirectly
    pub const indirect_creation: uint4 = 0x400000;
    /// Is the varnode storage for a return address
    pub const return_address: uint4 = 0x800000;
    /// Cover is not upto date
    pub const coverdirty: uint4 = 0x1000000;
    /// Is this Varnode the low part of a double precision value
    pub const precislo: uint4 = 0x2000000;
    /// Is this Varnode the high part of a double precision value
    pub const precishi: uint4 = 0x4000000;
    /// Is this Varnode storing a pointer to the actual symbol
    pub const indirectstorage: uint4 = 0x8000000;
    /// Does this varnode point to the return value storage location
    pub const hiddenretparm: uint4 = 0x10000000;
    /// Do copies of this varnode happen as a side-effect
    pub const incidental_copy: uint4 = 0x20000000;
    /// Temporarily block dead-code removal of \b this
    pub const autolive_hold: uint4 = 0x40000000;
    /// Varnode is getting PIECEd together into an (unmapped) structure
    pub const proto_partial: uint4 = 0x80000000;
}

/// Additional boolean properties of a [`Varnode`] (C++ `Varnode::addl_flags`).
///
/// Verbatim transcription of the C++ `enum addl_flags` (`varnode.hh:118-133`).
pub mod addl_flags {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint2;

    /// The varnode is actively being heritaged
    pub const activeheritage: uint2 = 0x01;
    /// Should not be considered a write in heritage calculation
    pub const writemask: uint2 = 0x02;
    /// Vacuous consume
    pub const vacconsume: uint2 = 0x04;
    /// In consume worklist
    pub const lisconsume: uint2 = 0x08;
    /// The Varnode value is \e NOT a pointer
    pub const ptrcheck: uint2 = 0x10;
    /// If this varnode flows to or from a pointer
    pub const ptrflow: uint2 = 0x20;
    /// Constant that must be explicitly printed as an unsigned token
    pub const unsignedprint: uint2 = 0x40;
    /// Constant that must be explicitly printed as a \e long integer token
    pub const longprint: uint2 = 0x80;
    /// Created by an explicit STORE
    pub const stack_store: uint2 = 0x100;
    /// Input that exists even if its unused
    pub const locked_input: uint2 = 0x200;
    /// Inserted artificially to track a register value at a specific point
    pub const spacebase_placeholder: uint2 = 0x400;
    /// Data-types do not propagate from an output into \b this
    pub const stop_uppropagation: uint2 = 0x800;
    /// The varnode is implied but also has a data-type that needs resolution
    pub const has_implied_field: uint2 = 0x1000;
    /// (kuna) A load of a global the value was stored to reads this value instead
    /// (`p3_dataflow/kuna_globalstorekeep.rs`)
    pub const global_load: uint2 = 0x2000;
    /// (kuna `sitetypelock`) This Varnode's type lock was applied by the
    /// per-call-site output type lock, so the lock may be retracted if the
    /// Varnode's HighVariable turns out to span foreign members
    /// (`p5_types/kuna_sitetypelock.rs`).
    pub const site_locked: uint2 = 0x4000;
    /// A program literal that coincides with a synthetic extern display address.
    pub const synthetic_literal: uint2 = 0x8000;
}

/// Number of inline `OpId` slots a `descend` list keeps before spilling to the
/// heap.  Most varnodes have very few reads; this just trims allocations and
/// has no semantic effect (order and contents match the C++ `list` exactly).
type DescendVec = SmallVec<[OpId; 2]>;

// ---------------------------------------------------------------------------
// Comparator keys (ADR 0002): transcribe VarnodeCompareLocDef / DefLoc exactly
// ---------------------------------------------------------------------------

/// Address ordering without reference counts or address-space dereferences.
/// Sentinel rank and signed space index share a u64 prefix; flipping the index's
/// sign bit preserves signed order within each rank. The offset follows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AddrKey {
    offset: u64,
    space: u64,
}

impl AddrKey {
    #[inline]
    fn of(a: &Address) -> AddrKey {
        let (rank, index, offset) = a.sort_key();
        let space = ((rank as u64) << 32) | ((index as u32 ^ 0x8000_0000) as u64);
        AddrKey { offset, space }
    }
}

impl Ord for AddrKey {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.space.cmp(&other.space).then_with(|| self.offset.cmp(&other.offset))
    }
}
impl PartialOrd for AddrKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// A [`SeqNum`] flattened the same way (the `order` field never participates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SeqKey {
    /// The instruction address the op belongs to.
    pc: AddrKey,
    /// C++ `SeqNum::getTime()`.
    uniq: u32,
}

impl Default for SeqKey {
    /// Matches `SeqNum::default()` (a null pc and `uniq == 0`).
    fn default() -> SeqKey {
        SeqKey { pc: AddrKey { offset: 0, space: 0x8000_0000 }, uniq: 0 }
    }
}

impl SeqKey {
    #[inline]
    fn of(s: &SeqNum) -> SeqKey {
        SeqKey { pc: AddrKey::of(s.get_addr()), uniq: s.get_time() }
    }
}

/// Masked input/written flags with wrapping subtraction precomputed, ordering
/// input < written < free. `raw` restores the original masked flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FlagClass(uint4);

impl FlagClass {
    /// The raw `flags & (input|written)` value, including the combined mask.
    fn raw(self) -> uint4 {
        self.0.wadd(1)
    }
}

impl Ord for FlagClass {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.cmp(&other.0)
    }
}
impl PartialOrd for FlagClass {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Extract the `(input|written)` class from a flag word (C++
/// `flags & (Varnode::input|Varnode::written)`).
fn flag_class_of(flags: uint4) -> FlagClass {
    FlagClass((flags & (varnode_flags::input | varnode_flags::written)).wsub(1))
}

/// The seqnum step of the varnode comparators.
///
/// This is **not** `SeqNum::cmp`: `SeqNum::operator!=` compares only the
/// `uniq` field (`address.rs`), while `operator<` orders by `(pc, uniq)`.  So
/// when two def seqnums share a `uniq` but differ in `pc`, the C++ `!=` is
/// false and the comparator does *not* order on them (it falls through).
/// Within a real function `uniq` is unique per op so this degenerate case
/// never arises, but the transcription preserves it exactly.
fn seqnum_step(a: &SeqKey, b: &SeqKey) -> std::cmp::Ordering {
    // a != b  <=>  a.getTime() != b.getTime()  (uniq-only equality)
    if a.uniq != b.uniq {
        // operator< / full (pc, uniq) ordering
        a.pc.cmp(&b.pc).then_with(|| a.uniq.cmp(&b.uniq))
    } else {
        std::cmp::Ordering::Equal // fall through
    }
}

/// Sort key for the location tree (`VarnodeCompareLocDef`, `varnode.cc:34-53`).
///
/// Captures every field the comparator reads so the `BTreeMap` orders without
/// dereferencing an op.  For written varnodes `seqnum` holds the def's
/// `SeqNum`; for free varnodes its uniq slot holds the creation-index tie-break.
#[derive(Debug, Clone, Copy)]
pub struct LocKey {
    /// Storage location (C++ `getAddr()`)
    addr: AddrKey,
    /// Signed size, sign-biased, followed by the preordered flag class.
    size_class: u64,
    /// The def sequence, or the free creation index in its uniq slot.
    seqnum: SeqKey,
}

impl LocKey {
    #[inline]
    fn new(addr: AddrKey, size: int4, flagclass: FlagClass, seqnum: SeqKey) -> Self {
        let size_class = ((size as u32 ^ 0x8000_0000) as u64) << 32 | flagclass.0 as u64;
        Self { addr, size_class, seqnum }
    }

    #[inline]
    fn flag_class(&self) -> FlagClass {
        FlagClass(self.size_class as u32)
    }

    /// Class changes preserve the immutable storage address and size.
    fn with_class(self, flagclass: FlagClass, seqnum: SeqKey) -> Self {
        Self {
            addr: self.addr,
            size_class: (self.size_class & 0xffff_ffff_0000_0000) | flagclass.0 as u64,
            seqnum,
        }
    }
}

impl PartialEq for LocKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}
impl Eq for LocKey {}

impl Ord for LocKey {
    /// Transcribes `VarnodeCompareLocDef::operator()` (`varnode.cc:34-53`).
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let ord = self.addr.cmp(&other.addr);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = self.size_class.cmp(&other.size_class);
        if ord != Ordering::Equal {
            return ord;
        }
        if self.flag_class().raw() == varnode_flags::written {
            return seqnum_step(&self.seqnum, &other.seqnum);
        } else if self.flag_class().raw() == 0 {
            return self.seqnum.uniq.cmp(&other.seqnum.uniq);
        }
        Ordering::Equal
    }
}

impl PartialOrd for LocKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Sort key for the definition tree (`VarnodeCompareDefLoc`, `varnode.cc:60-79`).
#[derive(Debug, Clone, Copy)]
pub struct DefKey {
    /// Storage location (C++ `getAddr()`)
    addr: AddrKey,
    /// Size in bytes (C++ `getSize()`)
    size: int4,
    /// `(input|written)` flag class
    flagclass: FlagClass,
    /// The def sequence, or the free creation index in its uniq slot.
    seqnum: SeqKey,
}

impl DefKey {
    /// Shared end of the input range and start of the written range.
    fn first_write() -> Self {
        Self {
            addr: AddrKey::of(&Address::new_extreme(mach_extreme::m_minimal)),
            size: 0,
            flagclass: flag_class_of(varnode_flags::written),
            seqnum: SeqKey::of(&SeqNum::new_extreme(mach_extreme::m_minimal)),
        }
    }
}

impl From<LocKey> for DefKey {
    fn from(k: LocKey) -> Self {
        Self {
            addr: k.addr,
            size: ((k.size_class >> 32) as u32 ^ 0x8000_0000) as int4,
            flagclass: k.flag_class(),
            seqnum: k.seqnum,
        }
    }
}

impl From<DefKey> for LocKey {
    fn from(k: DefKey) -> Self {
        Self::new(k.addr, k.size, k.flagclass, k.seqnum)
    }
}

impl PartialEq for DefKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}
impl Eq for DefKey {}

impl Ord for DefKey {
    /// Transcribes `VarnodeCompareDefLoc::operator()` (`varnode.cc:60-79`).
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let ord = self.flagclass.cmp(&other.flagclass);
        if ord != Ordering::Equal {
            return ord;
        }
        // written: compare seqnum, but DO NOT return on equal
        if self.flagclass.raw() == varnode_flags::written {
            let ord = seqnum_step(&self.seqnum, &other.seqnum);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let ord = self.addr.cmp(&other.addr);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = self.size.cmp(&other.size);
        if ord != Ordering::Equal {
            return ord;
        }
        if self.flagclass.raw() == 0 {
            return self.seqnum.uniq.cmp(&other.seqnum.uniq);
        }
        Ordering::Equal
    }
}

impl PartialOrd for DefKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

// ---------------------------------------------------------------------------
// Tree probes: faithful translation of C++ lower_bound/upper_bound iterators
// ---------------------------------------------------------------------------
//
// A C++ `set::iterator` returned by lower_bound/upper_bound (or begin()/end())
// is used by the bank either as a *start* of a half-open range or as its
// *end*.  Crucially the same iterator means different element-membership in
// each position, so a `Probe` records the C++ operation and is converted to a
// Rust `Bound` only once its position is known:
//
//   op              as a START bound        as an END bound
//   lower_bound(k)  Included(k)  (>= k)      Excluded(k)  (< k)
//   upper_bound(k)  Excluded(k)  (> k)       Included(k)  (<= k)
//   begin()         Unbounded                Excluded(min) — never used as end
//   end()           Excluded(max) — n/a      Unbounded
//
// (`begin()` is only ever a start and `end()` only ever an end here.)

/// A C++ lower/upper-bound (or begin/end) probe over the location tree.
enum LocProbe {
    /// C++ `lower_bound(k)`
    Lower(LocKey),
    /// C++ `upper_bound(k)`
    Upper(LocKey),
    /// C++ `loc_tree.end()` (used only as an end)
    End,
}

impl LocProbe {
    /// Convert to the Rust *start* bound of a half-open range.
    fn into_start(self) -> Bound<LocKey> {
        match self {
            LocProbe::Lower(k) => Bound::Included(k), // first element >= k
            LocProbe::Upper(k) => Bound::Excluded(k), // first element > k
            LocProbe::End => Bound::Unbounded,        // (never used as a start here)
        }
    }
    /// Convert to the Rust *end* bound of a half-open range.
    fn into_end(self) -> Bound<LocKey> {
        match self {
            LocProbe::Lower(k) => Bound::Excluded(k), // up to (not incl.) first >= k  => elems < k
            LocProbe::Upper(k) => Bound::Included(k), // up to (not incl.) first > k    => elems <= k
            LocProbe::End => Bound::Unbounded,
        }
    }
}

/// A C++ lower/upper-bound (or begin/end) probe over the definition tree.
#[derive(Clone)]
enum DefProbe {
    /// C++ `lower_bound(k)`
    Lower(DefKey),
    /// C++ `upper_bound(k)`
    Upper(DefKey),
    /// C++ `def_tree.begin()` (used only as a start)
    Begin,
    /// C++ `def_tree.end()` (used only as an end)
    End,
}

impl DefProbe {
    /// Convert to the Rust *start* bound of a half-open range.
    fn into_start(self) -> Bound<DefKey> {
        match self {
            DefProbe::Lower(k) => Bound::Included(k),
            DefProbe::Upper(k) => Bound::Excluded(k),
            DefProbe::Begin => Bound::Unbounded,
            DefProbe::End => Bound::Unbounded, // (never used as a start here)
        }
    }
    /// Convert to the Rust *end* bound of a half-open range.
    fn into_end(self) -> Bound<DefKey> {
        match self {
            DefProbe::Lower(k) => Bound::Excluded(k),
            DefProbe::Upper(k) => Bound::Included(k),
            DefProbe::Begin => Bound::Unbounded, // (never used as an end here)
            DefProbe::End => Bound::Unbounded,
        }
    }
}

/// The mutable part of a Varnode's index key. Its storage address, size and
/// creation index never change. The indexed class can outlive the definition
/// during immediate teardown, so it cannot be inferred from the live flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndexedDef {
    Free,
    Input,
    Written { pc: AddrKey, uniq: uint4 },
}

impl IndexedDef {
    fn loc_key(self, vn: &Varnode) -> LocKey {
        let (flags, sequence) = match self {
            Self::Free => (0, SeqKey { uniq: vn.create_index, ..SeqKey::default() }),
            Self::Input => (varnode_flags::input, SeqKey::default()),
            Self::Written { pc, uniq } => (varnode_flags::written, SeqKey { pc, uniq }),
        };
        LocKey::new(AddrKey::of(&vn.loc), vn.size, flag_class_of(flags), sequence)
    }
}

// ---------------------------------------------------------------------------
// Varnode
// ---------------------------------------------------------------------------

/// A low-level variable or contiguous set of bytes described by an Address and
/// a size (C++ `class Varnode`).
///
/// In its raw form a Varnode is \e free and the (address,size) pair uniquely
/// identifies it; in SSA form each individual write creates a distinct, non-
/// free Varnode instance.
#[derive(Debug, Clone)]
pub struct Varnode {
    /// The collection of boolean attributes (C++ `mutable uint4 flags`)
    flags: uint4,
    /// Size of the Varnode in bytes
    size: int4,
    /// A unique one-up index assigned at creation
    create_index: uint4,
    /// Which group of forced merges this Varnode belongs to
    mergegroup: int2,
    /// Additional flags
    addlflags: uint2,
    /// Storage location (or constant value) of the Varnode
    loc: Address,

    // Heritage fields
    /// The defining operation (C++ `PcodeOp *def`; `None` == null)
    def: Option<OpId>,
    /// Direct high, absent if unassigned or using a shared high in `mapping`.
    high: Option<HighVariableId>,
    /// Datatype associated with this varnode (STUB(W6): minimal skeleton);
    /// empty until first read when created as [`unknown_skeleton`].
    type_: std::cell::OnceCell<Rc<Datatype>>,
    /// Temporary Datatype used during type propagation (C++ `union temp { Datatype
    /// *dataType; ... } temp` — the `dataType` field).  Set/read only by
    /// `ActionInferTypes`; `None` outside a propagation pass.
    temp_type: Option<Rc<Datatype>>,
    /// Shared ordering snapshot for the location and definition indexes.
    lociter: Option<IndexedDef>,
    /// Every op reading this varnode as input (C++ `list<PcodeOp *> descend`)
    descend: DescendVec,
    mapping: Option<Box<VariableMapping>>,
    /// Monotonic structural dirty generation. Bumped whenever the descend set
    /// changes or a reader op's opcode/inputs change in a way that alters a
    /// `RuleSelectCse` group's hash list. Lets a cached group result be reused
    /// until the group is actually dirty.
    dirty_gen: u64,
    /// What parts of this varnode are used (C++ `uintb consumed`)
    consumed: uintb,
    /// Which bits are known to be zero (C++ `uintb nzm`)
    nzm: uintb,
}

/// Members moving together in successive adjacent merges share the new
/// high and a common shift of their merge classes.
#[derive(Debug)]
pub(crate) struct SharedHigh(Rc<std::cell::Cell<(HighVariableId, int2)>>);

impl Clone for SharedHigh {
    // Cloning a Varnode takes a snapshot, independent of later merges.
    fn clone(&self) -> Self {
        Self(Rc::new(std::cell::Cell::new(self.0.get())))
    }
}

impl SharedHigh {
    pub(crate) fn new(high: HighVariableId) -> Self {
        Self(Rc::new(std::cell::Cell::new((high, 0))))
    }

    fn high(&self) -> HighVariableId {
        self.0.get().0
    }

    /// Each member and the adjacent pass hold one reference apiece.
    pub(crate) fn covers(&self, high: HighVariableId, members: usize) -> bool {
        self.high() == high && Rc::strong_count(&self.0) == members + 1
    }

    pub(crate) fn advance(&self, high: HighVariableId, offset: int2) {
        self.0.set((high, self.0.get().1 + offset));
    }
}

/// Only Varnodes that acquire a shared high, a live range or a dynamic symbol need this record.
#[derive(Debug, Clone, Default)]
struct VariableMapping {
    shared: Option<SharedHigh>,
    cover: Option<Cover>,
    /// The dynamic SymbolEntry bound to this Varnode (C++ `Varnode::mapentry`,
    /// set by `setSymbolEntry`).  kuna stores the owning Symbol's id (the
    /// SymbolEntry is reachable from it); read by `getSymbolEntry`-style
    /// idempotency checks so a re-run of `ActionDynamicMapping` does not re-bind an
    /// already-mapped equate Varnode (C++ `attemptDynamicMapping`,
    /// `funcdata_varnode.cc:1348`).  `None` = unbound.
    kuna_symbol_entry: Option<crate::database::SymbolId>,
}

thread_local! {
    static UNKNOWN_SKELETON: Rc<Datatype> = Rc::new(Datatype::new(0, type_metatype::TYPE_UNKNOWN));
}

/// The type a creator passes for the unnamed unknown base of the new Varnode's
/// own size (`Datatype::is_unknown_placeholder`). The Varnode allocates that
/// skeleton the first time its type is read, so a Varnode whose type is
/// replaced or never read costs no type allocation, and each skeleton still
/// belongs to one Varnode.
pub(crate) fn unknown_skeleton() -> Rc<Datatype> {
    UNKNOWN_SKELETON.with(Rc::clone)
}

fn is_unknown_skeleton(dt: &Rc<Datatype>) -> bool {
    UNKNOWN_SKELETON.with(|s| Rc::ptr_eq(s, dt))
}

impl Varnode {
    /// Construct a \e free Varnode (C++ `Varnode(int4,const Address&,Datatype*)`).
    ///
    /// `def` is unset, flags/nzm are seeded from the space type exactly as the
    /// C++ constructor (`varnode.cc:597-626`).  Most callers go through
    /// [`VarnodeBank`]; this is the raw, unmanaged construction.
    pub fn new(s: int4, m: Address, dt: Rc<Datatype>) -> Varnode {
        let mut vn = Varnode {
            flags: 0,
            size: s,
            create_index: 0,
            mergegroup: 0,
            addlflags: 0,
            loc: m,
            def: None,
            high: None,
            type_: if is_unknown_skeleton(&dt) { std::cell::OnceCell::new() } else { dt.into() },
            temp_type: None,
            lociter: None,
            descend: SmallVec::new(),
            mapping: None,
            dirty_gen: 0,
            consumed: u64::MAX, // ~((uintb)0)
            nzm: 0,
        };
        let space = match vn.loc.get_space() {
            Some(spc) => Rc::clone(spc),
            None => {
                vn.flags = 0;
                return vn;
            }
        };
        let tp = space.get_type();
        if tp == spacetype::IPTR_CONSTANT {
            vn.flags = varnode_flags::constant;
            vn.nzm = vn.loc.get_offset();
        } else if tp == spacetype::IPTR_FSPEC || tp == spacetype::IPTR_IOP {
            vn.flags = varnode_flags::annotation | varnode_flags::coverdirty;
            vn.nzm = u64::MAX;
        } else {
            vn.flags = varnode_flags::coverdirty;
            vn.nzm = u64::MAX;
        }
        vn
    }

    // --- Accessors (C++ inline getters) -----------------------------------

    /// Get the storage Address (C++ `getAddr`).
    pub fn get_addr(&self) -> &Address {
        &self.loc
    }
    /// Get the AddrSpace storing this Varnode (C++ `getSpace`).  Panics on the
    /// null/sentinel address (C++ would dereference an invalid pointer).
    pub fn get_space(&self) -> &Rc<AddrSpace> {
        self.loc.get_space().expect("Varnode::getSpace on invalid address (C++ UB)")
    }
    /// Get the offset within the space (C++ `getOffset`).
    pub fn get_offset(&self) -> uintb {
        self.loc.get_offset()
    }
    /// Get the number of bytes this Varnode stores (C++ `getSize`).
    pub fn get_size(&self) -> int4 {
        self.size
    }
    /// Get the \e forced \e merge group (C++ `getMergeGroup`).
    pub fn get_merge_group(&self) -> int2 {
        if self.high.is_none() {
            if let Some(owner) = self.mapping.as_ref().and_then(|m| m.shared.as_ref()) {
                return self.mergegroup + owner.0.get().1;
            }
        }
        self.mergegroup
    }
    /// Get the defining op id, or `None` (C++ `getDef`).
    pub fn get_def(&self) -> Option<OpId> {
        self.def
    }
    /// Get all boolean attributes (C++ `getFlags`).
    pub fn get_flags(&self) -> uint4 {
        self.flags
    }
    /// Get the additional boolean attribute word (C++ `Varnode::addlflags`),
    /// used by the block-split clone (`CloneBlockOps::buildVarnodeOutput`).
    pub(crate) fn get_addlflags(&self) -> uint2 {
        self.addlflags
    }
    /// Get the Datatype (C++ `getType`).
    pub fn get_type(&self) -> &Rc<Datatype> {
        self.type_.get_or_init(|| Rc::new(Datatype::new(self.size, type_metatype::TYPE_UNKNOWN)))
    }
    /// C++ `Varnode::getTypeReadFacing(op)` (varnode.cc:658).  Generally just the
    /// Varnode's own data-type; for a \e union it would be the resolved field for
    /// the reading op.  Union mid-flow resolution (`needsResolution`/`findResolve`)
    /// is a deferred W8 surface, so when the type does not need resolution this is
    /// exactly `getType()` — faithful for the pointer/array/struct corpus (no
    /// unions). // STUB(W8 union findResolve)
    pub fn get_type_read_facing(&self, _op: OpId) -> &Rc<Datatype> {
        self.get_type()
    }
    /// C++ `Varnode::getTypeDefFacing()` (varnode.cc:645).  The def-facing analogue
    /// of [`get_type_read_facing`]; identical when the type does not need union
    /// resolution. // STUB(W8 union findResolve)
    pub fn get_type_def_facing(&self) -> &Rc<Datatype> {
        self.get_type()
    }
    /// If this has a data-type built out of separate pieces, return it (C++
    /// `Varnode::getStructuredType`, `varnode.cc:1156`).
    ///
    /// C++ first prefers a mapped `SymbolEntry`'s symbol type
    /// (`mapentry->getSymbol()->getType()`); the merged W3/W4 Varnode carries no
    /// `mapentry` link, so the partial-symbol arm is a documented stub — this
    /// returns the Varnode's own `type` when it `isPieceStructured()`, which is
    /// the full-Varnode case (a whole struct value flowing through a CONCAT tree).
    /// // STUB(W4): `mapentry->getSymbol()->getType()` partial path.
    pub fn get_structured_type(&self) -> Option<Rc<Datatype>> {
        let ct = self.get_type();
        if ct.is_piece_structured() {
            return Some(Rc::clone(ct));
        }
        None
    }
    /// Set the temporary Datatype used during type propagation (C++ `setTempType`).
    pub fn set_temp_type(&mut self, t: Rc<Datatype>) {
        self.temp_type = Some(t);
    }
    /// Get the temporary Datatype used during type propagation (C++ `getTempType`).
    /// `None` if no propagation pass has seeded a temp type yet.
    pub fn get_temp_type(&self) -> Option<&Rc<Datatype>> {
        self.temp_type.as_ref()
    }
    /// Get the creation index (C++ `getCreateIndex`).
    pub fn get_create_index(&self) -> uint4 {
        self.create_index
    }
    /// Iterate the descendant (reading) op ids (C++ `beginDescend`/`endDescend`).
    pub fn descend_iter(&self) -> impl Iterator<Item = OpId> + '_ {
        self.descend.iter().copied()
    }
    /// Number of descendants.
    pub fn num_descend(&self) -> usize {
        self.descend.len()
    }
    /// Monotonic structural dirty generation (see [`Varnode::dirty_gen`]).
    pub fn dirty_gen(&self) -> u64 {
        self.dirty_gen
    }
    /// Force a dirty-generation bump for a content change that does not move the
    /// descend list (opcode change or a non-root input rewrite).
    pub fn bump_dirty_gen(&mut self) {
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
    }
    /// Get the mask of consumed bits (C++ `getConsume`).
    pub fn get_consume(&self) -> uintb {
        self.consumed
    }
    /// Set the mask of consumed bits (C++ `setConsume`).  The mask gates far
    /// subvariable rules, so a real change advances the generation the
    /// rulecache/CSE memos validate against.
    pub fn set_consume(&mut self, val: uintb) {
        if self.consumed != val {
            self.consumed = val;
            self.dirty_gen = self.dirty_gen.wrapping_add(1);
        }
    }
    /// Get the mask of bits known to be zero (C++ `getNZMask`).
    pub fn get_nz_mask(&self) -> uintb {
        self.nzm
    }
    /// Set the non-zero mask (C++ writes `vn->nzm` directly during `calcNZMask`).
    /// The mask gates rules such as `RuleSubvarCompZero`, so a real change
    /// advances the generation the rulecache/CSE memos validate against.
    pub fn set_nz_mask(&mut self, nzm: uintb) {
        if self.nzm != nzm {
            self.nzm = nzm;
            self.dirty_gen = self.dirty_gen.wrapping_add(1);
        }
    }
    /// The high-level variable id, if any (C++ `getHigh`, sans the throw).
    pub fn get_high(&self) -> Option<HighVariableId> {
        self.high.or_else(|| self.mapping.as_ref()?.shared.as_ref().map(SharedHigh::high))
    }
    /// Borrow the Cover object, if one has been built (C++ `getCover`).  The
    /// C++ `getCover` returns the raw `cover` pointer; the lazy `updateCover`
    /// rebuild is driven separately by [`Funcdata`] (it needs the op/block graph
    /// — see [`Varnode::cover_rebuild`]).
    pub fn cover(&self) -> Option<&Cover> {
        self.mapping.as_ref()?.cover.as_ref()
    }
    /// Delete the Cover object (C++ `Varnode::clearCover`, `varnode.cc:244-251`).
    /// Used for dead Varnodes before full deletion.
    pub fn clear_cover(&mut self) {
        if let Some(mapping) = &mut self.mapping {
            mapping.cover = None;
            if mapping.kuna_symbol_entry.is_none() && mapping.shared.is_none() {
                self.mapping = None;
            }
        }
    }
    /// Is the cover-dirty flag set (C++ `(flags & Varnode::coverdirty) != 0`)?
    /// Distinct from the HighVariable `isCoverDirty`; this is the Varnode bit.
    pub fn is_cover_dirty_flag(&self) -> bool {
        (self.flags & varnode_flags::coverdirty) != 0
    }
    /// Clear the cover-dirty flag (the tail of `updateCover`).  Goes through
    /// `clear_flags` so any HighVariable notification stays consistent.
    pub fn clear_cover_dirty(&mut self) {
        self.clear_flags(varnode_flags::coverdirty);
    }
    /// Set the cover-dirty flag (C++ `setFlags(Varnode::coverdirty)`, the
    /// Merge data-flow-surgery notification that this Varnode's Cover is stale).
    pub fn mark_cover_dirty(&mut self) {
        self.set_flags(varnode_flags::coverdirty);
    }
    /// Mark this Varnode as `mapped | addrtied` (C++ `funcdata_varnode.cc:997`
    /// `fl = Varnode::mapped | Varnode::addrtied`): the effect of the local
    /// scope's `inScope` on a storage location that has a (recovered) Symbol /
    /// is the function's return register.  Used by the merge pass to protect the
    /// output register from absorbing un-tied inputs.
    pub fn mark_mapped_addr_tied(&mut self) {
        self.set_flags(varnode_flags::mapped | varnode_flags::addrtied);
    }
    /// Mark this Varnode as holding a spacebase (stack-pointer) value (C++
    /// `Varnode::setFlags(Varnode::spacebase)`, set by `Funcdata::spacebase`).
    pub fn set_spacebase(&mut self) {
        self.set_flags(varnode_flags::spacebase);
    }
    /// Set the given property bits (C++ `Varnode::setFlags`).  Public surface for
    /// `Funcdata::syncVarnodesWithSymbol`, which paints `mapped`/`addrtied`/
    /// `nolocalalias`/`addrforce` from the resolved Symbol.
    pub fn set_flags_pub(&mut self, fl: uint4) {
        self.set_flags(fl);
    }
    /// Clear the given property bits (C++ `Varnode::clearFlags`).  Companion to
    /// [`Self::set_flags_pub`] for `syncVarnodesWithSymbol`.
    pub fn clear_flags_pub(&mut self, fl: uint4) {
        self.clear_flags(fl);
    }
    /// Install a freshly-rebuilt Cover (the `cover->rebuild(this)` write-back of
    /// the cross-arena [`Funcdata`]-driven `updateCover`).
    pub fn set_cover(&mut self, c: Cover) {
        self.mapping.get_or_insert_with(Default::default).cover = Some(c);
    }
    /// Initialize a new Cover and set the dirty bit so `updateCover` rebuilds it
    /// (C++ `Varnode::calcCover`, `varnode.cc:254-263`).
    pub fn calc_cover(&mut self) {
        if self.has_cover() {
            self.set_cover(Cover::new());
            self.set_flags(varnode_flags::coverdirty);
        }
    }
    /// Rebuild the variable cover based on where \b this is defined and read
    /// (C++ `Varnode::updateCover`, `varnode.cc:233-241`).
    ///
    /// This is the cross-arena half of `getCover`: the C++ method calls
    /// `cover->rebuild(this)`, which walks the def/use graph.  The graph access
    /// is supplied by `ctx` (a [`CoverContext`], implemented by [`Funcdata`]).
    /// `self_id` is \b this Varnode's id (the `this` the rebuild traces from).
    /// This is \b only called by the Merge class which knows when to call it.
    pub fn update_cover(&mut self, ctx: &dyn CoverContext, self_id: VarnodeId) {
        if (self.flags & varnode_flags::coverdirty) != 0 {
            if self.has_cover() {
                if let Some(cover) = self.mapping.as_mut().and_then(|m| m.cover.as_mut()) {
                    cover.rebuild(ctx, self_id);
                }
            }
            self.clear_flags(varnode_flags::coverdirty);
        }
    }
    /// Set the HighVariable owning this Varnode (C++ `setHigh`).
    pub fn set_high(&mut self, tv: HighVariableId, mg: int2) {
        if self.high.is_none() {
            if let Some(m) = &mut self.mapping {
                m.shared = None;
                if m.cover.is_none() && m.kuna_symbol_entry.is_none() {
                    self.mapping = None;
                }
            }
        }
        self.high = Some(tv);
        self.mergegroup = mg;
    }

    /// The stored class is relative to the shift when this member joins.
    pub(crate) fn share_high(&mut self, owner: &SharedHigh, offset: int2) {
        self.mergegroup = self.get_merge_group() + offset - owner.0.get().1;
        self.high = None;
        let mapping = self.mapping.get_or_insert_with(Default::default);
        mapping.shared = Some(SharedHigh(Rc::clone(&owner.0)));
    }

    // --- Consume-list markers (dead-code algorithm) -----------------------

    /// C++ `isConsumeList`.
    pub fn is_consume_list(&self) -> bool {
        (self.addlflags & addl_flags::lisconsume) != 0
    }
    /// C++ `isConsumeVacuous`.
    pub fn is_consume_vacuous(&self) -> bool {
        (self.addlflags & addl_flags::vacconsume) != 0
    }
    /// C++ `setConsumeList`.
    pub fn set_consume_list(&mut self) {
        self.addlflags |= addl_flags::lisconsume;
    }
    /// C++ `setConsumeVacuous`.
    pub fn set_consume_vacuous(&mut self) {
        self.addlflags |= addl_flags::vacconsume;
    }
    /// C++ `clearConsumeList`.
    pub fn clear_consume_list(&mut self) {
        self.addlflags &= !addl_flags::lisconsume;
    }
    /// C++ `clearConsumeVacuous`.
    pub fn clear_consume_vacuous(&mut self) {
        self.addlflags &= !addl_flags::vacconsume;
    }
    /// (kuna) Does a load of a global this value was stored to read the value?
    pub fn is_global_load(&self) -> bool {
        (self.addlflags & addl_flags::global_load) != 0
    }
    /// (kuna) Record that a load of a global this value was stored to reads it.
    pub fn set_global_load(&mut self) {
        self.addlflags |= addl_flags::global_load;
    }
    /// (kuna `sitetypelock`) Was this Varnode's type lock applied by the
    /// per-call-site output type lock?
    pub fn is_site_locked(&self) -> bool {
        (self.addlflags & addl_flags::site_locked) != 0
    }
    /// (kuna `sitetypelock`) Mark that the per-call-site output type lock
    /// applied this Varnode's type lock.
    pub fn set_site_locked(&mut self) {
        self.addlflags |= addl_flags::site_locked;
    }
    /// (kuna `sitetypelock`) Clear the per-call-site lock marker (on retract).
    pub fn clear_site_locked(&mut self) {
        self.addlflags &= !addl_flags::site_locked;
    }

    // --- Boolean attribute predicates (C++ inline is*/has*) ---------------

    /// C++ `isAnnotation`.
    pub fn is_annotation(&self) -> bool {
        (self.flags & varnode_flags::annotation) != 0
    }
    /// C++ `isImplied`.
    pub fn is_implied(&self) -> bool {
        (self.flags & varnode_flags::implied) != 0
    }
    /// C++ `isExplicit`.
    pub fn is_explicit(&self) -> bool {
        (self.flags & varnode_flags::explict) != 0
    }
    /// C++ `isConstant`.
    pub fn is_constant(&self) -> bool {
        (self.flags & varnode_flags::constant) != 0
    }
    /// C++ `isFree`: not in SSA form (neither written nor input).
    pub fn is_free(&self) -> bool {
        (self.flags & (varnode_flags::written | varnode_flags::input)) == 0
    }
    /// C++ `isInput`.
    pub fn is_input(&self) -> bool {
        (self.flags & varnode_flags::input) != 0
    }
    /// C++ `isIllegalInput`.
    pub fn is_illegal_input(&self) -> bool {
        (self.flags & (varnode_flags::input | varnode_flags::directwrite)) == varnode_flags::input
    }
    /// C++ `isIndirectOnly`.
    pub fn is_indirect_only(&self) -> bool {
        (self.flags & varnode_flags::indirectonly) != 0
    }
    /// C++ `isExternalRef`.
    pub fn is_external_ref(&self) -> bool {
        (self.flags & varnode_flags::externref) != 0
    }
    /// C++ `hasActionProperty`.
    pub fn has_action_property(&self) -> bool {
        (self.flags & (varnode_flags::readonly | varnode_flags::volatil)) != 0
    }
    /// C++ `isReadOnly`.
    pub fn is_read_only(&self) -> bool {
        (self.flags & varnode_flags::readonly) != 0
    }
    /// C++ `isVolatile`.
    pub fn is_volatile(&self) -> bool {
        (self.flags & varnode_flags::volatil) != 0
    }
    /// C++ `isPersist`.
    pub fn is_persist(&self) -> bool {
        (self.flags & varnode_flags::persist) != 0
    }
    /// C++ `isDirectWrite`.
    pub fn is_direct_write(&self) -> bool {
        (self.flags & varnode_flags::directwrite) != 0
    }
    /// C++ `isAddrTied`.
    pub fn is_addr_tied(&self) -> bool {
        (self.flags & (varnode_flags::addrtied | varnode_flags::insert))
            == (varnode_flags::addrtied | varnode_flags::insert)
    }
    /// C++ `isAddrForce`.
    pub fn is_addr_force(&self) -> bool {
        (self.flags & varnode_flags::addrforce) != 0
    }
    /// C++ `isAutoLive`.
    pub fn is_auto_live(&self) -> bool {
        (self.flags & (varnode_flags::addrforce | varnode_flags::autolive_hold)) != 0
    }
    /// C++ `isAutoLiveHold`.
    pub fn is_auto_live_hold(&self) -> bool {
        (self.flags & varnode_flags::autolive_hold) != 0
    }
    /// C++ `isMapped`.
    pub fn is_mapped(&self) -> bool {
        (self.flags & varnode_flags::mapped) != 0
    }
    /// The owning Symbol of the bound dynamic SymbolEntry (C++ `getSymbolEntry()`
    /// presence test), or `None` if unbound.
    pub fn kuna_symbol_entry(&self) -> Option<crate::database::SymbolId> {
        self.mapping.as_ref()?.kuna_symbol_entry
    }
    /// Bind a dynamic SymbolEntry's owning Symbol to this Varnode (C++
    /// `setSymbolEntry`); also marks it `Varnode::mapped` exactly as the C++ does
    /// (`varnode.cc:448`).
    pub fn set_kuna_symbol_entry(&mut self, sym: crate::database::SymbolId) {
        self.mapping.get_or_insert_with(Default::default).kuna_symbol_entry = Some(sym);
        self.flags |= varnode_flags::mapped;
    }
    /// C++ `isUnaffected`.
    pub fn is_unaffected(&self) -> bool {
        (self.flags & varnode_flags::unaffected) != 0
    }
    /// C++ `isSpacebase`.
    pub fn is_spacebase(&self) -> bool {
        (self.flags & varnode_flags::spacebase) != 0
    }
    /// C++ `isReturnAddress`.
    pub fn is_return_address(&self) -> bool {
        (self.flags & varnode_flags::return_address) != 0
    }
    /// C++ `isProtoPartial`.
    pub fn is_proto_partial(&self) -> bool {
        (self.flags & varnode_flags::proto_partial) != 0
    }
    /// C++ `isPtrCheck`.
    pub fn is_ptr_check(&self) -> bool {
        (self.addlflags & addl_flags::ptrcheck) != 0
    }
    pub(crate) fn is_synthetic_literal(&self) -> bool {
        self.addlflags & addl_flags::synthetic_literal != 0
    }
    pub(crate) fn set_synthetic_literal(&mut self, value: bool) {
        if value { self.addlflags |= addl_flags::synthetic_literal; }
        else { self.addlflags &= !addl_flags::synthetic_literal; }
    }
    /// C++ `isPtrFlow`.
    pub fn is_ptr_flow(&self) -> bool {
        (self.addlflags & addl_flags::ptrflow) != 0
    }
    /// C++ `isSpacebasePlaceholder`.
    pub fn is_spacebase_placeholder(&self) -> bool {
        (self.addlflags & addl_flags::spacebase_placeholder) != 0
    }
    /// C++ `hasNoLocalAlias`.
    pub fn has_no_local_alias(&self) -> bool {
        (self.flags & varnode_flags::nolocalalias) != 0
    }
    /// C++ `isMark`.
    pub fn is_mark(&self) -> bool {
        (self.flags & varnode_flags::mark) != 0
    }
    /// C++ `isActiveHeritage`.
    pub fn is_active_heritage(&self) -> bool {
        (self.addlflags & addl_flags::activeheritage) != 0
    }
    /// C++ `isStackStore`.
    pub fn is_stack_store(&self) -> bool {
        (self.addlflags & addl_flags::stack_store) != 0
    }
    /// C++ `isLockedInput`.
    pub fn is_locked_input(&self) -> bool {
        (self.addlflags & addl_flags::locked_input) != 0
    }
    /// C++ `stopsUpPropagation`.
    pub fn stops_up_propagation(&self) -> bool {
        (self.addlflags & addl_flags::stop_uppropagation) != 0
    }
    /// C++ `hasImpliedField`.
    pub fn has_implied_field(&self) -> bool {
        (self.addlflags & addl_flags::has_implied_field) != 0
    }
    /// C++ `isIndirectZero`.
    pub fn is_indirect_zero(&self) -> bool {
        (self.flags & (varnode_flags::indirect_creation | varnode_flags::constant))
            == (varnode_flags::indirect_creation | varnode_flags::constant)
    }
    /// C++ `isExtraOut`.
    pub fn is_extra_out(&self) -> bool {
        (self.flags & (varnode_flags::indirect_creation | varnode_flags::addrtied))
            == varnode_flags::indirect_creation
    }
    /// C++ `isPrecisLo`.
    pub fn is_precis_lo(&self) -> bool {
        (self.flags & varnode_flags::precislo) != 0
    }
    /// C++ `isPrecisHi`.
    pub fn is_precis_hi(&self) -> bool {
        (self.flags & varnode_flags::precishi) != 0
    }
    /// C++ `isIncidentalCopy`.
    pub fn is_incidental_copy(&self) -> bool {
        (self.flags & varnode_flags::incidental_copy) != 0
    }
    /// C++ `isWriteMask`.
    pub fn is_write_mask(&self) -> bool {
        (self.addlflags & addl_flags::writemask) != 0
    }
    /// C++ `isUnsignedPrint`.
    pub fn is_unsigned_print(&self) -> bool {
        (self.addlflags & addl_flags::unsignedprint) != 0
    }
    /// C++ `isLongPrint`.
    pub fn is_long_print(&self) -> bool {
        (self.addlflags & addl_flags::longprint) != 0
    }
    /// C++ `isWritten`.
    pub fn is_written(&self) -> bool {
        (self.flags & varnode_flags::written) != 0
    }
    /// C++ `hasCover`.
    pub fn has_cover(&self) -> bool {
        (self.flags & (varnode_flags::constant | varnode_flags::annotation | varnode_flags::insert))
            == varnode_flags::insert
    }
    /// C++ `hasNoDescend`.
    #[inline]
    pub fn has_no_descend(&self) -> bool {
        self.descend.is_empty()
    }
    /// C++ `constantMatch`.
    pub fn constant_match(&self, val: uintb) -> bool {
        if !self.is_constant() {
            return false;
        }
        self.loc.get_offset() == val
    }
    /// C++ `isHeritageKnown`.
    pub fn is_heritage_known(&self) -> bool {
        (self.flags
            & (varnode_flags::insert | varnode_flags::constant | varnode_flags::annotation))
            != 0
    }
    /// C++ `isTypeLock`.
    pub fn is_type_lock(&self) -> bool {
        (self.flags & varnode_flags::typelock) != 0
    }
    /// C++ `isNameLock`.
    pub fn is_name_lock(&self) -> bool {
        (self.flags & varnode_flags::namelock) != 0
    }

    // --- Public flag mutators (C++ inline set*/clear*) --------------------

    /// C++ `setActiveHeritage`.
    pub fn set_active_heritage(&mut self) {
        self.addlflags |= addl_flags::activeheritage;
    }
    /// C++ `clearActiveHeritage`.
    pub fn clear_active_heritage(&mut self) {
        self.addlflags &= !addl_flags::activeheritage;
    }
    /// C++ `setMark`.
    pub fn set_mark(&mut self) {
        self.flags |= varnode_flags::mark;
    }
    /// C++ `clearMark`.
    pub fn clear_mark(&mut self) {
        self.flags &= !varnode_flags::mark;
    }
    /// C++ `setDirectWrite`.
    pub fn set_direct_write(&mut self) {
        self.flags |= varnode_flags::directwrite;
    }
    /// C++ `clearDirectWrite`.
    pub fn clear_direct_write(&mut self) {
        self.flags &= !varnode_flags::directwrite;
    }
    /// C++ `setReturnAddress`.
    pub fn set_return_address(&mut self) {
        self.flags |= varnode_flags::return_address;
    }
    /// C++ `clearReturnAddress`.
    pub fn clear_return_address(&mut self) {
        self.flags &= !varnode_flags::return_address;
    }
    /// C++ `setPtrCheck`.
    pub fn set_ptr_check(&mut self) {
        self.addlflags |= addl_flags::ptrcheck;
    }
    /// C++ `clearPtrCheck`.
    pub fn clear_ptr_check(&mut self) {
        self.addlflags &= !addl_flags::ptrcheck;
    }
    /// C++ `setPtrFlow`.
    pub fn set_ptr_flow(&mut self) {
        self.addlflags |= addl_flags::ptrflow;
    }
    /// C++ `clearPtrFlow`.
    pub fn clear_ptr_flow(&mut self) {
        self.addlflags &= !addl_flags::ptrflow;
    }
    /// C++ `setSpacebasePlaceholder`.
    pub fn set_spacebase_placeholder(&mut self) {
        self.addlflags |= addl_flags::spacebase_placeholder;
    }
    /// C++ `clearSpacebasePlaceholder`.
    pub fn clear_spacebase_placeholder(&mut self) {
        self.addlflags &= !addl_flags::spacebase_placeholder;
    }
    /// C++ `setWriteMask`.
    pub fn set_write_mask(&mut self) {
        self.addlflags |= addl_flags::writemask;
    }
    /// C++ `clearWriteMask`.
    pub fn clear_write_mask(&mut self) {
        self.addlflags &= !addl_flags::writemask;
    }
    /// C++ `setProtoPartial`.
    pub fn set_proto_partial(&mut self) {
        self.flags |= varnode_flags::proto_partial;
    }
    /// C++ `clearProtoPartial`.
    pub fn clear_proto_partial(&mut self) {
        self.flags &= !varnode_flags::proto_partial;
    }
    /// C++ `setUnsignedPrint`.
    pub fn set_unsigned_print(&mut self) {
        self.addlflags |= addl_flags::unsignedprint;
    }
    /// C++ `setLongPrint`.
    pub fn set_long_print(&mut self) {
        self.addlflags |= addl_flags::longprint;
    }
    /// C++ `setStopUpPropagation`.
    pub fn set_stop_up_propagation(&mut self) {
        self.addlflags |= addl_flags::stop_uppropagation;
    }
    /// C++ `clearStopUpPropagation`.
    pub fn clear_stop_up_propagation(&mut self) {
        self.addlflags &= !addl_flags::stop_uppropagation;
    }
    /// C++ `setImpliedField`.
    pub fn set_implied_field(&mut self) {
        self.addlflags |= addl_flags::has_implied_field;
    }
    /// C++ `setStackStore`.
    pub fn set_stack_store(&mut self) {
        self.addlflags |= addl_flags::stack_store;
    }
    /// C++ `setLockedInput`.
    pub fn set_locked_input(&mut self) {
        self.addlflags |= addl_flags::locked_input;
    }

    // --- Flag mutators routed through setFlags/clearFlags -----------------
    //
    // The C++ setFlags/clearFlags also notify the owning HighVariable
    // (`high->flagsDirty()`, and `high->coverDirty()` when the coverdirty bit
    // moves).  In the ADR 0001 arena model the HighVariable lives in
    // `Funcdata::high_bank`, a different arena the Varnode cannot reach from a
    // `&mut self` method, so the cross-arena notification is reconciled at the
    // Funcdata level: the `HighVariable` re-derives its inherited flags lazily
    // from the live member-Varnode flags (`HighVariable::update_flags`, gated on
    // its own `flagsdirty`), and the cover rebuild is driven by
    // `Funcdata::update_varnode_cover` / `HighVariableBank::cover_dirty`.  See
    // `docs/rust-port/losses.md` (W7 setFlags→high notification).  The exact bit
    // changes and the routing through these helpers are preserved.

    /// C++ `setFlags` (`varnode.cc:371`): set the bits.  The HighVariable
    /// `flagsDirty`/`coverDirty` notification is reconciled at the Funcdata level
    /// (see the block comment above) — STUB(W7).
    fn set_flags(&mut self, fl: uint4) {
        self.flags |= fl;
        //   -- STUB(W7): high lives in Funcdata::high_bank; reconciled there.
    }

    /// Copy the masked clone flags from a source Varnode onto `self`
    /// (C++ `CloneBlockOps::buildVarnodeOutput`, `funcdata_block.cc:1008-1016`):
    /// the boolean attribute subset that survives a block-split clone, plus the
    /// addl-flag subset.  `src_flags`/`src_addl` are the source's raw flag words.
    pub(crate) fn copy_clone_flags(&mut self, src_flags: uint4, src_addl: uint2) {
        let vflags = src_flags
            & (varnode_flags::externref
                | varnode_flags::volatil
                | varnode_flags::incidental_copy
                | varnode_flags::readonly
                | varnode_flags::persist
                | varnode_flags::addrtied
                | varnode_flags::addrforce
                | varnode_flags::nolocalalias
                | varnode_flags::spacebase
                | varnode_flags::indirect_creation
                | varnode_flags::return_address
                | varnode_flags::precislo
                | varnode_flags::precishi);
        self.set_flags(vflags);
        let aflags =
            src_addl & (addl_flags::writemask | addl_flags::ptrflow | addl_flags::stack_store | addl_flags::global_load);
        self.addlflags |= aflags;
    }

    /// C++ `clearFlags` (`varnode.cc:384`): clear the bits.  HighVariable
    /// notification reconciled at the Funcdata level — STUB(W7) (see set_flags).
    fn clear_flags(&mut self, fl: uint4) {
        self.flags &= !fl;
        // STUB(W7): HighVariable notification reconciled in Funcdata.
    }

    /// C++ `setUnaffected`.
    pub fn set_unaffected(&mut self) {
        self.set_flags(varnode_flags::unaffected);
    }
    /// Mark this Varnode as an \e annotation (C++ has no dedicated setter; the
    /// `Funcdata::newCodeRef`/`newVarnodeIop`/`newVarnodeCallSpecs` factories do
    /// `vn->setFlags(Varnode::annotation)` directly).  `set_flags` is private to
    /// this module, so this `pub(crate)` sliver is the single primitive the
    /// `funcdata_varnode` factories use to set the bit (LOSS-077 restoration).
    pub(crate) fn set_annotation(&mut self) {
        self.set_flags(varnode_flags::annotation);
    }
    /// Test helper: mark this Varnode as \e inserted (output of an op / input /
    /// constant), so `hasCover()` is true.  The C++ sets this through the
    /// xref/heritage paths (W3-op's `setInput`/`setDef`); the W7 cover tests need
    /// the bit set directly without the full xref dance.
    #[cfg(test)]
    pub(crate) fn set_insert_for_test(&mut self) {
        self.set_flags(varnode_flags::insert);
    }
    /// Test helper: mark this Varnode as an \e input (W7 cover tests).
    #[cfg(test)]
    pub(crate) fn set_input_for_test(&mut self) {
        self.set_input_flag();
    }
    /// C++ `setInput` (the private bank helper): mark as input + coverdirty.
    fn set_input_flag(&mut self) {
        self.set_flags(varnode_flags::input | varnode_flags::coverdirty);
    }
    /// C++ `setAddrForce`.
    pub fn set_addr_force(&mut self) {
        self.set_flags(varnode_flags::addrforce);
    }
    /// C++ `clearAddrForce`.
    pub fn clear_addr_force(&mut self) {
        self.clear_flags(varnode_flags::addrforce);
    }
    /// C++ `setImplied`.
    pub fn set_implied(&mut self) {
        self.set_flags(varnode_flags::implied);
    }
    /// C++ `clearImplied`.
    pub fn clear_implied(&mut self) {
        self.clear_flags(varnode_flags::implied);
    }
    /// C++ `setExplicit`.
    pub fn set_explicit(&mut self) {
        self.set_flags(varnode_flags::explict);
    }
    /// C++ `clearExplicit`.
    pub fn clear_explicit(&mut self) {
        self.clear_flags(varnode_flags::explict);
    }
    /// C++ `setPrecisLo`.
    pub fn set_precis_lo(&mut self) {
        self.set_flags(varnode_flags::precislo);
    }
    /// C++ `clearPrecisLo`.
    pub fn clear_precis_lo(&mut self) {
        self.clear_flags(varnode_flags::precislo);
    }
    /// C++ `setPrecisHi`.
    pub fn set_precis_hi(&mut self) {
        self.set_flags(varnode_flags::precishi);
    }
    /// C++ `clearPrecisHi`.
    pub fn clear_precis_hi(&mut self) {
        self.clear_flags(varnode_flags::precishi);
    }
    /// C++ `setAutoLiveHold` (note: direct bit set, not via setFlags).
    pub fn set_auto_live_hold(&mut self) {
        self.flags |= varnode_flags::autolive_hold;
    }
    /// C++ `clearAutoLiveHold`.
    pub fn clear_auto_live_hold(&mut self) {
        self.flags &= !varnode_flags::autolive_hold;
    }

    // --- def / descend management (the private bank-facing helpers) -------

    /// Directly change the defining op and set appropriate dirty bits
    /// (C++ `Varnode::setDef`, `varnode.cc:413`).
    fn set_def(&mut self, op: Option<OpId>) {
        self.def = op;
        if op.is_none() {
            self.set_flags(varnode_flags::coverdirty);
            self.clear_flags(varnode_flags::written);
        } else {
            self.set_flags(varnode_flags::coverdirty | varnode_flags::written);
        }
    }

    fn set_free(&mut self) {
        self.set_def(None);
        self.clear_flags(
            varnode_flags::insert | varnode_flags::input | varnode_flags::indirect_creation,
        );
    }

    /// Put a new operator in the descendant list and set the cover dirty flag
    /// (C++ `Varnode::addDescend`, `varnode.cc:330`).
    ///
    /// Returns an error if a free (non-spacebase) varnode would gain a second
    /// descendant (the C++ `LowlevelError`).
    fn add_descend(&mut self, op: OpId) -> KunaResult<()> {
        if self.is_free()
            && !self.is_spacebase()
            && !self.descend.is_empty()
            && self.get_space().get_type() != spacetype::IPTR_IOP
        {
            return Err(KunaError::lowlevel("Free varnode has multiple descendants"));
        }
        self.descend.push(op); // push_back
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
        self.set_flags(varnode_flags::coverdirty);
        Ok(())
    }

    /// Erase an operation from the descendant list and set cover dirty
    /// (C++ `Varnode::eraseDescend`, `varnode.cc:316`).
    ///
    /// Mirrors the C++ "find then erase" — the C++ loops until `*iter == op`
    /// and would walk off the end (UB) if `op` is absent; here that is a
    /// caught internal-invariant violation (panic per ADR 0004).
    fn erase_descend(&mut self, op: OpId) {
        let pos = self
            .descend
            .iter()
            .position(|&o| o == op)
            .expect("eraseDescend: op not in descend list (C++ would walk off the end)");
        self.descend.remove(pos);
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
        self.set_flags(varnode_flags::coverdirty);
    }

    /// Completely clear the descendant list (C++ `Varnode::destroyDescend`).
    fn destroy_descend(&mut self) {
        self.descend.clear();
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
    }

    // --- Geometry / comparison (no external-type dependencies) ------------

    /// Return containment info of another Varnode in \b this (C++ `contains`).
    ///
    /// Returns -1, 0, 1, 2, or 3 per the C++ contract (`varnode.cc:105`).
    pub fn contains(&self, op: &Varnode) -> int4 {
        if !same_space(&self.loc, &op.loc) {
            return 3;
        }
        if self.get_space().get_type() == spacetype::IPTR_CONSTANT {
            return 3;
        }
        let a = self.loc.get_offset();
        let b = op.loc.get_offset();
        if b < a {
            return -1;
        }
        // uintb arithmetic, int4 size sign-extended
        if b >= a.wadd(self.size as i64 as u64) {
            return 2;
        }
        if b.wadd(op.size as i64 as u64) > a.wadd(self.size as i64 as u64) {
            return 1;
        }
        0
    }

    /// Check whether the storage locations of two varnodes intersect
    /// (C++ `intersects(const Varnode&)`).
    pub fn intersects(&self, op: &Varnode) -> bool {
        self.intersects_range(&op.loc, op.size)
    }

    /// Check intersection against an Address range
    /// (C++ `intersects(const Address&,int4)`).
    pub fn intersects_range(&self, op2loc: &Address, op2size: int4) -> bool {
        if !same_space(&self.loc, op2loc) {
            return false;
        }
        if self.get_space().get_type() == spacetype::IPTR_CONSTANT {
            return false;
        }
        let a = self.loc.get_offset();
        let b = op2loc.get_offset();
        if b < a {
            if a >= b.wadd(op2size as i64 as u64) {
                return false;
            }
            return true;
        }
        if b >= a.wadd(self.size as i64 as u64) {
            return false;
        }
        true
    }

    /// Return 0, 1, or 2 for "no overlap", "partial overlap", "identical
    /// storage" (C++ `characterizeOverlap`).
    pub fn characterize_overlap(&self, op: &Varnode) -> int4 {
        if !same_space(&self.loc, &op.loc) {
            return 0;
        }
        let off = self.loc.get_offset();
        let opoff = op.loc.get_offset();
        if off == opoff {
            // Left sides match: either total match or partial
            if self.size == op.size {
                2
            } else {
                1
            }
        } else if off < opoff {
            // Test if this ends before op begins
            let thisright = off.wadd((self.size - 1) as i64 as u64);
            if thisright < opoff {
                0
            } else {
                1
            }
        } else {
            // Test if op ends before this begins
            let opright = opoff.wadd((op.size - 1) as i64 as u64);
            if opright < off {
                0
            } else {
                1
            }
        }
    }

    /// Return relative point of overlap between two Varnodes, or -1
    /// (C++ `overlap(const Varnode&)`).
    pub fn overlap(&self, op: &Varnode) -> int4 {
        if !self.loc.is_big_endian() {
            self.loc.overlap(0, &op.loc, op.size)
        } else {
            let over = self.loc.overlap(self.size - 1, &op.loc, op.size);
            if over != -1 {
                return op.size - 1 - over;
            }
            -1
        }
    }

    /// Return relative overlap, where the given Varnode may be in the \e join
    /// space (C++ `overlapJoin`).
    pub fn overlap_join(&self, op: &Varnode) -> KunaResult<int4> {
        if !self.loc.is_big_endian() {
            self.loc.overlap_join(0, &op.loc, op.size)
        } else {
            let over = self.loc.overlap_join(self.size - 1, &op.loc, op.size)?;
            if over != -1 {
                return Ok(op.size - 1 - over);
            }
            Ok(-1)
        }
    }

    /// Return relative point of overlap with an Address range, or -1
    /// (C++ `overlap(const Address&,int4)`).
    pub fn overlap_range(&self, op2loc: &Address, op2size: int4) -> int4 {
        if !self.loc.is_big_endian() {
            self.loc.overlap(0, op2loc, op2size)
        } else {
            let over = self.loc.overlap(self.size - 1, op2loc, op2size);
            if over != -1 {
                return op2size - 1 - over;
            }
            -1
        }
    }

    /// Does this Varnode hold a formal boolean value (C++ `isBooleanValue`)?
    ///
    /// Only the cases the W3 data-model can decide without an op/def graph are
    /// transcribed: the `useAnnotation` annotation case and the size-1 +
    /// `TYPE_BOOL` case.  The `def->code()` opcode test requires the PcodeOp
    /// graph (STUB(W3): op) and is deferred to the op-aware caller.
    pub fn is_boolean_value(&self, use_annotation: bool) -> bool {
        // STUB(W3): op — the isWritten() `def->code()==CPUI_...` branch needs the op graph
        if self.is_written() {
            return false; // op-graph branch deferred to the op-aware caller
        }
        if use_annotation && !self.is_free() {
            if (self.flags & (varnode_flags::input | varnode_flags::typelock))
                == (varnode_flags::input | varnode_flags::typelock)
            {
                return self.size == 1 && self.get_type().get_metatype() == type_metatype::TYPE_BOOL;
            }
        }
        false
    }

    // --- Datatype updates (only the dep-free parts) -----------------------

    /// Set the Datatype if not locked (C++ `updateType(Datatype*)`).
    /// Returns true if the Datatype changed.
    pub fn update_type(&mut self, ct: Rc<Datatype>) -> bool {
        // pointer identity
        if self.type_.get().is_some_and(|t| Rc::ptr_eq(t, &ct)) || self.is_type_lock() {
            return false;
        }
        self.type_ = ct.into();
        // STUB(W7): high->typeDirty() reconciled at the Funcdata level
        true
    }

    /// (Possibly) set the Datatype given lock/override restrictions
    /// (C++ `updateType(Datatype*,bool,bool)`).
    pub fn update_type_locked(&mut self, ct: Rc<Datatype>, mut lock: bool, over: bool) -> bool {
        if ct.get_metatype() == type_metatype::TYPE_UNKNOWN {
            lock = false; // Unknown data type is ALWAYS unlocked
        }
        if self.is_type_lock() && !over {
            return false;
        }
        if self.type_.get().is_some_and(|t| Rc::ptr_eq(t, &ct)) && (self.is_type_lock() == lock) {
            return false;
        }
        self.flags &= !varnode_flags::typelock;
        if lock {
            self.flags |= varnode_flags::typelock;
        }
        self.type_ = ct.into();
        // STUB(W7): high->typeDirty() reconciled at the Funcdata level
        true
    }

    /// Copy the data-type (and type/name lock flags) from another Varnode's
    /// pre-read `(type, flags)` (C++ `Varnode::copySymbol`, varnode.cc:512 — the
    /// fields are pulled out by the caller so the source and destination can be
    /// borrowed from the same Varnode bank).  The `mapentry`/Symbol copy
    /// and the `high->setSymbol`/`typeDirty` notifications are the W4/W7 STUBs
    /// (the merged tree carries no `mapentry` link); the data-type and lock-flag
    /// copy is the part needed when a transform synthesizes a replacement
    /// constant that must keep the original's typing (e.g. `ActionPresentCompareForm`
    /// restoring `V <= c` from the canonical `V < c+1`, where the original
    /// constant was typed `int1`/enum by inference and the fresh constant would
    /// otherwise be `TYPE_UNKNOWN`).
    pub fn copy_symbol_fields(&mut self, src_type: Rc<Datatype>, src_flags: uint4) {
        self.type_ = src_type.into(); // Copy any type
        // mapentry = vn->mapentry;  -- STUB(W4): no mapentry link in the merged tree
        self.flags &= !(varnode_flags::typelock | varnode_flags::namelock);
        self.flags |= (varnode_flags::typelock | varnode_flags::namelock) & src_flags;
        //   -- STUB(W7): high typeDirty / setSymbol notification
    }
}

/// Compare the spaces of two addresses by raw pointer identity, as the C++
/// `loc.getSpace() != op.loc.getSpace()` does.  Two invalid (null-space)
/// addresses compare equal (both null).
fn same_space(a: &Address, b: &Address) -> bool {
    match (a.get_space(), b.get_space()) {
        (Some(x), Some(y)) => Rc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// VarnodeBank
// ---------------------------------------------------------------------------

/// A container for Varnode objects from a specific function (C++
/// `class VarnodeBank`).
///
/// The bank owns the [`VarnodeId`]-keyed slotmap arena (ADR 0001) and the two
/// ordering trees (ADR 0002).  The C++ `searchvn` template-varnode trick is
/// replaced by *constructed bound keys* in the range queries; no mutable
/// search node is needed.
///
/// Tree keys copy the address and sequence-number ordering fields. Exact
/// definition lookups use a caller-provided accessor for the live op identity.
pub struct VarnodeBank {
    /// Shared with the op bank while a low-bit proof is valid.
    pub(crate) low_bit_input: Option<Rc<VarnodeId>>,
    /// Base for unique addresses (C++ `uniqbase`)
    uniqbase: uintm,
    /// Counter for generating unique offsets (C++ `uniqid`)
    uniqid: uintm,
    /// Number of varnodes created (C++ `create_index`)
    create_index: uint4,
    /// The varnode arena (ADR 0001): the bank owns the store
    arena: Arena<VarnodeId, Varnode>,
    /// Varnodes sorted by location then def (C++ `loc_tree`)
    loc_tree: BTreeMap<LocKey, VarnodeId>,
    /// The input prefix of the C++ `def_tree`, used throughout recovery.
    inputs: BTreeMap<DefKey, VarnodeId>,
    /// Its written suffix, first needed late in the native schedule.
    writes: OnceCell<BTreeMap<DefKey, VarnodeId>>,
    /// The unique space, cached at construction (C++ `uniq_space`)
    uniq_space: Rc<AddrSpace>,
    /// HighVariables whose member's Cover went stale since the last drain
    /// (C++ `Varnode::setFlags` forwarding `coverdirty` to `high->coverDirty()`).
    cover_dirty_highs: Vec<HighVariableId>,
}

/// Op identity and sequence number supplied by `Funcdata` when a Varnode
/// becomes written. The bank can build its keys without borrowing the op arena.
#[derive(Debug, Clone)]
pub struct DefOpInfo {
    /// The op's id (stored as the varnode's `def`).
    pub id: OpId,
    /// The op's `SeqNum` (C++ `op->getSeqNum()`), used by both comparators.
    pub seqnum: SeqNum,
}

/// Rewire reads when the bank unifies equivalent Varnodes. The callback's
/// caller owns the op arena; the bank supplies the old and retained ids.
pub type ReplaceReads<'a> =
    dyn FnMut(&mut VarnodeBank, VarnodeId, VarnodeId) -> KunaResult<()> + 'a;

impl VarnodeBank {
    /// Construct the bank with the caller's analysis unique-space start.
    /// Fails if the address-space manager has no unique space.
    pub fn new(manage: &AddrSpaceManager, uniq_start: uintm) -> KunaResult<VarnodeBank> {
        let uniq_space = manage
            .get_unique_space()
            .ok_or_else(|| KunaError::lowlevel("VarnodeBank: no unique space registered"))?;
        let uniq_space = Rc::clone(uniq_space);
        Ok(VarnodeBank {
            low_bit_input: None,
            uniqbase: uniq_start,
            uniqid: uniq_start,
            create_index: 0,
            arena: Arena::with_key(),
            loc_tree: BTreeMap::new(),
            inputs: BTreeMap::new(),
            writes: OnceCell::new(),
            uniq_space,
            cover_dirty_highs: Vec::new(),
        })
    }

    /// Record that `vn`'s Cover went stale, for its HighVariable if it has one.
    fn note_cover_dirty(&mut self, vn: VarnodeId) {
        if let Some(h) = self.arena[vn].get_high() {
            self.cover_dirty_highs.push(h);
        }
    }

    /// The HighVariables noted by [`Self::note_cover_dirty`] since the last call.
    pub fn take_cover_dirty_highs(&mut self) -> Vec<HighVariableId> {
        std::mem::take(&mut self.cover_dirty_highs)
    }

    /// Clear out all Varnodes and reset counters (C++ `clear`).
    pub fn clear(&mut self) {
        self.arena.clear();
        self.low_bit_input = None;
        self.loc_tree.clear();
        self.inputs.clear();
        self.writes.take();
        self.uniqid = self.uniqbase; // Reset counter to base value
        self.create_index = 0; // Reset varnode creation index
        self.cover_dirty_highs.clear();
    }

    /// The base for unique addresses (C++ `uniqbase`).  Used when building a
    /// partial-clone Funcdata for jump-table recovery, which reuses the source's
    /// analysis unique-start.
    pub fn get_uniqbase(&self) -> uintm {
        self.uniqbase
    }

    /// Number of Varnodes (C++ `numVarnodes`).
    pub fn num_varnodes(&self) -> int4 {
        self.loc_tree.len() as int4
    }

    /// The next creation index to be assigned (C++ `getCreateIndex`).
    pub fn get_create_index(&self) -> uint4 {
        self.create_index
    }

    /// Borrow a Varnode by id.
    #[inline(always)]
    pub fn get(&self, id: VarnodeId) -> Option<&Varnode> {
        rc_read_note(id);
        self.arena.get(id)
    }
    /// Mutably borrow a Varnode by id.
    #[inline(always)]
    pub fn get_mut(&mut self, id: VarnodeId) -> Option<&mut Varnode> {
        rc_read_note(id);
        self.low_bit_input = None;
        self.arena.get_mut(id)
    }

    /// Subvariable trace marks never change a value or its definition.
    pub(crate) fn set_trace_mark(&mut self, id: VarnodeId) {
        self.arena[id].set_mark();
    }

    pub(crate) fn clear_trace_mark(&mut self, id: VarnodeId) {
        if let Some(v) = self.arena.get_mut(id) {
            v.clear_mark();
        }
    }

    /// Create a \e free Varnode in the location tree (C++ `create`).
    pub fn create(&mut self, s: int4, m: Address, ct: Rc<Datatype>) -> VarnodeId {
        let index = self.reserve_create_index(1);
        self.create_reserved(s, m, ct, index)
    }

    /// Take `n` creation indices for Varnodes that are not built now, so the
    /// Varnodes created after keep the indices they would otherwise have.
    /// Returns the first.
    pub fn reserve_create_index(&mut self, n: uint4) -> uint4 {
        let first = self.create_index;
        self.create_index = self.create_index.wadd(n);
        first
    }

    /// Create a free Varnode with a creation index taken by
    /// [`Self::reserve_create_index`].
    pub fn create_reserved(&mut self, s: int4, m: Address, ct: Rc<Datatype>, index: uint4) -> VarnodeId {
        let lk = LocKey::new(
            AddrKey::of(&m),
            s,
            flag_class_of(0),
            SeqKey { uniq: index, ..SeqKey::default() },
        );
        let mut vn = Varnode::new(s, m, ct);
        vn.create_index = index;
        let id = self.arena.insert(vn);
        // Frees can always be inserted without duplication.
        self.arena[id].lociter = Some(IndexedDef::Free);
        self.loc_tree.insert(lk, id);
        id
    }

    /// Create a temporary varnode in the unique space (C++ `createUnique`).
    pub fn create_unique(&mut self, s: int4, ct: Rc<Datatype>) -> VarnodeId {
        let addr = self.reserve_unique(s);
        self.create(s, addr, ct)
    }

    pub(crate) fn reserve_unique(&mut self, size: int4) -> Address {
        let addr = Address::new(Rc::clone(&self.uniq_space), self.uniqid as u64);
        self.uniqid = self.uniqid.wadd(size as uintm);
        addr
    }

    /// Remove the exact keys installed on the last insertion.
    fn unindex(&mut self, vn: VarnodeId) -> LocKey {
        self.low_bit_input = None;
        let v = &mut self.arena[vn];
        let indexed = v.lociter.take().expect("unindex: missing lociter");
        let lk = indexed.loc_key(v);
        self.loc_tree.remove(&lk);
        if indexed != IndexedDef::Free {
            let key = DefKey::from(lk);
            if key < DefKey::first_write() {
                self.inputs.remove(&key);
            } else if let Some(tree) = self.writes.get_mut() {
                tree.remove(&key);
            }
        }
        lk
    }

    /// Check deletion eligibility before any cross-bank cleanup.
    pub(crate) fn check_destroy(&self, vn: VarnodeId) -> KunaResult<()> {
        let v = &self.arena[vn];
        if v.def.is_some() || !v.has_no_descend() {
            return Err(KunaError::lowlevel("Deleting integrated varnode"));
        }
        Ok(())
    }

    /// Remove a Varnode from the container and reclaim it (C++ `destroy`).
    pub fn destroy(&mut self, vn: VarnodeId) -> KunaResult<()> {
        self.check_destroy(vn)?;
        self.unindex(vn);
        self.arena.remove(vn);
        Ok(())
    }

    /// Insert an input or written Varnode into both trees, unifying with an
    /// equivalent existing Varnode if present (C++ `xref`, `varnode.cc:1310`).
    ///
    /// If the loc tree already contains an equivalent varnode, the existing one
    /// is kept: `replace_reads` patches every op reading `vn` onto it, `vn` is
    /// removed from the arena, and the existing id is returned.  Otherwise the
    /// varnode is freshly inserted, marked `insert`, and added to the def tree.
    fn xref(
        &mut self,
        vn: VarnodeId,
        lk: LocKey,
        replace_reads: &mut ReplaceReads,
    ) -> KunaResult<VarnodeId> {
        use std::collections::btree_map::Entry;
        // One descent, not two: the lookup and the insertion are the same
        // search.  The `insert` flag set below is outside the (input|written)
        // mask, so it does not change the loc/def keys and the entry placed
        // here is the one the flagged Varnode belongs at.
        let existing = match self.loc_tree.entry(lk) {
            Entry::Occupied(e) => Some(*e.get()),
            Entry::Vacant(e) => {
                e.insert(vn);
                None
            }
        };
        if let Some(othervn) = existing {
            // Set already contains this varnode.
            replace_reads(self, vn, othervn)?; // Patch ops using the old varnode
            self.arena.remove(vn); // delete vn
            return Ok(othervn);
        }
        self.arena[vn].set_flags(varnode_flags::insert);
        self.arena[vn].lociter = Some(match lk.flag_class().raw() {
            varnode_flags::input => IndexedDef::Input,
            varnode_flags::written => IndexedDef::Written { pc: lk.seqnum.pc, uniq: lk.seqnum.uniq },
            _ => unreachable!("xref only indexes inputs and writes"),
        });
        let dk = DefKey::from(lk);
        if dk < DefKey::first_write() {
            self.inputs.insert(dk, vn);
        } else if let Some(tree) = self.writes.get_mut() {
            tree.insert(dk, vn);
        }
        Ok(vn)
    }

    /// Define a Varnode as an input formally (C++ `setInput`).
    pub fn set_input(
        &mut self,
        vn: VarnodeId,
        replace_reads: &mut ReplaceReads,
    ) -> KunaResult<VarnodeId> {
        let v = &self.arena[vn];
        if !v.is_free() {
            return Err(KunaError::lowlevel("Making input out of varnode which is not free"));
        }
        if v.is_constant() {
            return Err(KunaError::lowlevel("Making input out of constant varnode"));
        }
        // Erase the previous ordering snapshot.
        let lk = self.unindex(vn);
        self.arena[vn].set_input_flag(); // Set the input flag
        // A free Varnode has no defining op, so its def sequence is the null one.
        let lk = lk.with_class(flag_class_of(varnode_flags::input), SeqKey::default());
        self.xref(vn, lk, replace_reads)
    }

    /// Change a Varnode to be defined by the given op (C++ `setDef`).
    ///
    /// `def` carries the op id and its `SeqNum` (the comparator's def order).
    /// The error addresses in the C++ are rendered with the op address (the
    /// op-address accessor is STUB(W3)); the error condition is identical.
    pub fn set_def(
        &mut self,
        vn: VarnodeId,
        def: DefOpInfo,
        replace_reads: &mut ReplaceReads,
    ) -> KunaResult<VarnodeId> {
        let v = &self.arena[vn];
        if !v.is_free() {
            return Err(KunaError::lowlevel("Defining varnode which is not free"));
        }
        if v.is_constant() {
            return Err(KunaError::lowlevel("Assignment to constant"));
        }
        let lk = self.unindex(vn);
        self.arena[vn].set_def(Some(def.id)); // Change the varnode to be defined
        self.note_cover_dirty(vn);
        let seqnum = SeqKey::of(&def.seqnum);
        let lk = lk.with_class(flag_class_of(varnode_flags::written), seqnum);
        self.xref(vn, lk, replace_reads)
    }

    /// Convert a Varnode to be \e free (C++ `makeFree`).
    pub fn make_free(&mut self, vn: VarnodeId) {
        let lk = self.unindex(vn);

        self.arena[vn].set_free();
        self.note_cover_dirty(vn);

        // Re-insert as free varnode.
        let seqnum = SeqKey { uniq: self.arena[vn].create_index, ..SeqKey::default() };
        let lk = lk.with_class(flag_class_of(0), seqnum);
        self.arena[vn].lociter = Some(IndexedDef::Free);
        self.loc_tree.insert(lk, vn);
    }

    /// Clear a definition for immediate destruction, retaining the indexed key.
    /// Teardown must not query either index before calling `destroy`.
    pub(crate) fn make_free_for_destroy(&mut self, vn: VarnodeId) {
        self.low_bit_input = None;
        let v = &mut self.arena[vn];
        v.lociter.as_ref().expect("make_free: missing lociter");
        v.set_free();
    }

    /// Create a Varnode already in the def tree as if it were the output of the
    /// given op (C++ `createDef`).
    pub fn create_def(
        &mut self,
        s: int4,
        m: Address,
        ct: Rc<Datatype>,
        def: DefOpInfo,
        replace_reads: &mut ReplaceReads,
    ) -> KunaResult<VarnodeId> {
        let lk = LocKey::new(
            AddrKey::of(&m),
            s,
            flag_class_of(varnode_flags::written),
            SeqKey::of(&def.seqnum),
        );
        let mut vn = Varnode::new(s, m, ct);
        vn.create_index = self.create_index;
        self.create_index = self.create_index.wadd(1);
        vn.set_def(Some(def.id));
        let id = self.arena.insert(vn);
        self.xref(id, lk, replace_reads)
    }

    /// Create a unique Varnode as output of the given op (C++ `createDefUnique`).
    pub fn create_def_unique(
        &mut self,
        s: int4,
        ct: Rc<Datatype>,
        def: DefOpInfo,
        replace_reads: &mut ReplaceReads,
    ) -> KunaResult<VarnodeId> {
        let addr = Address::new(Rc::clone(&self.uniq_space), self.uniqid as u64);
        self.uniqid = self.uniqid.wadd(s as uintm);
        self.create_def(s, addr, ct, def, replace_reads)
    }

    // --- descend manipulation routed through the bank ---------------------

    /// Add `op` to `vn`'s descend list (C++ `vn->addDescend(op)`).
    pub fn add_descend(&mut self, vn: VarnodeId, op: OpId) -> KunaResult<()> {
        self.arena[vn].add_descend(op)?;
        self.note_cover_dirty(vn);
        Ok(())
    }
    /// Erase `op` from `vn`'s descend list (C++ `vn->eraseDescend(op)`).
    pub fn erase_descend(&mut self, vn: VarnodeId, op: OpId) {
        self.arena[vn].erase_descend(op);
        self.note_cover_dirty(vn);
    }
    /// Clear `vn`'s descend list entirely (C++ `vn->destroyDescend()`).
    pub fn destroy_descend(&mut self, vn: VarnodeId) {
        self.arena[vn].destroy_descend();
    }
    /// Read a varnode's structural dirty generation.
    pub fn dirty_gen(&self, vn: VarnodeId) -> u64 {
        self.arena[vn].dirty_gen()
    }
    /// Bump a varnode's structural dirty generation (content-only change).
    pub fn bump_dirty_gen(&mut self, vn: VarnodeId) {
        self.arena[vn].bump_dirty_gen();
    }

    // --- Iteration & lookup ----------------------------------------------

    /// Indexed members in arena order. Only for order-independent sweeps.
    pub(crate) fn iter_unordered(&self) -> impl Iterator<Item = (VarnodeId, &Varnode)> {
        self.arena.iter().filter(|(_, v)| v.lociter.is_some())
    }

    /// Iterate all varnode ids in location order (C++ `beginLoc()`..`endLoc()`).
    pub fn iter_loc(&self) -> impl Iterator<Item = VarnodeId> + '_ {
        self.loc_tree.values().copied()
    }

    /// The location-ordered run for a space index, including its last byte.
    /// Frame analysis matches by index even across distinct space objects.
    pub(crate) fn iter_loc_space(&self, space: &Rc<AddrSpace>) -> impl Iterator<Item = VarnodeId> + '_ {
        let addr = AddrKey::of(&Address::new(Rc::clone(space), 0));
        let first = LocKey::new(
            addr,
            int4::MIN,
            flag_class_of(varnode_flags::input),
            SeqKey::of(&SeqNum::default()),
        );
        self.loc_tree
            .range(first..)
            .take_while(move |(k, _)| k.addr.space == addr.space)
            .map(|(_, &id)| id)
    }

    /// Iterate the location set over the half-open address window
    /// `[start, end)` within `start`'s space (C++
    /// `[beginLoc(start), endLoc(end))`, used by
    /// `ActionInferTypes::propagateRef`, coreaction.cc:5480).
    ///
    /// The C++ pair brackets exactly the Varnodes whose storage address lies in
    /// `[start, end)` of the same space (the comparator orders by address first);
    /// this constructs the same lower-bound keys over `loc_tree`.  When `end`
    /// wraps below `start` the window runs to the end of the space (the C++
    /// `endaddr.getOffset() < off` arm picks `endLoc(space)`).
    pub fn iter_loc_addr_range(
        &self,
        start: &Address,
        end: &Address,
    ) -> impl Iterator<Item = VarnodeId> + '_ {
        let space_index = start.get_space().map(|s| s.get_index());
        let begin = LocProbe::Lower(LocKey::new(
            AddrKey::of(start),
            0,
            flag_class_of(varnode_flags::input),
            SeqKey::of(&(SeqNum::default())),
        ));
        let finish = if end.get_offset() < start.get_offset() {
            LocProbe::End
        } else {
            LocProbe::Lower(LocKey::new(
                AddrKey::of(end),
                0,
                flag_class_of(varnode_flags::input),
                SeqKey::of(&(SeqNum::default())),
            ))
        };
        self.iter_loc_probe(begin, finish).take_while(move |&id| {
            self.arena[id].get_addr().get_space().map(|s| s.get_index()) == space_index
        })
    }

    /// Iterate all varnode ids in definition order (C++ `beginDef()`..`endDef()`).
    pub fn iter_def(&self) -> impl Iterator<Item = VarnodeId> + '_ {
        self.iter_def_probe(DefProbe::Begin, DefProbe::End)
    }

    /// Iterate varnode ids whose location lies in `[start, end)` of the loc
    /// tree, where the bounds are constructed [`LocProbe`]s.
    fn iter_loc_probe(
        &self,
        start: LocProbe,
        end: LocProbe,
    ) -> impl Iterator<Item = VarnodeId> + '_ {
        self.loc_tree.range((start.into_start(), end.into_end())).map(|(_, &id)| id)
    }

    /// Find a Varnode given its (loc,size) and the address/seqnum where it is
    /// defined (C++ `find`).
    ///
    /// `uniq == None` means "don't care about uniq" (the C++ `~0` sentinel).
    /// `def_addr_time` maps an `OpId` to its `(getAddr, getTime)` (STUB(W3):
    /// op), used to confirm the candidate's defining op matches `pc`/`uniq`.
    pub fn find(
        &self,
        s: int4,
        loc: &Address,
        pc: &Address,
        uniq: Option<uintm>,
        def_addr_time: &dyn Fn(OpId) -> (Address, uintm),
    ) -> Option<VarnodeId> {
        for id in self.iter_loc_probe(self.begin_loc_pc(s, loc, pc, uniq), LocProbe::End) {
            let vn = &self.arena[id];
            if vn.size != s {
                break;
            }
            if &vn.loc != loc {
                break;
            }
            if let Some(op) = vn.def {
                let (op_addr, op_time) = def_addr_time(op);
                if &op_addr == pc {
                    match uniq {
                        None => return Some(id),
                        Some(u) if op_time == u => return Some(id),
                        _ => {}
                    }
                }
            }
        }
        None
    }

    /// Find an input Varnode of the given size and address (C++ `findInput`).
    pub fn find_input(&self, s: int4, loc: &Address) -> Option<VarnodeId> {
        let begin = self.begin_loc_flag(s, loc, varnode_flags::input);
        if let Some(id) = self.iter_loc_probe(begin, LocProbe::End).next() {
            let vn = &self.arena[id];
            if vn.is_input() && vn.size == s && &vn.loc == loc {
                return Some(id);
            }
        }
        None
    }

    // --- begin/end loc probe construction (the searchvn template family) --
    //
    // Each helper builds the exact LocKey the C++ assigns to `searchvn` and
    // names the C++ operation (lower/upper-bound) as a [`LocProbe`]; the
    // position-dependent Rust `Bound` conversion happens in `iter_loc_probe`
    // (`Probe::into_start`/`into_end`).  This keeps the start-vs-end membership
    // exactly as the C++ half-open `[iter1, iter2)` semantics demand.
    //
    // NOTE on the `input`-class bounds: the C++ `searchvn` is a *size-0 input*
    // template (`searchvn.flags = Varnode::input`).  For the input class the
    // bounds set `searchvn.size = s` but leave the flag class at `input` — so
    // the constructed bound key uses flag class `input` (raw 0x08).  A real
    // input varnode also carries the `insert` bit, but `insert` is outside the
    // `(input|written)` mask the comparator reads, so the key's flag class is
    // exactly `input`.

    /// `beginLoc(int4 s,const Address &addr,uint4 fl)` (`varnode.cc:1664`).
    fn begin_loc_flag(&self, s: int4, addr: &Address, fl: uint4) -> LocProbe {
        if fl == varnode_flags::input {
            // searchvn{size=s, loc=addr, flags=input} ; lower_bound
            return LocProbe::Lower(LocKey::new(
                AddrKey::of(addr),
                s,
                flag_class_of(varnode_flags::input),
                SeqKey::of(&(SeqNum::default())),
            ));
        }
        if fl == varnode_flags::written {
            // searchvn{size=s, loc=addr, flags=written, def=&searchop(minimal seq)} ; lower_bound
            return LocProbe::Lower(LocKey::new(
                AddrKey::of(addr),
                s,
                flag_class_of(varnode_flags::written),
                SeqKey::of(&(SeqNum::new_extreme(mach_extreme::m_minimal))),
            ));
        }
        // fl == 0 (free): searchvn{size=s, loc=addr, flags=written, def=&searchop(maximal seq)} ; upper_bound
        LocProbe::Upper(LocKey::new(
            AddrKey::of(addr),
            s,
            flag_class_of(varnode_flags::written),
            SeqKey::of(&(SeqNum::new_extreme(mach_extreme::m_maximal))),
        ))
    }

    /// `endLoc(int4 s,const Address &addr,uint4 fl)` (`varnode.cc:1712`).
    fn end_loc_flag(&self, s: int4, addr: &Address, fl: uint4) -> LocProbe {
        if fl == varnode_flags::written {
            // searchvn{loc=addr, size=s, flags=written, def=&searchop(maximal seq)} ; upper_bound
            return LocProbe::Upper(LocKey::new(
                AddrKey::of(addr),
                s,
                flag_class_of(varnode_flags::written),
                SeqKey::of(&(SeqNum::new_extreme(mach_extreme::m_maximal))),
            ));
        }
        if fl == varnode_flags::input {
            // searchvn{loc=addr, size=s, flags=input} ; upper_bound
            return LocProbe::Upper(LocKey::new(
                AddrKey::of(addr),
                s,
                flag_class_of(varnode_flags::input),
                SeqKey::of(&(SeqNum::default())),
            ));
        }
        // fl == 0 (free): searchvn{loc=addr, size=s+1, flags=input} ; lower_bound
        LocProbe::Lower(LocKey::new(
            AddrKey::of(addr),
            s + 1,
            flag_class_of(varnode_flags::input),
            SeqKey::of(&(SeqNum::default())),
        ))
    }

    /// `beginLoc(int4 s,const Address &addr,const Address &pc,uintm uniq)`
    /// (`varnode.cc:1751`).
    fn begin_loc_pc(&self, s: int4, addr: &Address, pc: &Address, uniq: Option<uintm>) -> LocProbe {
        // find earliest
        let u = uniq.unwrap_or(0);
        // searchvn{size=s, loc=addr, flags=written, def=&searchop(pc,u)} ; lower_bound
        LocProbe::Lower(LocKey::new(
            AddrKey::of(addr),
            s,
            flag_class_of(varnode_flags::written),
            SeqKey::of(&(SeqNum::new(pc.clone(), u))),
        ))
    }

    /// `endLoc(int4 s,const Address &addr,const Address &pc,uintm uniq)`
    /// (`varnode.cc:1781`).
    fn end_loc_pc(&self, s: int4, addr: &Address, pc: &Address, uniq: uintm) -> LocProbe {
        // (the C++ does NOT remap ~0 here) ; upper_bound
        LocProbe::Upper(LocKey::new(
            AddrKey::of(addr),
            s,
            flag_class_of(varnode_flags::written),
            SeqKey::of(&(SeqNum::new(pc.clone(), uniq))),
        ))
    }

    // --- Public location range queries (the beginLoc/endLoc overloads) -----

    /// Varnode ids in the given address space, in location order (C++
    /// `beginLoc(AddrSpace*)`..`endLoc(AddrSpace*)`, `varnode.cc:1579`).
    ///
    /// The C++ bounds the range with `Address(space,0)` /
    /// `Address(getNextSpaceInOrder(space),0)`.  Because the loc-tree orders by
    /// address (space index first), every Varnode of a space is contiguous;
    /// this collects from `Address(space,0)` and stops at the first Varnode in a
    /// different space — equivalent without needing the `AddrSpacePtr`
    /// next-space-or-Max endpoint.
    pub fn loc_space_ids(&self, space: &Rc<AddrSpace>) -> Vec<VarnodeId> {
        let begin = Address::new(Rc::clone(space), 0);
        let lo = LocProbe::Lower(LocKey::new(
            AddrKey::of(&begin),
            0,
            flag_class_of(varnode_flags::input),
            SeqKey::of(&(SeqNum::default())),
        ));
        let mut out = Vec::new();
        for id in self.iter_loc_probe(lo, LocProbe::End) {
            if !Rc::ptr_eq(self.arena[id].get_space(), space) {
                break;
            }
            out.push(id);
        }
        out
    }

    /// Varnode ids of a given size and starting address in location order
    /// (C++ `beginLoc(int4,const Address&)`..`endLoc(int4,const Address&)`).
    pub fn iter_loc_size_addr(
        &self,
        s: int4,
        addr: &Address,
    ) -> impl Iterator<Item = VarnodeId> + '_ {
        // beginLoc: searchvn{size=s, loc=addr} ; lower_bound  (flag = input)
        let begin = LocProbe::Lower(LocKey::new(
            AddrKey::of(addr),
            s,
            flag_class_of(varnode_flags::input),
            SeqKey::of(&(SeqNum::default())),
        ));
        // endLoc: searchvn{size=s+1, loc=addr} ; lower_bound
        let end = LocProbe::Lower(LocKey::new(
            AddrKey::of(addr),
            s + 1,
            flag_class_of(varnode_flags::input),
            SeqKey::of(&(SeqNum::default())),
        ));
        self.iter_loc_probe(begin, end)
    }

    /// Varnode ids of a given size, starting address, and property class in
    /// location order (C++ `beginLoc(int4,const Address&,uint4)`..`endLoc(...)`).
    pub fn iter_loc_flag(
        &self,
        s: int4,
        addr: &Address,
        fl: uint4,
    ) -> impl Iterator<Item = VarnodeId> + '_ {
        let begin = self.begin_loc_flag(s, addr, fl);
        let end = self.end_loc_flag(s, addr, fl);
        self.iter_loc_probe(begin, end)
    }

    /// Varnode ids of a given size/address defined at a specific pc/seqnum, in
    /// location order (C++ `beginLoc(int4,Address,Address,uintm)`..`endLoc(...)`).
    pub fn iter_loc_pc(
        &self,
        s: int4,
        addr: &Address,
        pc: &Address,
        uniq: Option<uintm>,
    ) -> impl Iterator<Item = VarnodeId> + '_ {
        let begin = self.begin_loc_pc(s, addr, pc, uniq);
        // endLoc uses the raw uniq (no ~0 remap)
        let end = self.end_loc_pc(s, addr, pc, uniq.unwrap_or(uintm::MAX));
        self.iter_loc_probe(begin, end)
    }

    // --- Definition-tree range queries ------------------------------------

    /// Build from installed keys, including any write awaiting immediate
    /// destruction whose live `def` was already cleared. Once built, keep
    /// the tree current through the same insertion and removal hooks as inputs.
    fn written_defs(&self) -> &BTreeMap<DefKey, VarnodeId> {
        self.writes.get_or_init(|| {
            self.loc_tree.iter().filter_map(|(&k, &id)| {
                if k.flag_class().raw() != varnode_flags::written {
                    return None;
                }
                let key = DefKey::from(k);
                (key >= DefKey::first_write()).then_some((key, id))
            }).collect()
        })
    }

    /// Iterate varnode ids whose definition lies in `[start, end)` of the def
    /// tree, with the bounds given as [`DefProbe`]s.
    fn iter_def_probe(
        &self,
        start: DefProbe,
        end: DefProbe,
    ) -> impl DoubleEndedIterator<Item = VarnodeId> + '_ {
        let bounds = (start.into_start(), end.into_end());
        let includes_writes = match bounds.1 {
            Bound::Excluded(k) => k > DefKey::first_write(),
            Bound::Included(k) => k >= DefKey::first_write(),
            Bound::Unbounded => true,
        };
        let writes = includes_writes.then_some(()).into_iter().flat_map(move |()| {
            self.written_defs().range(bounds).map(|(_, &id)| id)
        });
        self.inputs.range(bounds).map(|(_, &id)| id)
            .chain(writes)
            .chain(self.iter_free_def(bounds))
    }

    /// Free nodes have identical relative order in the location and definition indexes.
    fn iter_free_def(
        &self,
        (start, end): (Bound<DefKey>, Bound<DefKey>),
    ) -> impl DoubleEndedIterator<Item = VarnodeId> + '_ {
        let start = match start {
            Bound::Included(k) if k.flagclass.raw() == 0 => Bound::Included(LocKey::from(k)),
            Bound::Excluded(k) if k.flagclass.raw() == 0 => Bound::Excluded(LocKey::from(k)),
            _ => Bound::Unbounded,
        };
        let end = match end {
            Bound::Included(k) if k.flagclass.raw() == 0 => Some(Bound::Included(LocKey::from(k))),
            Bound::Excluded(k) if k.flagclass.raw() == 0 => Some(Bound::Excluded(LocKey::from(k))),
            Bound::Unbounded => Some(Bound::Unbounded),
            _ => None,
        };
        end.into_iter().flat_map(move |end| {
            self.loc_tree
                .range((start, end))
                .filter_map(|(k, &id)| (k.flag_class().raw() == 0).then_some(id))
        })
    }

    /// `beginDef(uint4 fl)` (`varnode.cc:1850`).
    fn begin_def_flag(&self, fl: uint4) -> DefProbe {
        if fl == varnode_flags::input {
            // inputs occur first
            return DefProbe::Begin;
        }
        if fl == varnode_flags::written {
            // searchvn{loc=minimal, flags=written, def=&searchop(minimal seq)} ; lower_bound
            return DefProbe::Lower(DefKey::first_write());
        }
        // fl == 0 (free): searchvn{loc=maximal, flags=written, def=&searchop(maximal seq)} ; upper_bound
        DefProbe::Upper(DefKey {
            addr: AddrKey::of(&(Address::new_extreme(mach_extreme::m_maximal))),
            size: 0,
            flagclass: flag_class_of(varnode_flags::written),
            seqnum: SeqKey::of(&(SeqNum::new_extreme(mach_extreme::m_maximal))),
        })
    }

    /// `endDef(uint4 fl)` (`varnode.cc:1888`).
    fn end_def_flag(&self, fl: uint4) -> DefProbe {
        if fl == varnode_flags::input {
            // searchvn{loc=minimal, flags=written, def=&searchop(minimal seq)} ; lower_bound
            return DefProbe::Lower(DefKey::first_write());
        }
        if fl == varnode_flags::written {
            // searchvn{loc=maximal, flags=written, def=&searchop(maximal seq)} ; upper_bound
            return DefProbe::Upper(DefKey {
                addr: AddrKey::of(&(Address::new_extreme(mach_extreme::m_maximal))),
                size: 0,
                flagclass: flag_class_of(varnode_flags::written),
                seqnum: SeqKey::of(&(SeqNum::new_extreme(mach_extreme::m_maximal))),
            });
        }
        // fl == 0 (free): def_tree.end()
        DefProbe::End
    }

    /// Varnode ids restricted by a definition property class, in definition
    /// order (C++ `beginDef(uint4)`..`endDef(uint4)`).
    pub fn iter_def_flag(&self, fl: uint4) -> impl Iterator<Item = VarnodeId> + '_ {
        let begin = self.begin_def_flag(fl);
        let end = self.end_def_flag(fl);
        self.iter_def_probe(begin, end)
    }

    /// `beginDef(uint4 fl,const Address &addr)` (`varnode.cc:1927`).
    /// Errors for the `written` class (C++ throws "Cannot get contiguous
    /// written AND addressed").
    fn begin_def_flag_addr(&self, fl: uint4, addr: &Address) -> KunaResult<DefProbe> {
        if fl == varnode_flags::written {
            return Err(KunaError::lowlevel("Cannot get contiguous written AND addressed"));
        }
        if fl == varnode_flags::input {
            // searchvn{loc=addr} ; lower_bound  (flags default = input)
            return Ok(DefProbe::Lower(DefKey {
                addr: AddrKey::of(addr),
                size: 0,
                flagclass: flag_class_of(varnode_flags::input),
                seqnum: SeqKey::of(&(SeqNum::default())),
            }));
        }
        // fl == 0 (free): searchvn{loc=addr, flags=0(free)} ; upper_bound
        Ok(DefProbe::Upper(DefKey {
            addr: AddrKey::of(addr),
            size: 0,
            flagclass: flag_class_of(0),
            seqnum: SeqKey::of(&(SeqNum::default())),
        }))
    }

    /// `endDef(uint4 fl,const Address &addr)` (`varnode.cc:1961`).
    fn end_def_flag_addr(&self, fl: uint4, addr: &Address) -> KunaResult<DefProbe> {
        if fl == varnode_flags::written {
            return Err(KunaError::lowlevel("Cannot get contiguous written AND addressed"));
        }
        if fl == varnode_flags::input {
            // searchvn{loc=addr, size=1000000} ; lower_bound
            return Ok(DefProbe::Lower(DefKey {
                addr: AddrKey::of(addr),
                size: 1000000,
                flagclass: flag_class_of(varnode_flags::input),
                seqnum: SeqKey::of(&(SeqNum::default())),
            }));
        }
        // fl == 0 (free): searchvn{loc=addr, size=1000000, flags=0(free)} ; lower_bound
        Ok(DefProbe::Lower(DefKey {
            addr: AddrKey::of(addr),
            size: 1000000,
            flagclass: flag_class_of(0),
            seqnum: SeqKey::of(&(SeqNum::default())),
        }))
    }

    /// Varnode ids of a given property class starting at a given address, in
    /// definition order (C++ `beginDef(uint4,Address)`..`endDef(uint4,Address)`).
    pub fn iter_def_flag_addr(&self, fl: uint4, addr: &Address) -> KunaResult<Vec<VarnodeId>> {
        let begin = self.begin_def_flag_addr(fl, addr)?;
        let end = self.end_def_flag_addr(fl, addr)?;
        Ok(self.iter_def_probe(begin, end).collect())
    }

    // --- Additional input finders (def-tree based) ------------------------

    /// Find the first input Varnode completely contained within the given range
    /// (C++ `findCoveredInput`).
    pub fn find_covered_input(&self, s: int4, loc: &Address) -> KunaResult<Option<VarnodeId>> {
        let space = loc.get_space().expect("findCoveredInput on invalid address (C++ UB)");
        let highest = space.get_highest();
        let end = loc.get_offset().wadd(s as i64 as u64).wsub(1);

        let begin = self.begin_def_flag_addr(varnode_flags::input, loc)?;
        // The C++ end iterator is `endDef(input, highest)` or `beginDef(input,
        // loc+s)`; either way it is a probe used in *end* position.
        let end_probe = if end == highest {
            let tmp = Address::new(Rc::clone(space), highest);
            self.end_def_flag_addr(varnode_flags::input, &tmp)?
        } else {
            let plus = loc + (s as i64);
            self.begin_def_flag_addr(varnode_flags::input, &plus)?
        };

        for id in self.iter_def_probe(begin, end_probe) {
            let vn = &self.arena[id];
            if vn.get_offset().wadd(vn.size as i64 as u64).wsub(1) <= end {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Find the input Varnode that completely contains the given range
    /// (C++ `findCoveringInput`).
    pub fn find_covering_input(&self, s: int4, loc: &Address) -> KunaResult<Option<VarnodeId>> {
        // then possibly step back one
        let begin = self.begin_def_flag_addr(varnode_flags::input, loc)?;
        let cand = self.iter_def_probe(begin.clone(), DefProbe::End).next();
        let vn_id = match cand {
            None => return Ok(None), // iter == def_tree.end()
            Some(id) => {
                let vn = &self.arena[id];
                if &vn.loc != loc {
                    // step back one: the last element strictly before the `begin`
                    // iterator position (so `begin` is used as an *end* bound)
                    match self
                        .inputs
                        .range((Bound::Unbounded, begin.into_end()))
                        .next_back()
                        .map(|(_, &i)| i)
                    {
                        Some(prev) => prev,
                        None => id, // iter == begin(): keep candidate
                    }
                } else {
                    id
                }
            }
        };
        let vn = &self.arena[vn_id];
        if vn.is_input()
            && Rc::ptr_eq(vn.get_space(), loc.get_space().expect("covering: invalid addr"))
            && vn.get_offset() <= loc.get_offset()
            && vn.get_offset().wadd(vn.size as i64 as u64).wsub(1)
                >= loc.get_offset().wadd(s as i64 as u64).wsub(1)
        {
            return Ok(Some(vn_id));
        }
        Ok(None)
    }

    /// Check for an input Varnode overlapping the given range
    /// (C++ `hasInputIntersection`).
    pub fn has_input_intersection(&self, s: int4, loc: &Address) -> KunaResult<bool> {
        let begin = self.begin_def_flag_addr(varnode_flags::input, loc)?;
        if let Some(id) = self.iter_def_probe(begin.clone(), DefProbe::End).next() {
            let vn = &self.arena[id];
            if vn.is_input() && vn.intersects_range(loc, s) {
                return Ok(true);
            }
        }
        // (the `begin` probe is used as an *end* bound to step back one)
        if let Some((_, &id)) = self.inputs.range((Bound::Unbounded, begin.into_end())).next_back() {
            let vn = &self.arena[id];
            if vn.is_input() && vn.intersects_range(loc, s) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_base::space::{addrspace_flags, AddrSpace, ConstantSpace, UniqueSpace};
    use std::cmp::Ordering;

    fn dt(size: int4) -> Rc<Datatype> {
        Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN))
    }

    /// Build a manager with const(0), unique(1), ram(2), register(3).
    fn build_manager() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "register",
            false,
            4,
            1,
            3,
            0,
            0,
            0,
        )))
        .unwrap();
        m.set_default_code_space(2).unwrap();
        m
    }

    fn space(m: &AddrSpaceManager, idx: i32) -> Rc<AddrSpace> {
        Rc::clone(m.get_space(idx).unwrap())
    }

    /// A def-op stand-in carrying its SeqNum (op arena is W3-op's).  Fabricates
    /// a distinct OpId through a throwaway slotmap so each call is unique.
    fn def_info(id_counter: &mut u32, pc: Address, uniq: u32) -> DefOpInfo {
        let mut sm: slotmap::SlotMap<OpId, ()> = slotmap::SlotMap::with_key();
        for _ in 0..*id_counter {
            sm.insert(());
        }
        let id = sm.insert(());
        *id_counter += 1;
        DefOpInfo { id, seqnum: SeqNum::new(pc, uniq) }
    }

    #[test]
    fn shared_high_tracks_dirty_covers_and_detaches_on_assignment() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let id = bank.create(4, Address::new(space(&m, 2), 0x20), dt(4));
        let sym = crate::database::SymbolId::default();
        let owner = SharedHigh::new(HighVariableId(1));
        owner.advance(HighVariableId(2), 32_760);
        let vn = bank.get_mut(id).unwrap();
        vn.set_high(HighVariableId(2), 3);
        vn.share_high(&owner, 0);
        vn.set_kuna_symbol_entry(sym);
        vn.set_cover(Cover::new());
        vn.clear_cover();
        let snapshot = vn.clone();
        assert!(owner.covers(HighVariableId(2), 1));
        owner.advance(HighVariableId(3), 7);
        bank.note_cover_dirty(id);
        assert_eq!(bank.take_cover_dirty_highs(), [HighVariableId(3)]);
        let vn = bank.get_mut(id).unwrap();
        assert_eq!(vn.get_merge_group(), 10);
        vn.set_high(HighVariableId(4), 12);
        assert!(!owner.covers(HighVariableId(3), 1));
        owner.advance(HighVariableId(5), 0);
        assert_eq!(vn.get_high(), Some(HighVariableId(4)));
        assert_eq!(vn.get_merge_group(), 12);
        assert_eq!(vn.kuna_symbol_entry(), Some(sym));
        assert!(vn.cover().is_none());
        assert_eq!(snapshot.get_high(), Some(HighVariableId(2)));
        assert_eq!(snapshot.get_merge_group(), 3);
    }

    #[test]
    fn clearing_a_cover_preserves_dynamic_symbol_bindings() {
        let manager = build_manager();
        let addr = Address::new(Rc::clone(manager.get_space(2).unwrap()), 0x20);
        let mut vn = Varnode::new(4, addr, dt(4));
        assert!(vn.mapping.is_none());
        vn.set_flags_pub(varnode_flags::insert);
        vn.calc_cover();
        assert!(vn.cover().is_some());
        vn.clear_cover();
        assert!(vn.mapping.is_none());

        let sym = crate::database::SymbolId::default();
        vn.set_kuna_symbol_entry(sym);
        let mut cover = Cover::new();
        cover.add_def_point(None, true);
        vn.set_cover(cover);
        let copy = vn.clone();
        vn.clear_cover();
        assert!(vn.cover().is_none());
        assert_eq!(vn.kuna_symbol_entry(), Some(sym));
        assert!(copy.cover().unwrap().any_block(|_, _| true));
        assert_eq!(copy.kuna_symbol_entry(), Some(sym));
    }

    /// A no-op `replace_reads` callback (no equivalent varnode is expected).
    fn no_replace() -> impl FnMut(&mut VarnodeBank, VarnodeId, VarnodeId) -> KunaResult<()> {
        |_: &mut VarnodeBank, _: VarnodeId, _: VarnodeId| -> KunaResult<()> { Ok(()) }
    }

    #[test]
    fn accessors_keep_id_validity() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x800);
        let stale = bank.create(4, addr.clone(), dt(4));
        bank.get_mut(stale).unwrap().set_consume(7);
        assert_eq!(bank.get(stale).unwrap().get_consume(), 7);
        bank.destroy(stale).unwrap();
        assert!(bank.get(stale).is_none());
        assert!(bank.get_mut(stale).is_none());

        let live = bank.create(4, addr, dt(4));
        assert_ne!(stale, live);
        let null = <VarnodeId as slotmap::Key>::null();
        for id in [stale, null] {
            assert!(bank.get(id).is_none());
            assert!(bank.get_mut(id).is_none());
        }
        assert!(bank.get(live).is_some());
        assert!(bank.get_mut(live).is_some());
        bank.clear();
        assert!(bank.get(live).is_none());
        assert!(bank.get_mut(live).is_none());
    }

    // -- Reference comparators: a literal re-transcription of varnode.cc:34-79
    //    used to cross-check LocKey/DefKey::cmp exhaustively. `seq_a != seq_b`
    //    and `seq_a < seq_b` use SeqNum's own (uniq-only Eq, (pc,uniq) Ord),
    //    matching the C++ exactly. ---------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn ref_locdef(
        addr_a: &Address,
        size_a: int4,
        f_a: uint4,
        seq_a: &SeqNum,
        ci_a: uint4,
        addr_b: &Address,
        size_b: int4,
        f_b: uint4,
        seq_b: &SeqNum,
        ci_b: uint4,
    ) -> bool {
        if addr_a != addr_b {
            return addr_a < addr_b;
        }
        if size_a != size_b {
            return size_a < size_b;
        }
        let f1 = f_a & (varnode_flags::input | varnode_flags::written);
        let f2 = f_b & (varnode_flags::input | varnode_flags::written);
        if f1 != f2 {
            return f1.wrapping_sub(1) < f2.wrapping_sub(1);
        }
        if f1 == varnode_flags::written {
            if seq_a != seq_b {
                return seq_a < seq_b;
            }
        } else if f1 == 0 {
            return ci_a < ci_b;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn ref_defloc(
        addr_a: &Address,
        size_a: int4,
        f_a: uint4,
        seq_a: &SeqNum,
        ci_a: uint4,
        addr_b: &Address,
        size_b: int4,
        f_b: uint4,
        seq_b: &SeqNum,
        ci_b: uint4,
    ) -> bool {
        let f1 = f_a & (varnode_flags::input | varnode_flags::written);
        let f2 = f_b & (varnode_flags::input | varnode_flags::written);
        if f1 != f2 {
            return f1.wrapping_sub(1) < f2.wrapping_sub(1);
        }
        if f1 == varnode_flags::written && seq_a != seq_b {
            return seq_a < seq_b;
        }
        if addr_a != addr_b {
            return addr_a < addr_b;
        }
        if size_a != size_b {
            return size_a < size_b;
        }
        if f1 == 0 {
            return ci_a < ci_b;
        }
        false
    }

    fn make_loc_key(addr: Address, size: int4, fl: uint4, seq: SeqNum, ci: uint4) -> LocKey {
        LocKey::new(
            AddrKey::of(&addr),
            size,
            flag_class_of(fl),
            if fl & (varnode_flags::input | varnode_flags::written) == 0 {
                SeqKey { uniq: ci, ..SeqKey::of(&seq) }
            } else { SeqKey::of(&seq) },
        )
    }
    fn make_def_key(addr: Address, size: int4, fl: uint4, seq: SeqNum, ci: uint4) -> DefKey {
        DefKey {
            addr: AddrKey::of(&addr),
            size,
            flagclass: flag_class_of(fl),
            seqnum: if fl & (varnode_flags::input | varnode_flags::written) == 0 {
                SeqKey { uniq: ci, ..SeqKey::of(&seq) }
            } else { SeqKey::of(&seq) },
        }
    }


    #[test]
    fn packed_address_order_matches_sentinels_and_signed_space_indexes() {
        let mut addrs = vec![
            Address::default(),
            Address::new_extreme(mach_extreme::m_minimal),
            Address::new_extreme(mach_extreme::m_maximal),
        ];
        for index in [i32::MIN, -1, 0, 1, i32::MAX] {
            let sp = Rc::new(AddrSpace::new(
                spacetype::IPTR_PROCESSOR,
                "test",
                false,
                8,
                1,
                index,
                0,
                0,
                0,
            ));
            for offset in [0, 1, u64::MAX] {
                addrs.push(Address::new(Rc::clone(&sp), offset));
            }
        }
        for a in &addrs {
            for b in &addrs {
                assert_eq!(AddrKey::of(a).cmp(&AddrKey::of(b)), a.cmp(b));
            }
        }
        assert_eq!(SeqKey::default(), SeqKey::of(&SeqNum::default()));
    }

    #[test]
    fn packed_size_class_preserves_signed_order_and_roundtrips() {
        let addr = AddrKey::of(&Address::default());
        let mut keys = Vec::new();
        for size in [int4::MIN, -1, 0, 1, 1000000, int4::MAX] {
            for flags in [
                0,
                varnode_flags::input,
                varnode_flags::written,
                varnode_flags::input | varnode_flags::written,
            ] {
                let key = LocKey::new(addr, size, flag_class_of(flags), SeqKey::default());
                let def = DefKey::from(key);
                assert_eq!(def.size, size);
                assert_eq!(def.flagclass.raw(), flags);
                assert_eq!(LocKey::from(def), key);
                for next in [
                    0,
                    varnode_flags::input,
                    varnode_flags::written,
                    varnode_flags::input | varnode_flags::written,
                ] {
                    let seq = SeqKey {
                        uniq: uint4::MAX,
                        ..SeqKey::default()
                    };
                    let changed = DefKey::from(key.with_class(flag_class_of(next), seq));
                    assert_eq!(changed.addr, addr);
                    assert_eq!(changed.size, size);
                    assert_eq!(changed.flagclass.raw(), next);
                    assert_eq!(changed.seqnum, seq);
                }
                keys.push((size, flags, key));
            }
        }
        for &(sa, fa, a) in &keys {
            for &(sb, fb, b) in &keys {
                let expected = sa.cmp(&sb).then_with(|| fa.wsub(1).cmp(&fb.wsub(1)));
                assert_eq!(a.cmp(&b), expected);
            }
        }
    }

    /// GOLDEN (varnodesort): the `tests/golden/vectors/` corpus has no varnode
    /// section (only addrsort/opbehavior/float/lift — verified against the
    /// goldengen emitter), so per the W3 item brief we pin the comparators with
    /// an exhaustive synthetic cross-product over every flag class, size,
    /// address, seqnum, and create_index, cross-checked against a literal
    /// re-transcription of `varnode.cc:34-79` (incl. the `(f1-1)<(f2-1)` wrap
    /// and the create_index tie-break).
    #[test]
    fn golden_varnodesort_comparators_exhaustive() {
        let m = build_manager();
        let addrs: Vec<Address> = vec![
            Address::new(space(&m, 0), 0), // const:0
            Address::new(space(&m, 2), 0), // ram:0
            Address::new(space(&m, 2), 0x1000),
            Address::new(space(&m, 3), 0x10), // register:0x10
        ];
        let sizes: [int4; 3] = [1, 4, 8];
        let classes: [uint4; 4] = [
            0, varnode_flags::input, varnode_flags::written,
            varnode_flags::input | varnode_flags::written,
        ];
        let seqs: Vec<SeqNum> = vec![
            SeqNum::new(Address::new(space(&m, 2), 0x100), 0),
            SeqNum::new(Address::new(space(&m, 2), 0x100), 5),
            SeqNum::new(Address::new(space(&m, 2), 0x200), 0),
        ];
        let cis: [uint4; 3] = [0, 1, 7];

        struct Tup {
            addr: Address,
            size: int4,
            fl: uint4,
            seq: SeqNum,
            ci: uint4,
        }
        let mut tuples: Vec<Tup> = Vec::new();
        for a in &addrs {
            for &sz in &sizes {
                for &fl in &classes {
                    for sq in &seqs {
                        for &ci in &cis {
                            tuples.push(Tup {
                                addr: a.clone(),
                                size: sz,
                                fl,
                                seq: sq.clone(),
                                ci,
                            });
                        }
                    }
                }
            }
        }

        let mut pairs = 0usize;
        for ta in &tuples {
            for tb in &tuples {
                let ka = make_loc_key(ta.addr.clone(), ta.size, ta.fl, ta.seq.clone(), ta.ci);
                let kb = make_loc_key(tb.addr.clone(), tb.size, tb.fl, tb.seq.clone(), tb.ci);
                let got_less = ka.cmp(&kb) == Ordering::Less;
                let want_less = ref_locdef(
                    &ta.addr, ta.size, ta.fl, &ta.seq, ta.ci, &tb.addr, tb.size, tb.fl, &tb.seq,
                    tb.ci,
                );
                assert_eq!(got_less, want_less, "LocKey<: a={ka:?} b={kb:?}");

                let da = make_def_key(ta.addr.clone(), ta.size, ta.fl, ta.seq.clone(), ta.ci);
                let db = make_def_key(tb.addr.clone(), tb.size, tb.fl, tb.seq.clone(), tb.ci);
                let got_dless = da.cmp(&db) == Ordering::Less;
                let want_dless = ref_defloc(
                    &ta.addr, ta.size, ta.fl, &ta.seq, ta.ci, &tb.addr, tb.size, tb.fl, &tb.seq,
                    tb.ci,
                );
                assert_eq!(got_dless, want_dless, "DefKey<: a={da:?} b={db:?}");
                pairs += 1;
            }
        }
        assert!(pairs > 100_000, "expected a large exhaustive product, got {pairs}");
    }

    /// The `(f1-1)<(f2-1)` free-class wrap: input < written < free.
    #[test]
    fn flag_class_order_input_written_free() {
        let m = build_manager();
        let addr = Address::new(space(&m, 2), 0x40);
        let seq = SeqNum::new(Address::new(space(&m, 2), 0x10), 1);
        let input = make_loc_key(addr.clone(), 4, varnode_flags::input, seq.clone(), 0);
        let written = make_loc_key(addr.clone(), 4, varnode_flags::written, seq.clone(), 0);
        let free = make_loc_key(addr.clone(), 4, 0, seq.clone(), 0);
        assert_eq!(input.cmp(&written), Ordering::Less);
        assert_eq!(written.cmp(&free), Ordering::Less);
        assert_eq!(input.cmp(&free), Ordering::Less);
        assert_eq!(
            flag_class_of(0).cmp(&flag_class_of(varnode_flags::written)),
            Ordering::Greater
        );
    }

    /// Construction seeds flags/nzm from space type (varnode.cc:597-626).
    #[test]
    fn construction_flags_by_space_type() {
        let m = build_manager();
        let c = Varnode::new(8, m.get_constant(0x1234), dt(8));
        assert!(c.is_constant());
        assert_eq!(c.get_nz_mask(), 0x1234);
        assert_eq!(c.get_flags(), varnode_flags::constant);
        let r = Varnode::new(4, Address::new(space(&m, 2), 0x80), dt(4));
        assert!(r.is_free());
        assert_eq!(r.get_flags(), varnode_flags::coverdirty);
        assert_eq!(r.get_nz_mask(), u64::MAX);
        assert_eq!(r.get_consume(), u64::MAX);
    }

    /// create_index is a strict one-up counter shared by all create paths.
    #[test]
    fn create_index_monotonic() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0x1000).unwrap();
        let a = bank.create(4, Address::new(space(&m, 2), 0x10), dt(4));
        let b = bank.create(4, Address::new(space(&m, 2), 0x20), dt(4));
        let c = bank.create_unique(8, dt(8));
        assert_eq!(bank.get(a).unwrap().get_create_index(), 0);
        assert_eq!(bank.get(b).unwrap().get_create_index(), 1);
        assert_eq!(bank.get(c).unwrap().get_create_index(), 2);
        assert_eq!(bank.get_create_index(), 3);
        assert_eq!(bank.get(c).unwrap().get_offset(), 0x1000);
        let d = bank.create_unique(4, dt(4));
        assert_eq!(bank.get(d).unwrap().get_offset(), 0x1000 + 8);
    }

    /// Two free varnodes at identical (addr,size) are distinct (multiset via
    /// create_index tie-break); iteration is create_index ascending.
    #[test]
    fn loc_tree_free_multiset_and_iteration() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x100);
        let f1 = bank.create(4, addr.clone(), dt(4));
        let f2 = bank.create(4, addr.clone(), dt(4));
        assert_eq!(bank.num_varnodes(), 2);
        let order: Vec<VarnodeId> = bank.iter_loc().collect();
        assert_eq!(order, vec![f1, f2]);
    }

    /// Iteration order across input/written/free at the same address.
    #[test]
    fn iteration_across_classes() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x200);

        let free = bank.create(4, addr.clone(), dt(4));
        let wfree = bank.create(4, addr.clone(), dt(4));
        let mut idc = 0u32;
        let dinfo = def_info(&mut idc, Address::new(space(&m, 2), 0x10), 3);
        let written = bank.set_def(wfree, dinfo, &mut no_replace()).unwrap();
        let ifree = bank.create(4, addr.clone(), dt(4));
        let input = bank.set_input(ifree, &mut no_replace()).unwrap();

        let order: Vec<VarnodeId> = bank.iter_loc().collect();
        assert_eq!(order, vec![input, written, free], "input < written < free");

        let inputs: Vec<VarnodeId> = bank.iter_loc_flag(4, &addr, varnode_flags::input).collect();
        assert_eq!(inputs, vec![input]);
        let writtens: Vec<VarnodeId> =
            bank.iter_loc_flag(4, &addr, varnode_flags::written).collect();
        assert_eq!(writtens, vec![written]);
        let frees: Vec<VarnodeId> = bank.iter_loc_flag(4, &addr, 0).collect();
        assert_eq!(frees, vec![free]);

        // size+address overload spans all three classes
        let all: Vec<VarnodeId> = bank.iter_loc_size_addr(4, &addr).collect();
        assert_eq!(all, vec![input, written, free]);
    }

    /// `iter_loc_addr_range` brackets exactly the half-open `[start, end)` window
    /// within one space (the C++ `[beginLoc(addr), endLoc(endaddr))` membership the
    /// `ActionInferTypes::propagateRef` alias-propagation walks).
    #[test]
    fn iter_loc_addr_range_brackets_half_open_window() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let sp = space(&m, 2);
        let v100 = bank.create(4, Address::new(Rc::clone(&sp), 0x100), dt(4));
        let v104 = bank.create(4, Address::new(Rc::clone(&sp), 0x104), dt(4));
        let v110 = bank.create(4, Address::new(Rc::clone(&sp), 0x110), dt(4));
        // A varnode below the window and one in another space — both excluded.
        let _v0f0 = bank.create(4, Address::new(Rc::clone(&sp), 0xf0), dt(4));
        let _other = bank.create(4, Address::new(space(&m, 1), 0x100), dt(4));
        let _later = bank.create(4, Address::new(space(&m, 3), 0), dt(4));

        let start = Address::new(Rc::clone(&sp), 0x100);
        let end = Address::new(Rc::clone(&sp), 0x110); // exclusive
        let got: Vec<VarnodeId> = bank.iter_loc_addr_range(&start, &end).collect();
        assert_eq!(got, vec![v100, v104], "[0x100,0x110) excludes the 0x110 element");

        // A window that wraps below `start` runs to the end of the space.
        let wrap_end = Address::new(Rc::clone(&sp), 0x10);
        let wrapped: Vec<VarnodeId> = bank.iter_loc_addr_range(&start, &wrap_end).collect();
        assert_eq!(
            wrapped,
            vec![v100, v104, v110],
            "wrapped window covers the ram tail but not the following space"
        );
    }

    #[test]
    fn iter_loc_space_matches_index_filter_at_both_extremes() {
        let m = build_manager();
        let other = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let sp = space(&m, 2);
        let distinct = space(&other, 2);
        assert!(!Rc::ptr_eq(&sp, &distinct));
        bank.create(1, Address::new(space(&m, 1), u64::MAX), dt(1));
        bank.create(1, Address::new(space(&m, 3), 0), dt(1));
        assert!(bank.iter_loc_space(&sp).next().is_none());

        let input = bank.create(4, Address::new(Rc::clone(&sp), 0), dt(4));
        bank.set_input(input, &mut no_replace()).unwrap();
        bank.create(4, Address::new(Rc::clone(&distinct), 0), dt(4));
        bank.create(1, Address::new(Rc::clone(&sp), u64::MAX), dt(1));
        bank.create(1, Address::new(distinct, u64::MAX), dt(1));
        let expected: Vec<_> = bank.iter_loc().filter(|&id| {
            bank.get(id).unwrap().get_space().get_index() == sp.get_index()
        }).collect();
        assert_eq!(expected.len(), 4);
        assert_eq!(bank.iter_loc_space(&sp).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn iter_loc_addr_range_matches_loc_order_filter_at_boundaries() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let sp = space(&m, 2);
        let _below = bank.create(4, Address::new(Rc::clone(&sp), 0xff), dt(4));
        let _start_wide = bank.create(8, Address::new(Rc::clone(&sp), 0x100), dt(8));
        let _start_narrow = bank.create(1, Address::new(Rc::clone(&sp), 0x100), dt(1));
        let _middle = bank.create(4, Address::new(Rc::clone(&sp), 0x108), dt(4));
        let _end = bank.create(4, Address::new(Rc::clone(&sp), 0x110), dt(4));
        let _other_space = bank.create(4, Address::new(space(&m, 1), 0x108), dt(4));

        let start = Address::new(Rc::clone(&sp), 0x100);
        let end = Address::new(Rc::clone(&sp), 0x110);
        let expected: Vec<VarnodeId> = bank
            .iter_loc()
            .filter(|&id| {
                let addr = bank.get(id).unwrap().get_addr();
                Rc::ptr_eq(addr.get_space().unwrap(), &sp)
                    && addr.get_offset() >= 0x100
                    && addr.get_offset() < 0x110
            })
            .collect();
        let actual: Vec<VarnodeId> = bank.iter_loc_addr_range(&start, &end).collect();

        assert_eq!(actual, expected);
        assert_eq!(actual.len(), 3, "both start-address varnodes and the middle are included");
        assert!(
            bank.iter_loc_addr_range(&start, &start).next().is_none(),
            "an empty half-open window contains no varnodes"
        );
    }

    /// Definition-order iteration: inputs first, then written (by seqnum).
    #[test]
    fn def_order_inputs_then_written() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        // input at a high address
        let in_free = bank.create(4, Address::new(space(&m, 2), 0x5000), dt(4));
        let input = bank.set_input(in_free, &mut no_replace()).unwrap();
        // written at a low address
        let w_free = bank.create(4, Address::new(space(&m, 2), 0x10), dt(4));
        let mut idc = 0u32;
        let dinfo = def_info(&mut idc, Address::new(space(&m, 2), 0x8), 1);
        let written = bank.set_def(w_free, dinfo, &mut no_replace()).unwrap();

        let inputs: Vec<VarnodeId> = bank.iter_def_flag(varnode_flags::input).collect();
        assert_eq!(inputs, vec![input]);
        let writtens: Vec<VarnodeId> = bank.iter_def_flag(varnode_flags::written).collect();
        assert_eq!(writtens, vec![written]);
        let all: Vec<VarnodeId> = bank.iter_def().collect();
        assert_eq!(all, vec![input, written]);
    }


    #[test]
    fn input_queries_leave_writes_unindexed_and_late_edits_update_the_tree() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = |n| Address::new(space(&m, 2), n);
        let mut idc = 0;
        let mut write = |bank: &mut VarnodeBank, pc| {
            let def = def_info(&mut idc, addr(pc), pc as uint4);
            bank.create_def(4, addr(32), dt(4), def, &mut no_replace()).unwrap()
        };
        let later = write(&mut bank, 200);
        let removed = write(&mut bank, 30);
        bank.make_free(removed);
        bank.destroy(removed).unwrap();
        let input = bank.create(4, addr(8), dt(4));
        bank.set_input(input, &mut no_replace()).unwrap();
        assert_eq!(bank.iter_def_flag(varnode_flags::input).collect::<Vec<_>>(), vec![input]);
        assert_eq!(bank.find_covered_input(8, &addr(4)).unwrap(), Some(input));
        assert_eq!(bank.find_covering_input(4, &addr(8)).unwrap(), Some(input));
        assert!(bank.writes.get().is_none());

        let earlier = write(&mut bank, 80);
        bank.make_free_for_destroy(later);
        assert_eq!(bank.iter_def().collect::<Vec<_>>(), vec![input, earlier, later]);
        assert!(bank.writes.get().is_some());
        bank.destroy(later).unwrap();
        let first = write(&mut bank, 10);
        assert_eq!(bank.iter_def().collect::<Vec<_>>(), vec![input, first, earlier]);
        bank.clear();
        assert!(bank.writes.get().is_none());
        assert!(bank.iter_def_flag(varnode_flags::input).next().is_none());
    }

    #[test]
    fn free_definition_ranges_match_full_tree() {
        eprintln!(
            "index layout: LocKey={} DefKey={} Varnode={} snapshot={}",
            std::mem::size_of::<LocKey>(),
            std::mem::size_of::<DefKey>(),
            std::mem::size_of::<Varnode>(),
            std::mem::size_of::<Option<IndexedDef>>()
        );
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let mut idc = 0;
        let mut defs: BTreeMap<VarnodeId, SeqNum> = BTreeMap::new();
        for i in 0..48 {
            let addr = Address::new(space(&m, 2), (i % 6) * 16);
            let id = bank.create(1 << (i % 4), addr, dt(1 << (i % 4)));
            if i % 3 == 0 {
                bank.set_input(id, &mut no_replace()).unwrap();
            } else if i % 3 == 1 {
                let def = def_info(&mut idc, Address::new(space(&m, 2), i * 4), i as uint4 + 1);
                let seqnum = def.seqnum.clone();
                let id = bank.set_def(id, def, &mut no_replace()).unwrap();
                defs.insert(id, seqnum);
            }
        }
        for pass in 0..3 {
            let full: BTreeMap<DefKey, VarnodeId> = bank
                .arena
                .iter()
                .map(|(id, v)| {
                    let key = make_def_key(
                        v.loc.clone(),
                        v.size,
                        v.flags,
                        defs.get(&id).cloned().unwrap_or_default(),
                        v.create_index,
                    );
                    (key, id)
                })
                .collect();
            assert_eq!(
                bank.iter_def().collect::<Vec<_>>(),
                full.values().copied().collect::<Vec<_>>()
            );
            let mut probes = vec![DefProbe::Begin];
            for class in [varnode_flags::input, varnode_flags::written, 0] {
                for off in [0, 16, 48, 96] {
                    let key = make_def_key(
                        Address::new(space(&m, 2), off),
                        4,
                        class,
                        SeqNum::new(Address::new(space(&m, 2), 40), 11),
                        17,
                    );
                    probes.push(DefProbe::Lower(key));
                    probes.push(DefProbe::Upper(key));
                }
            }
            probes.push(DefProbe::End);
            for start in &probes {
                for end in &probes {
                    let bounds = (start.clone().into_start(), end.clone().into_end());
                    match bounds {
                        (
                            Bound::Included(a) | Bound::Excluded(a),
                            Bound::Included(b) | Bound::Excluded(b),
                        ) if a > b => continue,
                        (Bound::Excluded(a), Bound::Excluded(b)) if a == b => continue,
                        _ => {}
                    }
                    let expected: Vec<_> = full.range(bounds).map(|(_, &id)| id).collect();
                    let actual: Vec<_> = bank.iter_def_probe(start.clone(), end.clone()).collect();
                    assert_eq!(actual, expected, "pass={pass} bounds={bounds:?}");
                    let reverse: Vec<_> = bank
                        .iter_def_probe(start.clone(), end.clone())
                        .rev()
                        .collect();
                    assert_eq!(reverse, expected.into_iter().rev().collect::<Vec<_>>());
                }
            }
            let written: Vec<_> = bank.iter_def_flag(varnode_flags::written).take(3).collect();
            for id in written {
                bank.make_free(id);
                defs.remove(&id);
            }
            let free = bank.iter_def_flag(0).next().unwrap();
            bank.destroy(free).unwrap();
            bank.create(4, Address::new(space(&m, 2), 16), dt(4));
        }
    }


    #[test]
    fn definition_view_preserves_uniq_only_seqnum_equality() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let mut idc = 0;
        let high = bank.create(4, Address::new(space(&m, 2), 0x400), dt(4));
        let low = bank.create(4, Address::new(space(&m, 2), 0x100), dt(4));
        let early = def_info(&mut idc, Address::new(space(&m, 2), 0x10), 7);
        let late = def_info(&mut idc, Address::new(space(&m, 2), 0x20), 7);
        bank.set_def(high, early, &mut no_replace()).unwrap();
        bank.set_def(low, late, &mut no_replace()).unwrap();
        assert_eq!(
            bank.iter_def_flag(varnode_flags::written)
                .collect::<Vec<_>>(),
            vec![low, high]
        );
        let duplicate = bank.create(4, Address::new(space(&m, 2), 0x400), dt(4));
        let other_pc = def_info(&mut idc, Address::new(space(&m, 2), 0x30), 7);
        let retained = bank
            .set_def(duplicate, other_pc, &mut no_replace())
            .unwrap();
        assert_eq!(retained, high);
        assert!(bank.get(duplicate).is_none());
        bank.make_free(low);
        assert_eq!(bank.iter_def().collect::<Vec<_>>(), vec![high, low]);
    }

    #[test]
    fn definition_views_use_index_snapshots() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let mut idc = 0;
        let older = bank.create(4, Address::new(space(&m, 2), 16), dt(4));
        let def = def_info(&mut idc, Address::new(space(&m, 2), 8), 7);
        bank.set_def(older, def, &mut no_replace()).unwrap();
        let newer = bank.create(4, Address::new(space(&m, 2), 16), dt(4));
        bank.get_mut(newer)
            .unwrap()
            .set_flags_pub(varnode_flags::written);
        assert_eq!(bank.iter_def_flag(0).collect::<Vec<_>>(), vec![newer]);
        bank.get_mut(newer)
            .unwrap()
            .clear_flags_pub(varnode_flags::written);
        bank.make_free(older);
        assert_eq!(
            bank.iter_def_flag(0).collect::<Vec<_>>(),
            vec![older, newer]
        );
        bank.destroy(older).unwrap();
        assert_eq!(bank.iter_def_flag(0).collect::<Vec<_>>(), vec![newer]);
        bank.clear();
        assert!(bank.iter_def().next().is_none());
    }

    #[test]
    fn failed_unification_stays_out_of_definition_views() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 16);
        let kept = bank.create(4, addr.clone(), dt(4));
        bank.set_input(kept, &mut no_replace()).unwrap();
        let orphan = bank.create(4, addr, dt(4));
        assert!(bank
            .set_input(orphan, &mut |_, _, _| Err(KunaError::lowlevel(
                "replacement failed"
            )))
            .is_err());
        assert!(bank.get(orphan).is_some());
        assert_eq!(bank.num_varnodes(), 1);
        assert_eq!(bank.iter_loc().collect::<Vec<_>>(), vec![kept]);
        assert_eq!(bank.iter_def().collect::<Vec<_>>(), vec![kept]);
        bank.clear();
        assert_eq!(bank.num_varnodes(), 0);
    }

    /// find_input / find_covering_input / find_covered_input on inputs.
    ///
    /// The def-tree finders match the C++'s `lower_bound`-then-step-back idiom,
    /// which relies on there being a def-tree element *after* the queried range
    /// (in real functions the written/free varnodes that follow the inputs);
    /// the test mirrors that by registering a higher-address input so the
    /// covering/intersection probes land on a real element and step back.
    #[test]
    fn input_finders() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let big_addr = Address::new(space(&m, 2), 0x300);
        let big_free = bank.create(8, big_addr.clone(), dt(8)); // covers [0x300,0x307]
        let big = bank.set_input(big_free, &mut no_replace()).unwrap();
        // a higher-address input so the covering/intersection lower_bounds land
        // on a real element (and step back), as they would in a real function
        let hi_addr = Address::new(space(&m, 2), 0x400);
        let hi_free = bank.create(2, hi_addr.clone(), dt(2)); // covers [0x400,0x401]
        let hi = bank.set_input(hi_free, &mut no_replace()).unwrap();

        assert_eq!(bank.find_input(8, &big_addr), Some(big));
        assert_eq!(bank.find_input(4, &big_addr), None);
        assert_eq!(bank.find_input(2, &hi_addr), Some(hi));

        // covering: [0x302,0x303] is inside big [0x300,0x307]
        let inner = Address::new(space(&m, 2), 0x302);
        assert_eq!(bank.find_covering_input(2, &inner).unwrap(), Some(big));
        // an exact-start covering query (vn->getAddr() == loc, no step back)
        assert_eq!(bank.find_covering_input(2, &hi_addr).unwrap(), Some(hi));

        // covered: a small input fully inside a larger query range
        let small_addr = Address::new(space(&m, 2), 0x401);
        let small_free = bank.create(2, small_addr.clone(), dt(2));
        let small = bank.set_input(small_free, &mut no_replace()).unwrap();
        let q = Address::new(space(&m, 2), 0x401);
        assert_eq!(bank.find_covered_input(2, &q).unwrap(), Some(small));

        // intersection
        assert!(bank.has_input_intersection(2, &inner).unwrap());
        let far = Address::new(space(&m, 2), 0x9000);
        assert!(!bank.has_input_intersection(2, &far).unwrap());
    }

    /// find() locates a written varnode by (size, loc, pc, uniq).
    #[test]
    fn find_written_by_def() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x500);
        let pc = Address::new(space(&m, 2), 0x20);
        let free = bank.create(4, addr.clone(), dt(4));
        let mut idc = 0u32;
        let dinfo = def_info(&mut idc, pc.clone(), 9);
        let op_id = dinfo.id;
        let written = bank.set_def(free, dinfo, &mut no_replace()).unwrap();

        let pc_for = pc.clone();
        let accessor = move |op: OpId| -> (Address, uintm) {
            assert_eq!(op, op_id);
            (pc_for.clone(), 9)
        };
        assert_eq!(bank.find(4, &addr, &pc, Some(9), &accessor), Some(written));
        assert_eq!(bank.find(4, &addr, &pc, Some(10), &accessor), None);
        assert_eq!(bank.find(4, &addr, &pc, None, &accessor), Some(written));
    }

    /// xref unification: re-inserting an equivalent input returns the existing
    /// varnode and runs the replace callback once with (old, new).
    #[test]
    fn xref_unifies_equivalent_input() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x600);
        let f1 = bank.create(4, addr.clone(), dt(4));
        let in1 = bank.set_input(f1, &mut no_replace()).unwrap();
        assert_eq!(in1, f1);

        let f2 = bank.create(4, addr.clone(), dt(4));
        let mut replaced: Vec<(VarnodeId, VarnodeId)> = Vec::new();
        let mut record = |_: &mut VarnodeBank, old: VarnodeId, new: VarnodeId| -> KunaResult<()> {
            replaced.push((old, new));
            Ok(())
        };
        let in2 = bank.set_input(f2, &mut record).unwrap();
        assert_eq!(in2, in1, "input unifies onto the existing input varnode");
        assert_eq!(replaced, vec![(f2, in1)]);
        assert!(bank.get(f2).is_none());
        assert_eq!(bank.num_varnodes(), 1);
    }

    /// makeFree round-trips a written varnode back to free and re-inserts it.
    #[test]
    fn make_free_roundtrip() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x700);
        let free = bank.create(4, addr.clone(), dt(4));
        let mut idc = 0u32;
        let dinfo = def_info(&mut idc, Address::new(space(&m, 2), 0x30), 1);
        let w = bank.set_def(free, dinfo, &mut no_replace()).unwrap();
        assert!(bank.get(w).unwrap().is_written());
        bank.make_free(w);
        let vn = bank.get(w).unwrap();
        assert!(vn.is_free());
        assert!(vn.get_def().is_none());
        let frees: Vec<VarnodeId> = bank.iter_loc_flag(4, &addr, 0).collect();
        assert_eq!(frees, vec![w]);
    }

    #[test]
    fn immediate_destroy_removes_the_written_snapshot() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x700);
        let written = bank.create(4, addr.clone(), dt(4));
        let free = bank.create(4, addr, dt(4));
        let mut idc = 0;
        let def = def_info(&mut idc, Address::new(space(&m, 2), 0x30), 1);
        bank.set_def(written, def, &mut no_replace()).unwrap();
        assert!(bank.destroy(written).is_err());
        let key = bank.arena[written].lociter.unwrap().loc_key(&bank.arena[written]);
        bank.make_free_for_destroy(written);
        assert!(bank.arena[written].is_free());
        assert!(bank.arena[written].get_def().is_none());
        assert_eq!(bank.arena[written].lociter.unwrap().loc_key(&bank.arena[written]), key);
        assert_eq!(bank.loc_tree.get(&key), Some(&written));
        bank.destroy(written).unwrap();
        assert_eq!(bank.iter_loc().collect::<Vec<_>>(), vec![free]);
        assert_eq!(bank.iter_def().collect::<Vec<_>>(), vec![free]);
        assert_eq!(bank.num_varnodes(), 1);
    }

    #[test]
    fn snapshot_reproduces_installed_keys_through_reindexing() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x780);
        let check = |bank: &VarnodeBank| {
            let mut definitions = 0;
            for (key, &id) in &bank.loc_tree {
                let vn = &bank.arena[id];
                let rebuilt = vn.lociter.unwrap().loc_key(vn);
                assert_eq!(rebuilt.addr, key.addr);
                assert_eq!(rebuilt.size_class, key.size_class);
                assert_eq!(rebuilt.seqnum, key.seqnum);
                if key.flag_class().raw() != 0 {
                    let dk = DefKey::from(rebuilt);
                    let tree = if dk < DefKey::first_write() { &bank.inputs } else { bank.written_defs() };
                    assert_eq!(tree.get(&dk), Some(&id));
                    definitions += 1;
                }
            }
            assert_eq!(bank.inputs.len() + bank.written_defs().len(), definitions);
        };
        let first = bank.reserve_create_index(3);
        let a = bank.create_reserved(4, addr.clone(), dt(4), first + 2);
        let b = bank.create_reserved(4, addr.clone(), dt(4), first);
        let c = bank.create_reserved(4, addr, dt(4), first + 1);
        check(&bank);
        let mut ids = 0;
        let def = def_info(&mut ids, Address::new(space(&m, 2), 0x810), u32::MAX);
        bank.set_def(a, def, &mut no_replace()).unwrap();
        bank.set_input(b, &mut no_replace()).unwrap();
        check(&bank);
        bank.make_free_for_destroy(a);
        check(&bank);
        bank.destroy(a).unwrap();
        bank.make_free(b);
        check(&bank);
        assert_eq!(bank.iter_loc().collect::<Vec<_>>(), vec![b, c]);
    }

    /// destroy removes a free varnode; rejects an integrated one.
    #[test]
    fn destroy_semantics() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let addr = Address::new(space(&m, 2), 0x800);
        let free = bank.create(4, addr.clone(), dt(4));
        assert!(bank.destroy(free).is_ok());
        assert_eq!(bank.num_varnodes(), 0);

        let free2 = bank.create(4, addr.clone(), dt(4));
        let mut idc = 0u32;
        let dinfo = def_info(&mut idc, Address::new(space(&m, 2), 0x40), 2);
        let w = bank.set_def(free2, dinfo, &mut no_replace()).unwrap();
        assert!(bank.destroy(w).is_err());
    }

    /// descend list preserves push_back order and erase-by-value (C++ list).
    #[test]
    fn descend_order_and_erase() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let v = bank.create(4, Address::new(space(&m, 2), 0x900), dt(4));
        let mut sm: slotmap::SlotMap<OpId, ()> = slotmap::SlotMap::with_key();
        let o0 = sm.insert(());
        let o1 = sm.insert(());
        let o2 = sm.insert(());
        // spacebase so add_descend allows multiple on a free varnode
        bank.get_mut(v).unwrap().flags |= varnode_flags::spacebase;
        bank.add_descend(v, o0).unwrap();
        bank.add_descend(v, o1).unwrap();
        bank.add_descend(v, o2).unwrap();
        let got: Vec<OpId> = bank.get(v).unwrap().descend_iter().collect();
        assert_eq!(got, vec![o0, o1, o2]);
        bank.erase_descend(v, o1);
        let got: Vec<OpId> = bank.get(v).unwrap().descend_iter().collect();
        assert_eq!(got, vec![o0, o2]);
        bank.add_descend(v, o0).unwrap();
        bank.erase_descend(v, o0);
        assert_eq!(bank.get(v).unwrap().descend_iter().collect::<Vec<_>>(), vec![o2, o0]);
    }

    /// A free (non-spacebase) varnode rejects a second descendant.
    #[test]
    fn free_varnode_single_descendant() {
        let m = build_manager();
        let mut bank = VarnodeBank::new(&m, 0).unwrap();
        let v = bank.create(4, Address::new(space(&m, 2), 0xA00), dt(4));
        let mut sm: slotmap::SlotMap<OpId, ()> = slotmap::SlotMap::with_key();
        let o0 = sm.insert(());
        let o1 = sm.insert(());
        assert!(bank.add_descend(v, o0).is_ok());
        assert!(bank.add_descend(v, o1).is_err());
    }

    /// Geometry: contains / intersects / characterizeOverlap.
    #[test]
    fn geometry_methods() {
        let m = build_manager();
        let a = Varnode::new(4, Address::new(space(&m, 2), 0x10), dt(4)); // [0x10,0x13]
        let inside = Varnode::new(2, Address::new(space(&m, 2), 0x11), dt(2)); // [0x11,0x12]
        let before = Varnode::new(2, Address::new(space(&m, 2), 0x08), dt(2));
        let after = Varnode::new(2, Address::new(space(&m, 2), 0x20), dt(2));
        assert_eq!(a.contains(&inside), 0);
        assert_eq!(a.contains(&before), -1);
        assert_eq!(a.contains(&after), 2);
        assert!(a.intersects(&inside));
        assert!(!a.intersects(&after));
        assert_eq!(a.characterize_overlap(&inside), 1);
        let same = Varnode::new(4, Address::new(space(&m, 2), 0x10), dt(4));
        assert_eq!(a.characterize_overlap(&same), 2);
        assert_eq!(a.characterize_overlap(&after), 0);
        let other = Varnode::new(4, Address::new(space(&m, 3), 0x10), dt(4));
        assert_eq!(a.contains(&other), 3);
        assert!(!a.intersects(&other));
        assert_eq!(a.characterize_overlap(&other), 0);
    }
}

// (kuna rulecache) Rule dependency observation for the versioned rule-decline
// cache.  While a single `Rule::apply_op` runs the pool turns collection on;
// every `VarnodeBank::get`/`get_mut` records the id read.  Inactive it is one
// cheap `Cell` check on the hot path.  Thread-local because `get(&self)` cannot
// reach the pool; each decompile job owns its Funcdata on its own thread, and
// collection is strictly nested per rule call.
thread_local! {
    static RC_READ_ACTIVE: std::cell::Cell<bool> = std::cell::Cell::new(false);
    static RC_READ_VNS: std::cell::RefCell<crate::kuna_fasthash::FxHashSet<VarnodeId>> =
        std::cell::RefCell::new(crate::kuna_fasthash::FxHashSet::default());
    static RC_READ_OPS: std::cell::RefCell<crate::kuna_fasthash::FxHashSet<OpId>> =
        std::cell::RefCell::new(crate::kuna_fasthash::FxHashSet::default());
}

#[inline(always)]
pub(crate) fn rc_read_note(id: VarnodeId) {
    if RC_READ_ACTIVE.with(|a| a.get()) {
        RC_READ_VNS.with(|s| s.borrow_mut().insert(id));
    }
}

#[inline(always)]
pub(crate) fn rc_read_note_op(id: OpId) {
    if RC_READ_ACTIVE.with(|a| a.get()) {
        RC_READ_OPS.with(|s| s.borrow_mut().insert(id));
    }
}

/// Keeps the read collector active for one `apply_op` call.  Deactivates the
/// TLS flag on drop, so a panic inside the rule cannot leave collection turned
/// on for a later call.
pub(crate) struct RcReadGuard;

impl Drop for RcReadGuard {
    fn drop(&mut self) {
        RC_READ_ACTIVE.with(|a| a.set(false));
    }
}

pub(crate) fn rc_read_begin() -> RcReadGuard {
    RC_READ_VNS.with(|s| s.borrow_mut().clear());
    RC_READ_OPS.with(|s| s.borrow_mut().clear());
    RC_READ_ACTIVE.with(|a| a.set(true));
    RcReadGuard
}

pub(crate) fn rc_read_end() -> (
    crate::kuna_fasthash::FxHashSet<VarnodeId>,
    crate::kuna_fasthash::FxHashSet<OpId>,
) {
    RC_READ_ACTIVE.with(|a| a.set(false));
    let vns = RC_READ_VNS.with(|s| std::mem::take(&mut *s.borrow_mut()));
    let ops = RC_READ_OPS.with(|s| std::mem::take(&mut *s.borrow_mut()));
    (vns, ops)
}
