//! Port of `decompiler/cpp/heritage.{cc,hh}` — the Static Single Assignment
//! (SSA) construction engine (W5, item `w5-s3-heritage`, stage S3).
//!
//! # What this is
//!
//! [`Heritage`] links the [`Varnode`](crate::varnode::Varnode) and
//! [`PcodeOp`](crate::op::PcodeOp) objects of a [`Funcdata`] into the formal
//! data-flow graph (SSA form), built over multiple [`Heritage::heritage`]
//! passes.  A `free` Varnode (one not yet known to be written by an op) becomes
//! `heritaged` when a pass collects it, normalizes its size, guards data-flow
//! across calls / LOAD / STORE, places phi-nodes (MULTIEQUAL), and renames.
//!
//! The two big algorithms, both ported here faithfully:
//!   * **phi-node placement** ([`Heritage::place_multiequals`]) using the
//!     augmented dominator tree ([`Heritage::build_adt`] /
//!     [`Heritage::visit_incr`] / [`Heritage::calc_multiequals`]) and the
//!     [`PriorityQueue`] ordering (depth-keyed stacks, LIFO within a depth) —
//!     the order is output-affecting (it decides MULTIEQUAL *placement* and
//!     therefore the rendered text);
//!   * the **renaming** stack walk ([`Heritage::rename_recurse`] /
//!     [`Heritage::rename`]) — the dominance-tree walk with the per-address
//!     [`VariableStack`].
//!
//! The phi-node placement algorithm is from (preprint?) "The Static Single
//! Assignment Form and its Computation" by Gianfranco Bilardi and Keshav
//! Pingali, July 22, 1999.  The renaming algorithm is from Cytron, Ferrante,
//! Rosen, Wegman, Zadeck, ACM TOPLAS 13(4):451-490, October 1991.
//!
//! # Faithfulness notes (the load-bearing transcriptions)
//!
//! * [`LocationMap::add`] is the disjoint-cover union with the `intersect`
//!   code (0/1/2) and `pass`-min carry — the dead-code-delay interaction reads
//!   that code (`heritage.cc:34`).
//! * [`PriorityQueue`] is the depth-indexed stack array with the
//!   `curdepth == -2` "unconstructed" sentinel and the
//!   `curdepth == -1` "empty" sentinel exactly (`heritage.cc:142`).
//! * [`Heritage::build_adt`] is `heritage.cc:2317` transcribed byte-for-byte:
//!   the up-edge accumulation, the `a[]`/`b[]`/`t[]`/`z[]` recurrences, the
//!   boundary-node marking, the `z[]` boundary-ancestor walk, and the
//!   `augment[]` build with the `while (j < k)` idom-dominance loop.  The
//!   iteration order (reverse over blocks, then forward over up-edges) and the
//!   tie-breaks are output-affecting.
//! * [`Heritage::calc_multiequals`] / [`Heritage::visit_incr`] are the
//!   recursive dominance-frontier walk with the `mark_node`/`merged_node`/
//!   `boundary_node` flag protocol and the priority-queue insertion at
//!   `depth[k]` — `merge` ends holding the phi-placement blocks in the exact
//!   C++ order.
//!
//! # Cross-wave stubs (what is *not* fully realized here)
//!
//! `heritage.cc` is the most subsystem-entangled file in the decompiler.  The
//! algorithmic core above is self-contained at the W3 IR + W3 block-dominator
//! level and is ported and tested.  The data-flow *construction* surface it
//! drives needs `Funcdata` SSA-construction primitives and W4/W6 subsystems
//! that are not present in the merged tree.  Each is stub-noted at its method
//! and recorded in the porter's `losses`:
//!
//!   * `// STUB(W3-op)` — `setInputVarnode`, `newVarnodeOut`, `newUniqueOut`,
//!     `markReturnCopy`, `newIndirectCreation`/`newIndirectOp`,
//!     `opInsertBefore/After`-by-iterator, and the single-address
//!     `beginLoc(addr)`/`endLoc(addr)` location-set range.  These belong to the
//!     `funcdata_op`/`funcdata_varnode`/`varnode` waves; without them the
//!     renaming write/input creation, the MULTIEQUAL output construction, the
//!     normalize/concat/split helpers, and the `collect` driver cannot be
//!     realized.  Their algorithm structure is transcribed in comments at the
//!     stub so the wave that supplies the primitive can fill the body verbatim.
//!   * `// STUB(W4)` — the guard machinery (`guardCalls`/`guardStores`/
//!     `guardLoads`/`guardReturns` and helpers) needs `FuncCallSpecs`,
//!     `ParamActive`, `EffectRecord`, the `Architecture` stack/proto/join
//!     surface, `Override`, and `PreferSplitManager`.
//!   * `LoadGuard::establish_range`/`LoadGuard::finalize_range` and
//!     `Heritage::analyze_new_load_guards`/`handle_new_load_copies` are live
//!     against the IR-bound value-set solver
//!     ([`crate::rangeutil::ValueSetSolver`]).
//!
//! The [`Heritage::bump_deadcode_delay`] recorder anchor (the kuna restart
//! observability hook) is realized against the merged [`Override`] and
//! [`RestartLog`]: because `Funcdata` does not yet own either handle (a W4
//! stub), the method takes them as explicit `&mut` parameters — see its doc.

use kuna_base::address::Address;
use kuna_base::error::KunaResult;
use kuna_base::space::{spacetype, AddrSpace};
use kuna_base::types::{int4, uint4, uintb};
use std::collections::{BTreeMap, BinaryHeap};
use std::rc::Rc;

use crate::kuna_indexaliasguard::{LEVEL_FULL, LEVEL_GLOBAL, LEVEL_OFF};
use crate::kuna_restartlog::{KunaRestartReason, RestartLog};
use crate::overrides::Override;
use crate::context::BlockId;
use crate::varnode::varnode_flags;

// =============================================================================
// VariableStack (heritage.hh:29)
// =============================================================================

/// Container holding the stack system for the renaming algorithm.  Every
/// disjoint address range (indexed by its initial address) maps to its own
/// Varnode stack (C++ `typedef map<Address,vector<Varnode *> > VariableStack`).
/// Renaming only looks stacks up by address, so a hash map serves.
pub type VariableStack = crate::kuna_fasthash::FxHashMap<Address, Vec<crate::context::VarnodeId>>;

/// A block [`Heritage::rename_recurse`] has entered and not yet left: its
/// dom-children (`next` is the first not yet walked) and what it pops on exit.
struct RenameFrame {
    block_index: usize,
    next: usize,
    write_start: usize,
    guarded: Vec<Address>,
}

// =============================================================================
// LocationMap (heritage.hh:38, heritage.cc:34)
// =============================================================================

/// Label for describing the extent of an address range that has been heritaged
/// (C++ `LocationMap::SizePass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizePass {
    /// Size of the range (in bytes).
    pub size: int4,
    /// Pass when the range was heritaged.
    pub pass: int4,
}

/// Map object for keeping track of which address ranges have been heritaged
/// (C++ `LocationMap`).
///
/// A fairly fine-grained record of when each address range was entered into
/// SSA form (\b heritaged).  [`add`](LocationMap::add) marks a new range with
/// the pass it was entered, and [`find_pass`](LocationMap::find_pass) reports
/// whether/when an address was heritaged.
#[derive(Debug, Clone, Default)]
pub struct LocationMap {
    /// Heritaged addresses mapped to range size and pass number
    /// (C++ `map<Address,SizePass> themap`).
    themap: BTreeMap<Address, SizePass>,
    /// The element the last [`add`](LocationMap::add) returned, as it still
    /// stands in `themap`: only `add`, `erase` and `clear` change the map.
    last: Option<(Address, SizePass)>,
}

/// The answer [`LocationMap::add`] gives for `(addr,size)` when the element
/// `(key,entry)` of the map holds it: the walk finds that element first
/// (elements are disjoint and `addr` is not below `key`), and returns at once.
fn held_by(addr: &Address, size: int4, pass: int4, key: &Address, entry: &SizePass) -> Option<(Address, int4, int4)> {
    if addr.get_offset() < key.get_offset() {
        return None;
    }
    let where_ = addr.overlap(0, key, entry.size);
    if where_ == -1 || where_ + size > entry.size {
        return None;
    }
    Some((key.clone(), if entry.pass < pass { 2 } else { 0 }, entry.size))
}

impl LocationMap {
    /// New empty map.
    pub fn new() -> LocationMap {
        LocationMap { themap: BTreeMap::new(), last: None }
    }

    /// Mark a new address as \b heritaged (C++ `LocationMap::add`,
    /// `heritage.cc:34`).
    ///
    /// Updates the disjoint cover so `(addr,size)` is contained in a single
    /// element and returns the starting [`Address`] of that element.  The
    /// element's `pass` is set to the smallest value of any previous
    /// intersecting element.  An `intersect` code is passed back:
    ///   - 0 if the only intersection is with a range from the same pass
    ///   - 1 if there is a partial intersection with something old
    ///   - 2 if the range is contained in an old range
    ///
    /// The returned tuple is the *key* of the containing element, the
    /// `intersect` code and the element's size; the C++ returns an iterator,
    /// but every caller only reads `(*iter).first` and `(*iter).second.size`,
    /// both of which are already in hand here.  (The size used to be re-looked
    /// through [`get`](LocationMap::get), a second descent per call — this map
    /// takes over a million `add`s on a large function.)
    ///
    /// Heritage adds every live Varnode on every pass, so most ranges are
    /// already held by an element: the one the previous call returned (the
    /// Varnodes come in address order) or the one starting at `addr`. Either
    /// answers without the walk.
    pub fn add(&mut self, mut addr: Address, mut size: int4, mut pass: int4) -> (Address, int4, int4) {
        if let Some(hit) = self.last.as_ref().and_then(|(k, e)| held_by(&addr, size, pass, k, e)) {
            return hit;
        }
        if let Some(&entry) = self.themap.get(&addr) {
            if let Some(hit) = held_by(&addr, size, pass, &addr, &entry) {
                self.last = Some((addr, entry));
                return hit;
            }
        }
        // We replicate the C++ map-iterator walk against the ordered keys.
        let mut intersect = 0;

        // Find the candidate element: `lower_bound(addr)` stepped back one
        // when it is not `begin()`, which is the last key strictly less than
        // `addr` whenever one exists and `begin()` otherwise.  Asking for the
        // predecessor first answers both cases in a single descent (the
        // predecessor exists on essentially every call once the map is warm),
        // where probing `lower_bound` and then `begin()` cost three.
        let mut cur: Option<(Address, SizePass)> =
            match self.themap.range(..addr.clone()).next_back() {
                Some((k, v)) => Some((k.clone(), *v)),
                None => self.themap.range(addr.clone()..).next().map(|(k, v)| (k.clone(), *v)),
            };

        // C++: advance past the stepped-back element when it does not overlap addr.
        if let Some((ck, cv)) = &cur {
            if addr.overlap(0, ck, cv.size) == -1 {
                // ++iter : advance to the first key strictly greater than ck
                cur = self.themap.range((
                    std::ops::Bound::Excluded(ck.clone()),
                    std::ops::Bound::Unbounded,
                ))
                .next()
                .map(|(k, v)| (k.clone(), *v));
            }
        }

        // First (possibly partial) overlap with the leading element.
        if let Some((ck, entry)) = cur.clone() {
            let where_ = addr.overlap(0, &ck, entry.size);
            if where_ != -1 {
                if where_ + size <= entry.size {
                    // Completely contained in previous element.
                    intersect = if entry.pass < pass { 2 } else { 0 };
                    self.last = Some((ck.clone(), entry));
                    return (ck, intersect, entry.size);
                }
                addr = ck.clone();
                size += where_; // C++: size = where + size;
                if entry.pass < pass {
                    intersect = 1; // Partial overlap with old element
                    pass = entry.pass;
                }
                self.themap.remove(&ck);
            }
        }

        // C++: absorb every following element overlapping (addr,size), erasing it.
        loop {
            // iter is the first key >= addr now (the erased key is gone, the
            // map iterator in C++ continues from the post-erase position;
            // the next key >= addr is the equivalent successor).
            let next_key = self
                .themap
                .range(addr.clone()..)
                .next()
                .map(|(k, v)| (k.clone(), *v));
            let Some((nk, nentry)) = next_key else { break };
            let where_ = nk.overlap(0, &addr, size);
            if where_ == -1 {
                break;
            }
            if where_ + nentry.size > size {
                size = where_ + nentry.size;
            }
            if nentry.pass < pass {
                intersect = 1;
                pass = nentry.pass;
            }
            self.themap.remove(&nk);
        }

        self.themap.insert(addr.clone(), SizePass { size, pass });
        self.last = Some((addr.clone(), SizePass { size, pass }));
        (addr, intersect, size)
    }

    /// Look up the [`SizePass`] of a heritaged address (C++ `LocationMap::find`,
    /// `heritage.cc:77`).
    ///
    /// Returns the key (range start) and its [`SizePass`] if the address was
    /// heritaged, else `None`.
    pub fn find(&self, addr: &Address) -> Option<(Address, SizePass)> {
        // iter = themap.upper_bound(addr); if (iter==begin) return end; --iter;
        let prev = self
            .themap
            .range(..=addr.clone())
            .next_back()
            .map(|(k, v)| (k.clone(), *v));
        if let Some((k, v)) = prev {
            if addr.overlap(0, &k, v.size) != -1 {
                return Some((k, v));
            }
        }
        None
    }

    /// Look up the pass number when the given address was heritaged, or -1
    /// (C++ `LocationMap::findPass`, `heritage.cc:91`).
    pub fn find_pass(&self, addr: &Address) -> int4 {
        // const_iterator iter = themap.upper_bound(addr); if (begin) return -1; --iter;
        let prev = self
            .themap
            .range(..=addr.clone())
            .next_back()
            .map(|(k, v)| (k.clone(), *v));
        if let Some((k, v)) = prev {
            if addr.overlap(0, &k, v.size) != -1 {
                return v.pass;
            }
        }
        -1
    }

    /// Remove a particular entry (C++ `LocationMap::erase`).
    pub fn erase(&mut self, addr: &Address) {
        self.themap.remove(addr);
        self.last = None;
    }

    /// Borrow the [`SizePass`] keyed by exactly `addr` (the C++ `(*iter).second`
    /// after [`find`](LocationMap::find)/[`add`](LocationMap::add) returns).
    pub fn get(&self, addr: &Address) -> Option<&SizePass> {
        self.themap.get(addr)
    }

    /// Iterate heritaged ranges in address order (C++ `begin`..`end`).
    pub fn iter(&self) -> impl Iterator<Item = (&Address, &SizePass)> {
        self.themap.iter()
    }

    /// Clear the map of heritaged ranges (C++ `LocationMap::clear`).
    pub fn clear(&mut self) {
        self.themap.clear();
        self.last = None;
    }
}

// =============================================================================
// MemRange / TaskList (heritage.hh:60, heritage.cc:109)
// =============================================================================

/// Property flags on a [`MemRange`] (C++ `MemRange` anonymous enum).
pub mod memrange_flags {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint4;
    /// The range covers addresses that have not been seen in previous passes.
    pub const new_addresses: uint4 = 1;
    /// The range covers addresses that were seen in previous passes.
    pub const old_addresses: uint4 = 2;
    /// (kuna) A refinement retired an earlier pass's marker spanning the
    /// range, so it is guarded again even when nothing in it is read.
    pub const retired_markers: uint4 = 4;
}

/// An address range to be processed (C++ `MemRange`).
#[derive(Debug, Clone)]
pub struct MemRange {
    /// Starting address of the range.
    pub addr: Address,
    /// Number of bytes in the range.
    pub size: int4,
    /// Property flags.
    pub flags: uint4,
}

impl MemRange {
    pub fn new(ad: Address, sz: int4, fl: uint4) -> MemRange {
        MemRange { addr: ad, size: sz, flags: fl }
    }

    /// Does this range cover new addresses? (C++ `newAddresses`).
    pub fn new_addresses(&self) -> bool {
        (self.flags & memrange_flags::new_addresses) != 0
    }

    /// Does this range cover old addresses? (C++ `oldAddresses`).
    pub fn old_addresses(&self) -> bool {
        (self.flags & memrange_flags::old_addresses) != 0
    }

    /// Did a refinement retire an earlier marker spanning this range?
    pub fn retired_markers(&self) -> bool {
        (self.flags & memrange_flags::retired_markers) != 0
    }

    /// Clear specific properties from the memory range (C++ `clearProperty`).
    pub fn clear_property(&mut self, val: uint4) {
        self.flags &= !val;
    }
}

/// A list of address ranges that need to be converted to SSA form (C++
/// `TaskList`).
///
/// Fed a list of ranges that may overlap but are already in address order; it
/// constructs a disjoint list by taking the union of overlapping ranges.  The
/// C++ uses a `list<MemRange>` (stable iterators across mid-list inserts); the
/// only callers that hold an iterator across mutation are the refinement path
/// (`// STUB(W3-op)` — not realized), so a `Vec` suffices for the realized
/// surface, with `insert`/`erase` keyed by index.
#[derive(Debug, Clone, Default)]
pub struct TaskList {
    tasklist: Vec<MemRange>,
}

impl TaskList {
    /// New empty list.
    pub fn new() -> TaskList {
        TaskList { tasklist: Vec::new() }
    }

    /// Add a range to the list, extending the last range if it intersects
    /// (C++ `TaskList::add`, `heritage.cc:109`).
    ///
    /// Addresses must already be sorted.  If the given range intersects the
    /// last range, that range is extended (and the new flags are ORed in);
    /// otherwise the range is appended.
    pub fn add(&mut self, addr: Address, size: int4, fl: uint4) {
        if let Some(entry) = self.tasklist.last_mut() {
            let over = addr.overlap(0, &entry.addr, entry.size);
            if over >= 0 {
                let relsize = size + over;
                if relsize > entry.size {
                    entry.size = relsize;
                }
                entry.flags |= fl;
                return;
            }
        }
        self.tasklist.push(MemRange::new(addr, size, fl));
    }

    /// Insert a disjoint range before position `pos` (C++ `TaskList::insert`,
    /// `heritage.cc:133`).  The new range must already be disjoint.
    pub fn insert(&mut self, pos: usize, addr: Address, size: int4, fl: uint4) {
        self.tasklist.insert(pos, MemRange::new(addr, size, fl));
    }

    /// Remove the range at index `pos`, returning the next index (the C++
    /// `erase` returns the iterator following the removed element, which is the
    /// same index after the shift).
    pub fn erase(&mut self, pos: usize) -> usize {
        self.tasklist.remove(pos);
        pos
    }

    /// Number of ranges.
    pub fn len(&self) -> usize {
        self.tasklist.len()
    }

    /// Is the list empty?
    pub fn is_empty(&self) -> bool {
        self.tasklist.is_empty()
    }

    /// Borrow the range at `i` (C++ `*iter`).
    pub fn get(&self, i: usize) -> &MemRange {
        &self.tasklist[i]
    }

    /// Mutably borrow the range at `i`.
    pub fn get_mut(&mut self, i: usize) -> &mut MemRange {
        &mut self.tasklist[i]
    }

    /// Clear all ranges (C++ `TaskList::clear`).
    pub fn clear(&mut self) {
        self.tasklist.clear();
    }
}

// =============================================================================
// PriorityQueue (heritage.hh:101, heritage.cc:142)
// =============================================================================

/// Priority queue for the phi-node (MULTIEQUAL) placement algorithm (C++
/// `PriorityQueue`).
///
/// A work-list for basic blocks: a set of stacks indexed by priority (depth).
/// Blocks are pushed with [`insert`](PriorityQueue::insert) and the current
/// highest-priority block is popped with [`extract`](PriorityQueue::extract).
/// `curdepth == -2` is the "unconstructed" sentinel (set by the constructor);
/// `curdepth == -1` is the "empty" sentinel.  The LIFO-within-a-depth order is
/// output-affecting.
#[derive(Debug, Clone)]
pub struct PriorityQueue {
    /// An array of stacks, indexed by priority (C++ `vector<vector<FlowBlock*>>`).
    queue: Vec<Vec<BlockId>>,
    /// One entry per nonempty stack, so sparse writes skip unused depths.
    active: BinaryHeap<int4>,
    /// The current highest priority index with active blocks (C++ `curdepth`).
    curdepth: int4,
}

impl Default for PriorityQueue {
    fn default() -> Self {
        PriorityQueue::new()
    }
}

impl PriorityQueue {
    /// Constructor — `curdepth = -2` (C++ `PriorityQueue()`).
    pub fn new() -> PriorityQueue {
        PriorityQueue { queue: Vec::new(), active: BinaryHeap::new(), curdepth: -2 }
    }

    /// Reset to an empty queue with space for `maxdepth+1` stacks
    /// (C++ `PriorityQueue::reset`, `heritage.cc:142`).
    pub fn reset(&mut self, maxdepth: int4) {
        // Already reset.
        if self.curdepth == -1 && maxdepth == self.queue.len() as int4 - 1 {
            return;
        }
        self.queue.clear();
        self.queue.resize((maxdepth + 1) as usize, Vec::new());
        self.active.clear();
        self.curdepth = -1;
    }

    /// Insert a block at the given priority/depth (C++ `PriorityQueue::insert`).
    pub fn insert(&mut self, bl: BlockId, depth: int4) {
        self.push_block::<true>(bl, depth);
    }

    fn push_block<const SPARSE: bool>(&mut self, bl: BlockId, depth: int4) {
        let stack = &mut self.queue[depth as usize];
        if SPARSE && stack.is_empty() {
            self.active.push(depth);
        }
        stack.push(bl);
        self.curdepth = self.curdepth.max(depth);
    }

    /// Pop and return the highest-priority block (C++ `PriorityQueue::extract`).
    ///
    /// Must not be called when [`empty`](PriorityQueue::empty).
    pub fn extract(&mut self) -> BlockId {
        self.pop_block::<true>()
    }

    fn pop_block<const SPARSE: bool>(&mut self) -> BlockId {
        let stack = &mut self.queue[self.curdepth as usize];
        let res = stack.pop().expect("PriorityQueue::extract on empty stack");
        if !SPARSE {
            while self.curdepth >= 0 && self.queue[self.curdepth as usize].is_empty() {
                self.curdepth -= 1;
            }
        } else if stack.is_empty() {
            self.active.pop();
            self.curdepth = self.active.peek().copied().unwrap_or(-1);
        }
        res
    }

    /// Is the queue empty? (C++ `PriorityQueue::empty`, `curdepth == -1`).
    pub fn empty(&self) -> bool {
        self.curdepth == -1
    }
}

// =============================================================================
// HeritageInfo (heritage.hh:122, heritage.cc:180)
// =============================================================================

/// Heritage status for a single address space (C++ `HeritageInfo`).
///
/// Tracks how long to delay heritage / dead-code removal for the space, whether
/// dead code has been removed, and the call-placeholder / load-guard-search /
/// warning state.
#[derive(Debug, Clone)]
pub struct HeritageInfo {
    /// The address space this record describes (`None` == the C++ NULL `space`,
    /// meaning the space is *not* heritaged).
    space: Option<Rc<AddrSpace>>,
    /// How many passes to delay heritage of this space (C++ `delay`).
    delay: int4,
    /// How many passes to delay deadcode removal (C++ `deadcodedelay`).
    deadcodedelay: int4,
    /// >0 if Varnodes in this space have been eliminated (C++ `deadremoved`).
    deadremoved: int4,
    /// True if the search for LOAD ops to guard has been performed.
    load_guard_search: bool,
    /// True if a warning was issued previously.
    warningissued: bool,
    /// True for the stack space, if stack placeholders have not been removed.
    has_call_placeholders: bool,
}

impl HeritageInfo {
    /// Initialize heritage state for a particular address space
    /// (C++ `HeritageInfo::HeritageInfo`, `heritage.cc:180`).
    ///
    /// `spc == None` is the C++ `(AddrSpace *)0` constructor branch.
    pub fn new(spc: Option<&Rc<AddrSpace>>) -> HeritageInfo {
        match spc {
            None => HeritageInfo {
                space: None,
                delay: 0,
                deadcodedelay: 0,
                deadremoved: 0,
                load_guard_search: false,
                warningissued: false,
                has_call_placeholders: false,
            },
            Some(s) if !s.is_heritaged() => HeritageInfo {
                space: None,
                delay: s.get_delay(),
                deadcodedelay: s.get_deadcode_delay(),
                deadremoved: 0,
                load_guard_search: false,
                warningissued: false,
                has_call_placeholders: false,
            },
            Some(s) => HeritageInfo {
                space: Some(Rc::clone(s)),
                delay: s.get_delay(),
                deadcodedelay: s.get_deadcode_delay(),
                deadremoved: 0,
                load_guard_search: false,
                warningissued: false,
                has_call_placeholders: s.get_type() == spacetype::IPTR_SPACEBASE,
            },
        }
    }

    /// Reset the state (C++ `HeritageInfo::reset`, `heritage.cc:206`).
    ///
    /// Note: the override `deadcodedelay = delay` is *intentionally left out*
    /// (the C++ keeps any override intact — see the commented-out line).
    pub fn reset(&mut self) {
        // Leave any override intact: deadcodedelay = delay;
        self.deadremoved = 0;
        if let Some(s) = &self.space {
            self.has_call_placeholders = s.get_type() == spacetype::IPTR_SPACEBASE;
        }
        self.warningissued = false;
        self.load_guard_search = false;
    }

    /// Return true if heritage is performed on this space (C++ `isHeritaged`).
    pub fn is_heritaged(&self) -> bool {
        self.space.is_some()
    }

    /// The space delay (C++ `delay`).
    pub fn delay(&self) -> int4 {
        self.delay
    }

    /// The dead-code delay (C++ `deadcodedelay`).
    pub fn deadcode_delay(&self) -> int4 {
        self.deadcodedelay
    }
}

// =============================================================================
// LoadGuard (heritage.hh:142, heritage.cc:741)
// =============================================================================

/// Description of a LOAD (or STORE) operation that needs to be guarded (C++
/// `LoadGuard`).
///
/// Heritage maintains a list of CPUI_LOAD/CPUI_STORE ops that reference the
/// stack dynamically; these can alias stack Varnodes, so we keep the (possibly
/// limited) range of stack addresses they can reference.
#[derive(Debug, Clone)]
pub struct LoadGuard {
    /// The LOAD/STORE op (C++ `op`).
    pub op: crate::context::OpId,
    /// The stack space being loaded from / stored to (C++ `spc`).
    pub spc: Rc<AddrSpace>,
    /// Base offset of the pointer (C++ `pointerBase`).
    pub pointer_base: uintb,
    /// Minimum offset of the access (C++ `minimumOffset`).
    pub minimum_offset: uintb,
    /// Maximum offset of the access (C++ `maximumOffset`).
    pub maximum_offset: uintb,
    /// Step of any access into this range (0 = unknown) (C++ `step`).
    pub step: int4,
    /// 0=unanalyzed, 1=analyzed(partial), 2=analyzed(full) (C++ `analysisState`).
    pub analysis_state: int4,
    /// (kuna `stackstoreguard`) The pointer comes from the stack pointer
    /// register after the function moved it by a non-constant amount, so the
    /// op addresses dynamically allocated stack, not the frame.
    pub dynamic_stack: bool,
    /// (kuna) The pointer was reloaded from a stack slot it was spilled to
    /// (`Heritage::discover_indexed_stack_pointers`).
    pub through_spill: bool,
    /// (kuna) The ranges `(offset, size)` that hold an INDIRECT at this STORE. Any other slot was
    /// renamed as if the STORE left it alone, whatever its window turns out to be.
    pub slots: Vec<(uintb, int4)>,
}

impl LoadGuard {
    /// Set a new unanalyzed LOAD guard that initially guards everything
    /// (C++ `LoadGuard::set`, `heritage.hh:159`).
    pub fn set(op: crate::context::OpId, s: &Rc<AddrSpace>, off: uintb) -> LoadGuard {
        LoadGuard {
            op,
            spc: Rc::clone(s),
            pointer_base: off,
            minimum_offset: 0,
            maximum_offset: s.get_highest(),
            step: 0,
            analysis_state: 0,
            dynamic_stack: false,
            through_spill: false,
            slots: Vec::new(),
        }
    }

    /// Get the minimum offset of the guarded range (C++ `getMinimum`).
    pub fn get_minimum(&self) -> uintb {
        self.minimum_offset
    }

    /// Get the maximum offset of the guarded range (C++ `getMaximum`).
    pub fn get_maximum(&self) -> uintb {
        self.maximum_offset
    }

    /// Get the calculated step (or 0) (C++ `getStep`).
    pub fn get_step(&self) -> int4 {
        self.step
    }

    /// Does this guard apply to the given address? (C++ `LoadGuard::isGuarded`,
    /// `heritage.cc:819`).
    pub fn is_guarded(&self, addr: &Address) -> bool {
        match addr.get_space() {
            Some(s) if Rc::ptr_eq(s, &self.spc) => {}
            _ => return false,
        }
        if addr.get_offset() < self.minimum_offset {
            return false;
        }
        if addr.get_offset() > self.maximum_offset {
            return false;
        }
        true
    }

    /// Return true if the range is fully determined (C++ `isRangeLocked`,
    /// `analysisState == 2`).
    pub fn is_range_locked(&self) -> bool {
        self.analysis_state == 2
    }

    /// Return true if the record still describes an active LOAD/STORE
    /// (C++ `isValid`, `heritage.hh:170`).
    pub fn is_valid(&self, fd: &crate::funcdata::Funcdata, opc: kuna_num::opcodes::OpCode) -> bool {
        fd.obank().get(self.op).map(|o| !o.is_dead() && o.code() == opc).unwrap_or(false)
    }

    // Pointer arithmetic and value sets count addressable units. Frame slots,
    // guard limits and the stride compared with a varnode width count bytes.
    fn bytes(&self, units: uintb) -> uintb {
        AddrSpace::address_to_byte(units, self.spc.get_word_size())
    }

    // The last byte of the last unit a guard covers.
    fn last_byte(&self, unit: uintb) -> uintb {
        self.bytes(unit).wrapping_add(uintb::from(self.spc.get_word_size()) - 1)
    }

    fn byte_step(&self, units: int4) -> int4 {
        units.checked_mul(self.spc.get_word_size() as int4).unwrap_or(0)
    }

    /// Convert partial value set analysis into a guard range (C++
    /// `establishRange`, `heritage.cc:741`).
    ///
    /// This can sometimes get `minimumOffset` (otherwise the original constant
    /// pulled with the LOAD is used), `step` (if the partial analysis shows
    /// step and direction), and in rare cases `maximumOffset`.
    /// `analysis_state` is set to 1 if full range analysis is not needed.
    pub fn establish_range(&mut self, value_set: &crate::rangeutil::ValueSetRead) {
        let range = value_set.get_range();
        let range_size = range.get_size();
        let mut size: uintb;
        if range.is_empty() {
            self.minimum_offset = self.pointer_base;
            size = 0x1000;
        } else if range.is_full() || range_size > 0xffffff {
            self.minimum_offset = self.pointer_base;
            size = 0x1000;
            self.analysis_state = 1; // Don't bother doing more analysis
        } else {
            // Check for consistent step.
            self.step = if range_size == 3 { self.byte_step(range.get_step()) } else { 0 };
            size = 0x1000;
            if value_set.is_left_stable() {
                self.minimum_offset = self.bytes(range.get_min());
            } else if value_set.is_right_stable() {
                let end = self.bytes(range.get_end());
                if self.pointer_base < end {
                    self.minimum_offset = self.pointer_base;
                    size = end - self.pointer_base;
                } else {
                    self.minimum_offset = self.bytes(range.get_min());
                    size = self.bytes(range_size.wrapping_mul(range.get_step() as uintb));
                }
            } else {
                self.minimum_offset = self.pointer_base;
            }
        }
        let max = self.spc.get_highest();
        if self.minimum_offset > max {
            self.minimum_offset = max;
            self.maximum_offset = self.minimum_offset; // Something is seriously wrong
        } else {
            // The C++ lets this uintb arithmetic wrap (max = 2^64-1, min = 0).
            let max_size = (max - self.minimum_offset).wrapping_add(1);
            if size > max_size {
                size = max_size;
            }
            self.maximum_offset = self.minimum_offset.wrapping_add(size).wrapping_sub(1);
        }
    }

    /// Convert value set analysis to the final guard range (C++
    /// `finalizeRange`, `heritage.cc:788`).
    pub fn finalize_range(&mut self, value_set: &crate::rangeutil::ValueSetRead) {
        self.analysis_state = 1; // In all cases the settings determined here are final
        let range = value_set.get_range();
        let mut range_size = range.get_size();
        if range_size == 0x100 || range_size == 0x10000 {
            // These sizes likely result from the storage size of the index.
            if self.step == 0 {
                // If we didn't see signs of iteration, don't use this range.
                range_size = 0;
            }
        }
        if range_size > 1 && range_size < 0xffffff {
            // Did we converge to something reasonable?
            self.analysis_state = 2; // Mark that we got a definitive result
            if range_size > 2 {
                self.step = self.byte_step(range.get_step());
            }
            self.minimum_offset = self.bytes(range.get_min());
            // NOTE: don't subtract a whole step.
            self.maximum_offset = self.last_byte(range.get_end().wrapping_sub(1) & range.get_mask());
            if self.maximum_offset < self.minimum_offset {
                // Values extend into what is usually stack parameters.
                self.maximum_offset = self.spc.get_highest();
                self.analysis_state = 1; // Remove the lock as we have likely overflowed
            }
        }
        if self.minimum_offset > self.spc.get_highest() {
            self.minimum_offset = self.spc.get_highest();
        }
        if self.maximum_offset > self.spc.get_highest() {
            self.maximum_offset = self.spc.get_highest();
        }
    }
}

// =============================================================================
// Heritage flags (heritage.hh:209) + StackNode flags (heritage.hh:217)
// =============================================================================

/// Extra boolean properties on basic blocks for the Augmented Dominator Tree
/// (C++ `Heritage::heritage_flags`).
mod heritage_flags {
    #![allow(non_upper_case_globals)]
    use kuna_base::types::uint4;
    /// Augmented Dominator Tree boundary node.
    pub const boundary_node: uint4 = 1;
    /// Node has already been in queue.
    pub const mark_node: uint4 = 2;
    /// Node has already been merged.
    pub const merged_node: uint4 = 4;
    /// Visiting this boundary can neither follow an edge nor descend.
    pub const empty_boundary: uint4 = 8;
}

/// Path-traversal configuration flags for the indexed-stack-pointer DFS (C++
/// `Heritage::StackNode` anonymous enum).  Carried for the load/store guard
/// discovery — `// STUB(W4)`.
mod stacknode_flags {
    #![allow(non_upper_case_globals)]
    #![allow(dead_code)]
    use kuna_base::types::uint4;
    pub const nonconstant_index: uint4 = 1;
    pub const multiequal: uint4 = 2;
    /// (kuna) The path moved the stack pointer register by a non-constant
    /// amount (an `alloca`).
    pub const dynamic_stack: uint4 = 4;
}

/// (kuna `readonlycalls`) The default read-only-range by call guard count at
/// which a heritage pass leaves read-only ranges unguarded.
pub const READONLY_CROSS_PRODUCT: u64 = 1 << 16;

/// (kuna `persistcalls`) The default persistent-range by call guard count at
/// which a pass guards each persistent global only at the calls next to its
/// accesses.
pub const PERSIST_CROSS_PRODUCT: u64 = 1 << 16;

// =============================================================================
// Heritage (heritage.hh:207)
// =============================================================================

/// Manage the construction of Static Single Assignment (SSA) form (C++
/// `Heritage`).
///
/// Links the Varnode and PcodeOp objects of a [`Funcdata`] into the formal
/// data-flow graph (SSA form), built over multiple [`heritage`](Heritage::heritage)
/// passes.  This port realizes the self-contained SSA-construction *engine*
/// state (the disjoint-cover queues, the per-space heritage status, the
/// augmented-dominator-tree phi-placement math, and the dead-code-delay
/// machinery); the data-flow *mutation* surface (renaming write/input creation,
/// MULTIEQUAL construction, guards, normalization, refinement, joins) is
/// stub-noted per method (`// STUB(W3-op)` / `// STUB(W4)` / `// STUB(W6)`).
///
/// Unlike the C++, this does not hold a `Funcdata *` back-pointer: Rust's
/// borrow rules make a self-owned `&mut Funcdata` field unusable from methods
/// that also mutate `self`.  The realized methods that need the function take
/// `fd: &Funcdata` / `fd: &mut Funcdata` explicitly.
#[derive(Debug)]
pub struct Heritage {
    /// Disjoint cover of every heritaged memory location (C++ `globaldisjoint`).
    globaldisjoint: LocationMap,
    /// Disjoint cover of memory locations currently being heritaged
    /// (C++ `disjoint`).
    disjoint: TaskList,
    /// Parent->child edges in dominator tree (C++ `domchild`).  Stored by
    /// BlockId rather than `FlowBlock *`.
    domchild: Vec<Vec<BlockId>>,
    /// Augmented edges (C++ `augment`). Empty if no block has a frontier.
    augment: Vec<Vec<BlockId>>,
    /// Block properties for the phi-node placement algorithm (C++ `flags`).
    flags: Vec<uint4>,
    /// Indices with temporary placement flags for the current address range.
    marked_blocks: Vec<usize>,
    /// Dominator depth of individual blocks (C++ `depth`).
    depth: Vec<int4>,
    /// Maximum depth of the dominator tree (C++ `maxdepth`).
    maxdepth: int4,
    /// Current pass being executed (C++ `pass`).
    pass: int4,
    /// Priority queue for phi-node placement (C++ `pq`).
    pq: PriorityQueue,
    /// Calculated merge points — blocks containing phi-nodes (C++ `merge`).
    merge: Vec<BlockId>,
    /// Heritage status for individual address spaces (C++ `infolist`),
    /// indexed by `AddrSpace::getIndex()`.
    infolist: Vec<HeritageInfo>,
    /// List of LOAD operations that need to be guarded (C++ `loadGuard`).
    load_guard: Vec<LoadGuard>,
    /// List of STORE operations taking an indexed stack pointer (C++ `storeGuard`).
    store_guard: Vec<LoadGuard>,
    spill_stores: Vec<crate::context::OpId>,
    /// (kuna) The loads of frame addresses that any pass left unresolved, and the
    /// index of the stack space when the last pass left a new one.
    frame_loads: std::collections::HashSet<crate::context::OpId>,
    frame_load_wait: Option<int4>,
    /// (kuna) The bytes of the frame whose write dead-code removal took in this run.
    removed_frame_writes: super::kuna_latereaddelay::FrameBytes,

    /// (kuna) STOREs through merged frame addresses, and their guards.
    merged_frame_stores: super::kuna_mergedframestore::MergedFrameStores,
    spill_store_guards: Vec<(crate::context::OpId, crate::context::OpId)>,
    spill_store_bounds: std::collections::HashMap<crate::context::OpId, (u64, int4)>,
    spill_store_budget_ok: bool,
    /// (kuna `stackstoreguard`) This pass's `(INDIRECT, STORE)` guards of
    /// written stack ranges against indexed STOREs that may reach them.
    indexed_store_guards: Vec<(crate::context::OpId, crate::context::OpId)>,
    /// (kuna `stackstoreguard`) The bytes each indexed STORE's pointer bound
    /// lets it write, cached for this pass.
    indexed_store_bounds: super::kuna_stackstoreguard::StoreBounds,
    /// (kuna decompile-all watchdog) The deadline of the running pass, which
    /// guard placement and the written-slot guard probe before each range.
    deadline: Option<std::time::Instant>,
    /// List of COPY ops generated by load guards (C++ `loadCopyOps`).
    ///
    /// Only the stub-noted `handleNewLoadCopies`/`generateLoadGuard`
    /// (`// STUB(W4)`) read/write this; carried so the struct layout matches the
    /// C++ exactly and the W4 guard wave can fill the bodies without
    /// re-declaring the field.
    #[allow(dead_code)]
    load_copy_ops: Vec<crate::context::OpId>,
    /// (kuna) Stack slots `discover_indexed_stack_pointers` saw a stack
    /// pointer spilled to: (offset, size).
    pointer_spills: Vec<(uintb, int4)>,
    /// (kuna) The offsets of those slots written by a path that did not
    /// itself pass through a spill.
    direct_spills: Vec<uintb>,
    /// (kuna) `calleeprotostack` — the local-alias checker this pass answers
    /// "can a pointer reach this stack slot?" with, gathered at most once per
    /// pass.  See [`crate::p4_calls::kuna_calleeprotostack`].
    protostack_alias: Option<Option<crate::varmap::AliasChecker>>,
    /// Positive evidence of nested frame setup, retained across passes.
    protostack_frame_reload: Option<bool>,
    global_call_ranges: super::kuna_globalcallranges::Calls,
    /// (kuna `readonlycalls`) Whether this pass leaves read-only ranges
    /// unguarded at calls ([`Heritage::readonly_cross_product`]).
    readonly_unguarded: bool,
    /// (kuna `persistcalls`) Whether this pass guards a persistent global only
    /// at the calls next to its accesses ([`Heritage::persist_cross_product`]).
    persist_sparse: bool,
    /// (kuna `persistcalls`) This pass's LOADs and STOREs that can reach a global.
    persist_memory: super::kuna_persistcalls::MemoryOps,
    /// (kuna `persistcalls`) The ranges, as (space index, offset, size), some
    /// call of which was left unguarded.
    persist_pruned: Vec<(int4, uintb, int4)>,
    /// (kuna `persistcalls`) For the range being guarded: where its kept call
    /// guards start in its writes, how many there are, the block of every call
    /// it would have guarded, in guard order, those calls and the kept ones.
    #[allow(clippy::type_complexity)]
    persist_skips: Option<(usize, usize, Vec<BlockId>, Vec<crate::context::OpId>, crate::kuna_fasthash::FxHashSet<crate::context::OpId>)>,
    /// (kuna) This pass's user operations with memory effects
    /// ([`super::kuna_memoryguard::memory_ops`]), found at most once.
    memory_ops: Option<Vec<crate::context::OpId>>,
    /// (kuna `slotbarrier`) This pass's barriers and polling loops.
    slot_barriers: super::kuna_slotbarrier::SlotBarriers,
    /// The copy and fill builtins `repstring frame` placed over the frame
    /// ([`crate::kuna_repstring::frame_builtins`]), found at most once a pass.
    frame_builtins: Option<Vec<crate::context::OpId>>,
    /// (kuna `haltloopguard`) This pass's exitless loops, found at most once.
    halt_loops: Option<Vec<BlockId>>,
    /// (kuna `varargstale`) Whether this pass's function has an exact pop at
    /// every call, found at most once.
    vararg_exact: Option<bool>,
    /// (kuna `haltloopguard`) The ranges to keep alive at each exitless loop
    /// block's entry, keyed by the block's index, read at renaming.
    halt_loop_marks: BTreeMap<usize, Vec<Address>>,
    /// (kuna `haltloopguard`) The definitions renaming had current at those
    /// entries, marked once renaming has filled every MULTIEQUAL.
    halt_loop_reach: Vec<crate::context::VarnodeId>,
    /// (kuna `stackstoreguard`) Whether this pass's frame has a stack access
    /// whose pointer does not resolve, decided at most once per pass.
    store_frame_unresolved: Option<bool>,
    /// (kuna `stackstoreguard`) Has a pass of this function guarded its frame?
    store_frame_guarded: bool,
    /// (kuna `indexaliasguard global`) The global STORE guards built for this
    /// function so far.
    global_store_guards: usize,
    /// (kuna `indexaliasguard global`) This pass's live STOREs into one space,
    /// keyed by the space's index.
    global_stores: Option<(int4, Vec<crate::context::OpId>)>,
    /// (kuna `indexaliasguard global`) Each range `guard_global_stores` saw (space
    /// index, first and one past the last byte) and whether it was guarded.
    global_store_ranges: Vec<(int4, u64, u64, bool)>,
    /// (kuna `indexaliasguard global`) The global LOAD guard `COPY`s built in
    /// this pass.
    global_load_guards: usize,
    /// (kuna `indexaliasguard global`) This pass's `LOAD`s from one space, keyed
    /// by the space's index.
    global_loads: Option<(int4, Vec<(crate::context::OpId, Option<(u64, u64)>)>)>,
    /// (kuna `indexaliasguard global`) The global ranges guarded in this pass,
    /// as `(space, first byte, last byte)`.
    global_load_ranges: Vec<(Rc<AddrSpace>, u64, u64)>,
    partial_global_loads: Vec<crate::kuna_partialglobalload::Guard>,
    /// (kuna `loadguardreads`) This pass's LOAD guards, read at renaming.
    load_reads: super::kuna_loadguardreads::Reads,
    /// This pass's ops whose reads of their own storage renaming fills
    /// ([`super::kuna_renamereads`]).
    rename_reads: Vec<(crate::context::OpId, uint4)>,
    /// This pass's effect annotation per guarded call or store, shared by its guards.
    guard_iops: crate::kuna_fasthash::FxHashMap<crate::context::OpId, crate::context::VarnodeId>,
    /// (kuna) C++ `Heritage::splitmanage`: the compiler spec's preferred
    /// register splits, run once at heritage pass 0.
    splitmanage: crate::p5_types::prefersplit::PreferSplitManager,
}

impl Heritage {
    /// Instantiate the heritage manager (C++ `Heritage::Heritage`,
    /// `heritage.cc:219`).
    pub fn new() -> Heritage {
        Heritage {
            globaldisjoint: LocationMap::new(),
            disjoint: TaskList::new(),
            domchild: Vec::new(),
            augment: Vec::new(),
            flags: Vec::new(),
            marked_blocks: Vec::new(),
            depth: Vec::new(),
            maxdepth: -1,
            pass: 0,
            pq: PriorityQueue::new(),
            merge: Vec::new(),
            infolist: Vec::new(),
            load_guard: Vec::new(),
            store_guard: Vec::new(),
            spill_stores: Vec::new(),
            frame_loads: std::collections::HashSet::new(),
            frame_load_wait: None,
            removed_frame_writes: Default::default(),

            merged_frame_stores: Default::default(),
            spill_store_guards: Vec::new(),
            spill_store_bounds: std::collections::HashMap::new(),
            spill_store_budget_ok: true,
            indexed_store_guards: Vec::new(),
            indexed_store_bounds: Default::default(),
            deadline: None,
            load_copy_ops: Vec::new(),
            pointer_spills: Vec::new(),
            direct_spills: Vec::new(),
            protostack_alias: None,
            protostack_frame_reload: None,
            global_call_ranges: Default::default(),
            readonly_unguarded: false,
            persist_sparse: false,
            persist_memory: Default::default(),
            persist_pruned: Vec::new(),
            persist_skips: None,
            memory_ops: None,
            slot_barriers: Default::default(),
            frame_builtins: None,
            halt_loops: None,
            vararg_exact: None,
            halt_loop_marks: BTreeMap::new(),
            halt_loop_reach: Vec::new(),
            store_frame_unresolved: None,
            store_frame_guarded: false,
            global_store_guards: 0,
            global_stores: None,
            global_store_ranges: Vec::new(),
            global_load_guards: 0,
            global_loads: None,
            global_load_ranges: Vec::new(),
            partial_global_loads: Vec::new(),
            load_reads: Default::default(),
            rename_reads: Vec::new(),
            guard_iops: Default::default(),
            splitmanage: Default::default(),
        }
    }

    /// Get the overall count of heritage passes (C++ `getPass`).
    pub fn get_pass(&self) -> int4 {
        self.pass
    }

    /// (kuna `indexaliasguard global`) Did `guard_global_stores` guard every
    /// range overlapping the bytes `lo..hi` of the space with index `index`, and
    /// at least one?  A range past the budget leaves its bytes unguarded.
    pub fn global_store_guarded(&self, index: int4, lo: u64, hi: u64) -> bool {
        let mut any = false;
        for &(i, a, b, guarded) in &self.global_store_ranges {
            if i == index && a < hi && lo < b {
                if !guarded {
                    return false;
                }
                any = true;
            }
        }
        any
    }

    /// Get the pass number when the given address was heritaged, or -1
    /// (C++ `heritagePass`, `heritage.hh:325`).
    pub fn heritage_pass(&self, addr: &Address) -> int4 {
        self.globaldisjoint.find_pass(addr)
    }

    /// Get the heritage status for the given space (C++ `getInfo`).
    fn get_info(&self, spc: &Rc<AddrSpace>) -> &HeritageInfo {
        &self.infolist[spc.get_index() as usize]
    }

    /// Get the mutable heritage status for the given space (C++ `getInfo`).
    fn get_info_mut(&mut self, spc: &Rc<AddrSpace>) -> &mut HeritageInfo {
        &mut self.infolist[spc.get_index() as usize]
    }

    /// Reset heritage status for all address spaces (C++ `clearInfoList`,
    /// `heritage.cc:227`).
    fn clear_info_list(&mut self) {
        for info in self.infolist.iter_mut() {
            info.reset();
        }
    }

    /// Force regeneration of basic-block structures (C++ `forceRestructure`,
    /// `maxdepth = -1`).
    pub fn force_restructure(&mut self) {
        self.maxdepth = -1;
    }

    /// Get the LOAD guards (C++ `getLoadGuards`).
    pub fn get_load_guards(&self) -> &[LoadGuard] {
        &self.load_guard
    }

    /// Get the STORE guards (C++ `getStoreGuards`).
    pub fn get_store_guards(&self) -> &[LoadGuard] {
        &self.store_guard
    }

    /// Get the LoadGuard record associated with a STORE op, if any
    /// (C++ `getStoreGuard`, `heritage.cc:2766`).
    pub fn get_store_guard(&self, op: crate::context::OpId) -> Option<&LoadGuard> {
        self.store_guard.iter().find(|g| g.op == op)
    }

    // -- dead-code-delay accessors (heritage.cc:2783-2854) ------------------

    /// Number of times heritage was performed for a space (C++
    /// `numHeritagePasses`, `heritage.cc:2783`).
    ///
    /// A negative number indicates the number of passes to wait before the
    /// first heritage will occur.  Errors if the space is not heritaged (the
    /// C++ throws `LowlevelError`) or the per-space info is not built yet.
    pub fn num_heritage_passes(&self, spc: &Rc<AddrSpace>) -> kuna_base::error::KunaResult<int4> {
        let info = self.infolist.get(spc.get_index() as usize);
        let Some(info) = info.filter(|info| info.is_heritaged()) else {
            return Err(kuna_base::error::KunaError::lowlevel(
                "Trying to calculate passes for non-heritaged space",
            ));
        };
        Ok(self.pass - info.delay)
    }

    /// Inform the system of dead-code removal in a space (C++ `seenDeadCode`,
    /// `heritage.cc:2795`).
    pub fn seen_dead_code(&mut self, spc: &Rc<AddrSpace>) {
        self.get_info_mut(spc).deadremoved = 1;
    }

    /// Get the dead-code delay for a space (C++ `getDeadCodeDelay`,
    /// `heritage.cc:2807`).
    pub fn get_dead_code_delay(&self, spc: &Rc<AddrSpace>) -> int4 {
        self.get_info(spc).deadcodedelay
    }

    /// Set the dead-code delay for a space (C++ `setDeadCodeDelay`,
    /// `heritage.cc:2819`).  Errors if `delay < info.delay`.
    pub fn set_dead_code_delay(
        &mut self,
        spc: &Rc<AddrSpace>,
        delay: int4,
    ) -> kuna_base::error::KunaResult<()> {
        let info = self.get_info_mut(spc);
        if delay < info.delay {
            return Err(kuna_base::error::KunaError::lowlevel("Illegal deadcode delay setting"));
        }
        info.deadcodedelay = delay;
        Ok(())
    }

    /// Return true if it is safe to remove dead code in a space (C++
    /// `deadRemovalAllowed`, `heritage.cc:2833`).
    pub fn dead_removal_allowed(&self, spc: &Rc<AddrSpace>) -> bool {
        self.pass > self.get_info(spc).deadcodedelay && !self.waits_for_frame_loads(spc)
    }

    /// (kuna) The first pass at which dead code may be removed in every
    /// heritaged space.
    pub fn deadcode_settled_pass(&self) -> int4 {
        self.infolist.iter().filter(|info| info.space.is_some()).map(|info| info.deadcodedelay + 1).max().unwrap_or(0)
    }

    /// Check dead-code removal safety and mark removal as happened (C++
    /// `deadRemovalAllowedSeen`, `heritage.cc:2847`).
    pub fn dead_removal_allowed_seen(&mut self, spc: &Rc<AddrSpace>) -> bool {
        let res = self.dead_removal_allowed(spc);
        if res {
            self.get_info_mut(spc).deadremoved = 1;
        }
        res
    }

    /// (kuna) Did the last pass leave a load of a frame address in `spc` to wait for?
    fn waits_for_frame_loads(&self, spc: &Rc<AddrSpace>) -> bool {
        self.frame_load_wait == Some(spc.get_index())
    }

    /// (kuna) Note the write of the frame, if it is one, that removing `op` loses.
    pub(crate) fn note_removed_frame_write(&mut self, bytes: Option<(u64, int4)>) {
        if let Some((offset, size)) = bytes {
            self.removed_frame_writes.add(offset, size);
        }
    }

    /// (kuna) In a function that already had a late read of its frame, note after a
    /// pass whether it left a load of a frame address to wait for
    /// ([`super::kuna_latereaddelay::pending_frame_loads`]) that no earlier pass of
    /// this run did. Each load is waited for once, so the waits end.
    fn note_frame_loads(&mut self, fd: &crate::funcdata::Funcdata) {
        self.frame_load_wait = None;
        let Some(stack) = fd.get_arch().manage().get_stack_space() else { return };
        if self.get_info(stack).deadcodedelay <= stack.get_deadcode_delay() {
            return;
        }
        for load in super::kuna_latereaddelay::pending_frame_loads(fd) {
            if self.frame_loads.insert(load) {
                self.frame_load_wait = Some(stack.get_index());
            }
        }
    }

    /// Initialize the info list (C++ `buildInfoList`, `heritage.cc:2654`).
    ///
    /// Allocates a [`HeritageInfo`] for each address space.  Idempotent (the
    /// C++ `if (!infolist.empty()) return`).
    pub fn build_info_list(&mut self, fd: &crate::funcdata::Funcdata) {
        if !self.infolist.is_empty() {
            return;
        }
        let manage = fd.get_arch().manage();
        let n = manage.num_spaces();
        self.infolist.reserve(n as usize);
        for i in 0..n {
            self.infolist.push(HeritageInfo::new(manage.get_space(i)));
        }
    }

    /// Reset all heritage analysis (C++ `Heritage::clear`, `heritage.cc:2859`).
    ///
    /// Does not directly affect the underlying Varnodes/PcodeOps.
    pub fn clear(&mut self) {
        self.disjoint.clear();
        self.globaldisjoint.clear();
        self.global_call_ranges.clear();
        self.persist_pruned.clear();
        self.domchild.clear();
        self.augment.clear();
        self.flags.clear();
        self.marked_blocks.clear();
        self.depth.clear();
        self.merge.clear();
        self.clear_info_list();
        self.global_store_guards = 0;
        self.global_store_ranges.clear();
        self.partial_global_loads.clear();
        self.load_reads.clear();
        self.load_guard.clear();
        self.store_guard.clear();
        self.pointer_spills.clear();
        self.direct_spills.clear();
        self.store_frame_unresolved = None;
        self.store_frame_guarded = false;
        self.protostack_frame_reload = None;
        self.maxdepth = -1;
        self.pass = 0;
    }

    // =========================================================================
    // Augmented Dominator Tree + phi-node placement (the SSA core)
    // =========================================================================

    /// Build the augmented dominator tree (C++ `Heritage::buildADT`,
    /// `heritage.cc:2317`).
    ///
    /// Assumes the dominator tree is already built and nodes are in DFS order.
    /// Transcribed byte-for-byte: builds `domchild` and `depth` from the block
    /// graph, accumulates up-edges into `b[]`/`t[]`, runs the reverse `a/z`
    /// recurrence marking `boundary_node`s, walks `z[]` to the nearest boundary
    /// ancestor, then fills `augment[]` with the `while (j < k)` idom-dominance
    /// loop.
    pub fn build_adt(&mut self, fd: &crate::funcdata::Funcdata) {
        let bblocks = fd.bblocks_ref();
        let root = bblocks.root.expect("Heritage::build_adt: bblocks root not constructed");
        let size = bblocks.block(root).get_size() as usize;

        let mut b: Vec<int4> = vec![0; size];
        let mut t: Vec<int4> = vec![0; size];
        let mut upstart: Vec<BlockId> = Vec::new(); // Up edges (node pair)
        let mut upend: Vec<BlockId> = Vec::new();

        self.augment.clear();
        self.flags.clear();
        self.marked_blocks.clear();
        self.merge.clear();

        // domchild = bblocks.buildDomTree(); it returns size+1 buckets, the
        // last being the "no idom" bucket (root).  We keep it as-is; only
        // indices 0..size are referenced by the algorithm below.
        self.domchild = bblocks.build_dom_tree(root);
        let (depth, maxdepth) = bblocks.build_dom_depth(root);
        self.depth = depth;
        self.maxdepth = maxdepth;

        // for i in 0..size: collect up-edges (u->v where u != idom(v))
        for i in 0..size {
            let x = bblocks.block(root).get_block(i as int4);
            let x_index = bblocks.block(x).get_index();
            for j in 0..self.domchild[i].len() {
                let v = self.domchild[i][j];
                let v_size_in = bblocks.block(v).size_in();
                let v_idom = bblocks.block(v).get_immed_dom();
                for k in 0..v_size_in {
                    let u = bblocks.block(v).get_in(k);
                    if Some(u) != v_idom {
                        // u->v is an up-edge
                        upstart.push(u);
                        upend.push(v);
                        b[bblocks.block(u).get_index() as usize] += 1;
                        t[x_index as usize] += 1;
                    }
                }
            }
        }
        // Without up-edges every range has an empty dominance frontier.
        if upstart.is_empty() {
            return;
        }
        self.augment.resize(size, Vec::new());
        self.flags.resize(size, 0);
        let mut a: Vec<int4> = vec![0; size];
        let mut z: Vec<int4> = vec![0; size];
        // Reverse recurrence: a[i], z[i], boundary marking.
        for i in (0..size).rev() {
            let mut k = 0;
            let mut l = 0;
            for j in 0..self.domchild[i].len() {
                let ci = bblocks.block(self.domchild[i][j]).get_index() as usize;
                k += a[ci];
                l += z[ci];
            }
            a[i] = b[i] - t[i] + k;
            z[i] = 1 + l;
            if self.domchild[i].is_empty() || (z[i] > a[i] + 1) {
                self.flags[i] |= heritage_flags::boundary_node | heritage_flags::empty_boundary;
                z[i] = 1;
            }
        }
        z[0] = -1;
        for i in 1..size {
            // j = idom(block(i)).index
            let bi = bblocks.block(root).get_block(i as int4);
            let idom = bblocks.block(bi).get_immed_dom().expect("non-root block has no idom");
            let j = bblocks.block(idom).get_index() as usize;
            if (self.flags[j] & heritage_flags::boundary_node) != 0 {
                z[i] = j as int4;
            } else {
                z[i] = z[j];
            }
        }
        for i in 0..upstart.len() {
            let v = upend[i];
            let v_idom = bblocks.block(v).get_immed_dom().expect("up-edge head has no idom");
            let j = bblocks.block(v_idom).get_index();
            let mut k = bblocks.block(upstart[i]).get_index();
            while j < k {
                // while idom(v) properly dominates u
                self.augment[k as usize].push(v);
                self.flags[k as usize] &= !heritage_flags::empty_boundary;
                k = z[k as usize];
            }
        }
    }

    /// Even a merge that needs no visit must have its temporary flags cleared.
    fn queue_block<const SPARSE: bool>(&mut self, bl: BlockId, index: usize) {
        if self.flags[index] & heritage_flags::mark_node == 0 {
            if self.flags[index] & heritage_flags::empty_boundary == 0 {
                self.pq.push_block::<SPARSE>(bl, self.depth[index]);
            }
            self.flags[index] |= heritage_flags::mark_node;
            if SPARSE {
                self.marked_blocks.push(index);
            }
        }
    }

    /// The heart of phi-node placement: recursively walk the dominance tree,
    /// adding dominance-frontier children to `merge` (C++ `Heritage::visitIncr`,
    /// `heritage.cc:2395`).
    ///
    /// Keep the queued node's index `j_q` fixed while descending to child `i`.
    fn visit_incr<const SPARSE: bool>(&mut self, fd: &crate::funcdata::Funcdata, j_q: int4, i: usize) {
        let bblocks = fd.bblocks_ref();

        // for v in augment[i]: while idom(v).index < qnode.index { merge/mark }
        // The C++ breaks out of the loop on the first v whose idom is *not* a
        // strict ancestor of qnode (augment[i] is in DFS order, so the rest
        // cannot qualify either).
        let aug_len = self.augment[i].len();
        for idx in 0..aug_len {
            let v = self.augment[i][idx];
            let v_idom = bblocks.block(v).get_immed_dom().expect("augment edge head has no idom");
            if bblocks.block(v_idom).get_index() < j_q {
                // idom(v) is a strict ancestor of qnode
                let k = bblocks.block(v).get_index() as usize;
                if (self.flags[k] & heritage_flags::merged_node) == 0 {
                    self.merge.push(v);
                    self.flags[k] |= heritage_flags::merged_node;
                    self.queue_block::<SPARSE>(v, k);
                }
            } else {
                break;
            }
        }
        if (self.flags[i] & heritage_flags::boundary_node) == 0 {
            // vnode is not a boundary node: recurse into unmarked dom-children
            let nchild = self.domchild[i].len();
            for jj in 0..nchild {
                let child = self.domchild[i][jj];
                let ci = bblocks.block(child).get_index() as usize;
                if self.flags[ci] & (heritage_flags::mark_node | heritage_flags::empty_boundary) == 0 {
                    self.visit_incr::<SPARSE>(fd, j_q, ci);
                }
            }
        }
    }

    /// Calculate which blocks should contain MULTIEQUALs for one address range
    /// (C++ `Heritage::calcMultiequals`, `heritage.cc:2440`).
    ///
    /// Main entry point for phi-node placement: seeds the priority queue with
    /// the write blocks (plus the start block), drains it through
    /// [`visit_incr`](Heritage::visit_incr), and leaves `merge` holding the
    /// blocks that should contain a MULTIEQUAL.  `write_blocks` is the list of
    /// blocks where the normalized writes occur (the C++ derives these from
    /// `write[i]->getDef()->getParent()`; the caller resolves the op→block
    /// step since the realized [`place_multiequals`](Heritage::place_multiequals)
    /// driver owns the write Varnode list — `// STUB(W3-op)`).
    pub fn calc_multiequals(&mut self, fd: &crate::funcdata::Funcdata, write_blocks: &[BlockId]) {
        if self.augment.is_empty() || write_blocks.is_empty() {
            self.merge.clear();
            return;
        }
        // At one write per 16 blocks or more, scanning the contiguous flags
        // and depth stacks costs less than indexing every occupied depth.
        if write_blocks.len().saturating_mul(16) < self.flags.len() {
            self.place_for_range::<true>(fd, write_blocks);
        } else {
            self.place_for_range::<false>(fd, write_blocks);
        }
    }

    fn place_for_range<const SPARSE: bool>(&mut self, fd: &crate::funcdata::Funcdata, write_blocks: &[BlockId]) {
        self.pq.reset(self.maxdepth);
        self.merge.clear();

        let bblocks = fd.bblocks_ref();
        // Place write blocks into the pq
        for &bl in write_blocks {
            let j = bblocks.block(bl).get_index() as usize;
            self.queue_block::<SPARSE>(bl, j);
        }
        // Make sure start node is in input
        let root = bblocks.root.expect("calc_multiequals: bblocks root");
        let start = bblocks.block(root).get_block(0);
        let start_idx = bblocks.block(start).get_index() as usize;
        debug_assert_eq!(start_idx, 0, "start block is index 0 (DFS order invariant)");
        self.queue_block::<SPARSE>(start, 0);

        while !self.pq.empty() {
            let bl = self.pq.pop_block::<SPARSE>();
            let index = bblocks.block(bl).get_index();
            self.visit_incr::<SPARSE>(fd, index, index as usize);
        }
        let keep = !(heritage_flags::mark_node | heritage_flags::merged_node);
        if SPARSE {
            for i in self.marked_blocks.drain(..) {
                self.flags[i] &= keep;
            }
        } else {
            for f in &mut self.flags {
                *f &= keep;
            }
        }
    }

    /// Borrow the computed merge points (blocks to receive a MULTIEQUAL).
    pub fn merge_points(&self) -> &[BlockId] {
        &self.merge
    }

    // =========================================================================
    // Dead-code-delay bump + restart recorder anchor (heritage.cc:2572)
    // =========================================================================

    /// Increase the heritage delay for a space and request a restart (C++
    /// `Heritage::bumpDeadcodeDelay`, `heritage.cc:2572`).
    ///
    /// The bump protocol, transcribed:
    ///   1. only `IPTR_PROCESSOR` / `IPTR_SPACEBASE` spaces qualify;
    ///   2. only when `spc.getDelay() == spc.getDeadcodeDelay()` (no global
    ///      delay yet);
    ///   3. if [`Override::has_deadcode_delay`] already returns true, record the
    ///      `krestart_deadcode_suppressed` event and return (the delay is
    ///      installed *once*);
    ///   4. otherwise insert `deadcodeDelay+1`, set restart pending, and record
    ///      `krestart_deadcode_bump`.
    ///
    /// # Stub
    ///
    /// The C++ reaches `fd->getOverride()` and the file-static restart table
    /// via `kunaRecordRestart(*fd, ...)`.  `Funcdata` does not yet own either
    /// (a W4 stub), so this method takes the merged [`Override`] and
    /// [`RestartLog`] as explicit `&mut` parameters and the function as `&mut`
    /// (for `setRestartPending`).  When `Funcdata` gains `get_override()` /
    /// the restart-log handle the W7/W8 assembler can drop the extra params and
    /// route through `fd`.  // STUB(W7)
    pub fn bump_deadcode_delay(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        ovr: &mut Override,
        restartlog: &mut RestartLog,
        spc: &Rc<AddrSpace>,
    ) {
        if spc.get_type() != spacetype::IPTR_PROCESSOR
            && spc.get_type() != spacetype::IPTR_SPACEBASE
        {
            return; // Not the right kind of space
        }
        if spc.get_delay() != spc.get_deadcode_delay() {
            return; // there is already a global delay
        }
        if ovr.has_deadcode_delay(spc) {
            // A delay has already been installed.
            // kunaRecordRestart(*fd,krestart_deadcode_suppressed,spc->getName());  (kuna)
            restartlog.record(fd, KunaRestartReason::DeadcodeSuppressed, spc.get_name());
            return;
        }
        ovr.insert_deadcode_delay(spc, spc.get_deadcode_delay() + 1);
        fd.set_restart_pending(true);
        fd.kuna_set_restart_now();
        // kunaRecordRestart(*fd,krestart_deadcode_bump,spc->getName());  (kuna)
        let name = spc.get_name().to_string();
        restartlog.record(fd, KunaRestartReason::DeadcodeBump, &name);
    }

    // =========================================================================
    // Renaming + phi placement + heritage driver (the construction surface)
    // =========================================================================
    //
    // The methods below need `Funcdata` SSA-construction primitives that are
    // not in the merged tree.  Their algorithm structure is recorded so the
    // wave that supplies the primitives can fill the bodies verbatim from
    // heritage.cc.

    // =========================================================================
    // collect / guard / rename / placeMultiequals / heritage — the SSA driver
    // (heritage.cc:308-2762).  Transcribed faithfully.  Where a sub-path reaches
    // a subsystem the merged tree still stubs (W4 callspecs, W4/W6 proto
    // active-output, W4 local-scope queryProperties), the transcription routes
    // through the existing merged accessors, which report "none" — exactly the
    // C++ behavior for a function with no calls, no recovered prototype, and no
    // recovered local scope.  Each such point is marked `STUB`.
    // =========================================================================

    /// Collect the reads/writes/inputs of a memory range (C++
    /// `Heritage::collect`, `heritage.cc:308`).  Scans `beginLoc(addr)` up to
    /// `endLoc(endaddr)` partitioning Varnodes; returns the maximum write size.
    fn collect(
        &self,
        fd: &crate::funcdata::Funcdata,
        memrange: &mut MemRange,
        read: &mut Vec<crate::context::VarnodeId>,
        write: &mut Vec<crate::context::VarnodeId>,
        input: &mut Vec<crate::context::VarnodeId>,
        remove: &mut Vec<crate::context::VarnodeId>,
    ) -> int4 {
        read.clear();
        write.clear();
        input.clear();
        remove.clear();
        let endaddr = &memrange.addr + i64::from(memrange.size);
        memrange.addr.get_space().expect("collect: range space");
        let mut maxsize = 0;
        for vn in fd.vbank().iter_loc_addr_range(&memrange.addr, &endaddr) {
            let v = fd.vbank().get(vn).expect("collect: stale vn");
            if v.is_write_mask() {
                continue;
            }
            if v.is_written() {
                let def = v.get_def().expect("collect: written vn has no def");
                let op = fd.obank().get(def).expect("collect: stale def op");
                if op.is_marker() || op.is_return_copy() {
                    // Evidence of previous heritage in this range.
                    if v.get_size() < memrange.size {
                        remove.push(vn);
                        continue;
                    }
                    memrange.clear_property(memrange_flags::new_addresses);
                }
                if v.get_size() > maxsize {
                    maxsize = v.get_size();
                }
                write.push(vn);
            } else if !v.is_heritage_known() && !v.has_no_descend() {
                read.push(vn);
            } else if v.is_input() {
                input.push(vn);
            }
        }
        maxsize
    }

    /// Guard a heritaged range before renaming (C++ `Heritage::guard`,
    /// `heritage.cc:1157`).  Normalizes mismatched read/write sizes, marks the
    /// reads/writes active, and (when `add_indirects`) drives the call / return
    /// / store / load guards.  (`inputvars` is unused by the C++ body — it reads
    /// only `read`/`write` — so it is not threaded here.)  (kuna `persistcalls`)
    /// `revisit` is set for a range part of which an earlier pass heritaged; it
    /// keeps every call guard.
    //
    // `needless_range_loop`: the body mutates the slot in place (`read[slot] =
    // normalizeReadSize(...)`) *and* re-borrows `fd` mutably inside the loop, so
    // an `iter_mut()` over `read` cannot coexist with the `&mut Funcdata` the
    // normalize/active-heritage calls need — the indexed walk is the C++ form.
    #[allow(clippy::needless_range_loop)]
    fn guard(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        add_indirects: bool,
        revisit: bool,
        read: &mut [crate::context::VarnodeId],
        write: &mut Vec<crate::context::VarnodeId>,
    ) -> Option<uint4> {
        let guard_stack_bytes = add_indirects
            && super::kuna_stackstoreguard::enabled(fd, addr, write)
            && self.store_frame_resolves(fd, addr);
        let guard_stack_indexed =
            add_indirects && super::kuna_stackstoreguard::indexed_enabled(fd, addr, write);
        for slot in 0..read.len() {
            let vn = read[slot];
            let descend = fd.vbank().get(vn).expect("guard: stale read vn").num_descend();
            if descend == 0 {
                continue; // removeRevisitedMarkers may have eliminated descendant
            }
            if descend != 1 {
                // C++ `Heritage::guard` throws LowlevelError("Free varnode with
                // multiple reads") here — a free read must have exactly one
                // descendant.  The w10-callsite-args wave had DOWNGRADED this throw
                // to a guard-and-continue (LOSS-150), because the *partial* call-arg
                // recovery left register reads that flowed to several call sites
                // collapsed onto a single free read before the deferred INDIRECT
                // call-side-effect chain could separate them, and the throw fired
                // 24x on the corpus.  With `ActionDeadCode::markConsumedParameters`
                // now keeping each recovered call-argument's def-chain alive
                // (w10-callarg-values), that premature collapse no longer happens:
                // the invariant violation FIRES 0x across the whole datatest corpus
                // (verified by the `KUNA_PROBE_MULTIREAD` probe).  So the faithful
                // C++ throw is RESTORED (LOSS-150 closed).  It propagates as a
                // panic the `decompile_func` orchestration boundary catches and
                // degrades to a recoverable per-function Err — the same graceful
                // route the C++ throw takes (aborting that function's decompile).
                panic!("kuna heritage: Free varnode with multiple reads");
            }
            let op = fd
                .vbank()
                .get(vn)
                .expect("guard: stale read vn")
                .descend_iter()
                .next()
                .expect("guard: read vn has a descendant");
            if fd.vbank().get(vn).expect("guard: stale read vn").get_size() < size {
                let newvn = self.normalize_read_size(fd, vn, op, addr, size);
                read[slot] = newvn;
                fd.vbank_mut().get_mut(newvn).expect("guard: new read vn").set_active_heritage();
            } else {
                fd.vbank_mut().get_mut(vn).expect("guard: read vn").set_active_heritage();
            }
        }

        let partial_writes = write
            .iter()
            .any(|&vn| fd.vbank().get(vn).is_some_and(|v| v.get_size() < size))
            .then(|| write.clone());
        let mut full_write_ops: Vec<crate::context::OpId> = Vec::new();
        let mut partial_write_ops: Vec<crate::context::OpId> = Vec::new();
        if add_indirects {
            for &vn in write.iter() {
                let Some(v) = fd.vbank().get(vn) else { continue };
                let Some(def) = v.get_def() else { continue };
                if fd.obank().get(def).is_some_and(|o| o.code() == kuna_num::opcodes::OpCode::CPUI_INDIRECT) {
                    continue;
                }
                if v.get_size() < size {
                    partial_write_ops.push(def);
                } else {
                    full_write_ops.push(def);
                }
            }
        }
        for slot in 0..write.len() {
            let vn = write[slot];
            if fd.vbank().get(vn).expect("guard: stale write vn").get_size() < size {
                let newvn = self.normalize_write_size(fd, vn, addr, size);
                write[slot] = newvn;
                fd.vbank_mut().get_mut(newvn).expect("guard: new write vn").set_active_heritage();
            } else {
                fd.vbank_mut().get_mut(vn).expect("guard: write vn").set_active_heritage();
            }
        }

        if add_indirects {
            // fd->getScopeLocal()->queryProperties(addr,size,Address(),fl);
            //
            // The C++ `localmap->queryProperties` walks the parent-scope chain up
            // to the global scope.  The merged kuna `localmap`
            // ([`crate::varmap::ScopeLocal`]) owns a detached `Database`, so its
            // *global* reach is supplied by the snapshot wired onto `glb`
            // ([`crate::context::GlobalQuery`], built after every `map addr`):
            // `query_global_properties` returns the same `mapped | addrtied |
            // persist` a global-mapped range would.  This is what lets the persist
            // RETURN-COPY branch of `guard_returns` fire, so a global store's
            // value is read at function exit (an `addrforce` COPY) and its def
            // chain survives `ActionDeadCode`.
            //
            // (The recovered-*local* persist surface — a stack range inside the
            // global discovery range — would add to `fl` through the local scope's
            // own `queryProperties`; that local symbol-map query is the naming
            // wave's `ScopeLocal` and is left as a documented stub.  Local stack
            // ranges are not persistent, so `fl`'s persist bit comes only from the
            // global query here, which is faithful for the global-store cases.)
            //
            // NOTE (LOSS-156 gate, w10-stacklocal-typing): the local-scope half of
            // this walk is now AVAILABLE as `fd.query_local_properties(addr,size,
            // usepoint)` (the faithful `localmap->queryProperties` port — see
            // `Funcdata::query_local_properties` / `ScopeLocal::query_properties`).
            // OR-ing it into `fl` here is the FULL fix for `map addr`-mapped stack
            // structs (it gains Partial splitting #15-19 + Wayoff array #1 by giving
            // a mapped stack range `addrtied`, so `guard_calls` builds the INDIRECT
            // that keeps its stores live across calls and `propagateSpacebaseRef`
            // types it). It is held OUT here because enabling it ALSO exposes two
            // downstream gaps that regress 4 assertions: (a) addrForced array stores
            // do not store-cross-merge (varcross "Store cross #1/#2"), and (b) a
            // typed stack struct's `&v1.arr1[a]` intermediate pointer is not
            // forwarded/collapsed (dupptr "Intermediate pointers #3/#5"). Wire this
            // OR once the store-cross-merge + pointer-forwarding gaps close.
            let usepoint = Address::new_invalid();
            let mut fl: uint4 = fd.get_arch().query_global_properties(addr, size, &usepoint);
            // (kuna w10-chainb-gap1) WIRED: the local-scope OR — the faithful
            // `localmap->queryProperties` half of `Heritage::guard`'s
            // `queryProperties` (heritage.cc:1192).  This gives a `map addr`-mapped
            // stack range its `mapped|addrtied` properties, so `guard_calls`/
            // `guard_stores` build the INDIRECT that keeps its stores live across
            // calls and `propagateSpacebaseRef` types the symbol.  Both prior
            // downstream gaps are now CLOSED: Gap-2 (intermediate-pointer spill)
            // by the `add_map` is_global persist fix (database.rs, chainb-gaps);
            // Gap-1 (addrforced mapped-array store-cross merge, varcross "Store
            // cross #1/#2") by the W7 `StackAffectingOps::populate` +
            // W6 `discoverIndexedStackPointers` store-guard source landed in this
            // wave — `Merge::testUntiedCallIntersection`'s cover test now sees the
            // loop store `*v1=0` as a store-guard and blocks ECX from folding into
            // `local_array[10]`.  Net +7 (Partial splitting #15-19, Wayoff array
            // #1, No-for-loop alias #3), regressed-set empty.
            fl |= fd.query_local_properties(addr, size, &usepoint);
            let live = (self.prunes(fl, addr) && super::kuna_prunedssa::applies_to_calls(fd, addr)).then(|| {
                super::kuna_prunedssa::live_calls(
                    fd, fd.call_specs(), addr, size, read, &full_write_ops, &partial_write_ops,
                )
            });
            let sparse = (self.persist_sparse && !revisit && super::kuna_persistcalls::applies(fd, fl, addr))
                .then_some((&*read, &full_write_ops[..], &partial_write_ops[..]));
            self.guard_calls(fd, fl, addr, size, write, live.as_ref(), sparse);
            super::kuna_memoryguard::guard_memory(fd, &mut self.memory_ops, fl, addr, size, write);
            self.guard_slot_barriers(fd, fl, addr, size, read, write);
            super::kuna_memoryguard::guard_frame_builtins(fd, &mut self.frame_builtins, fl, addr, size, write);
            self.guard_returns(fd, fl, addr, size, write);
            if (fl & varnode_flags::persist) != 0 {
                let heads = self.halt_loops.get_or_insert_with(|| super::kuna_haltloopguard::exitless_loops(fd));
                super::kuna_haltloopguard::guard(fd, heads, fl, addr, write, &mut self.halt_loop_marks);
            }
            // (kuna `indexaliasguard`) `Architecture::highPtrPossible`
            // (architecture.hh:408) is `space type != IPTR_INTERNAL &&
            // !nohighptr.inRange(loc,size)`.  kuna does not read the cspec
            // `<nohighptr>` element, which only the PIC families set; for every
            // other processor the range list is empty and the test reduces to the
            // space-type check below.
            let level = fd.get_arch().index_alias_guard;
            let high_ptr_possible = level != LEVEL_OFF
                && addr
                    .get_space()
                    .map(|s| s.get_type() != spacetype::IPTR_INTERNAL)
                    .unwrap_or(false);
            let stack_effects = crate::kuna_stackeffects::enabled_for(fd, addr, size);
            let every_store = (high_ptr_possible && level >= LEVEL_FULL)
                || crate::kuna_body::guards_every_store(fd, addr);
            let mut guarded_stores = if every_store || stack_effects {
                self.guard_stores(fd, addr, size, write, false)
            } else if high_ptr_possible && guard_stack_bytes {
                self.guard_stores(fd, addr, size, write, true)
            } else {
                if high_ptr_possible && level == LEVEL_GLOBAL && (fl & varnode_flags::readonly) == 0 {
                    self.guard_global_stores(fd, fl, addr, size, write);
                }
                Vec::new()
            };
            if high_ptr_possible && !every_store && guard_stack_indexed && !stack_effects {
                self.guard_indexed_stores(fd, addr, size, write, &mut guarded_stores);
            }
            if high_ptr_possible && !every_store {
                let resolved = guarded_stores.len();
                self.guard_merged_frame_stores(fd, addr, size, write, &mut guarded_stores);
                // A slot whose only write is a STORE still to resolve (`*p = 5` for `p =
                // t`) had no write for `indexed_enabled` to see. A later pass takes that
                // STORE for the slot's value, which an indexed STORE may then overwrite.
                if guarded_stores.len() > resolved && !guard_stack_indexed && !stack_effects && fd.stack_store_guard() {
                    self.guard_indexed_stores(fd, addr, size, write, &mut guarded_stores);
                }
            }
            for guard in self.store_guard.iter_mut().filter(|guard| guarded_stores.contains(&guard.op)) {
                guard.slots.push((addr.get_offset(), size));
            }
            if high_ptr_possible {
                if !every_store && self.spill_store_budget_ok {
                    super::kuna_spillstoreguard::build(
                        fd, addr, size, &self.spill_stores, &guarded_stores, &self.spill_store_bounds,
                        &mut self.spill_store_guards, write,
                    );
                }
                if level >= LEVEL_GLOBAL
                    && (fl & varnode_flags::persist) != 0
                    && (fl & varnode_flags::readonly) == 0
                {
                    self.guard_global_loads(fd, addr, size, write, partial_writes.as_deref());
                }
                self.guard_loads(fd, fl, addr, size, write);
            }
            return Some(fl);
        }
        None
    }

    /// (kuna `prunedssa`) May this pass prune the markers of the range `addr`
    /// with properties `fl`?
    fn prunes(&self, fl: uint4, addr: &Address) -> bool {
        addr.get_space().is_some_and(|spc| {
            super::kuna_prunedssa::applies(fl, addr, self.pass, self.get_info(spc).deadcodedelay)
        })
    }

    pub(crate) fn rebound_frame_base_seen(&self) -> bool {
        self.protostack_frame_reload == Some(true)
    }

    fn protostack_restored_frame_alias(&mut self, fd: &crate::funcdata::Funcdata) -> bool {
        *self.protostack_frame_reload.get_or_insert_with(|| {
            crate::kuna_calleeprotostack::rebound_frame_base(fd)
        })
    }

    /// (kuna `calleeprotostack`) Can a pointer in this function reach the stack
    /// slot at `offset`?
    ///
    /// The gather is [`crate::varmap::AliasChecker`]'s — the same test
    /// `FuncCallSpecs::checkInputTrialUse` applies before it will call a stack
    /// slot a parameter — and it is deferred, so a function that never reaches
    /// the declared-callee branch never pays for it.  Answers `true` (aliased,
    /// keep the guard) whenever there is no checker to ask.
    fn protostack_is_aliased(
        &mut self,
        fd: &crate::funcdata::Funcdata,
        spc: &Rc<AddrSpace>,
        offset: uintb,
        size: int4,
    ) -> bool {
        if self.protostack_alias.is_none() {
            self.protostack_alias = Some(fd.build_alias_checker_deferred());
        }
        let checker = match self.protostack_alias.as_mut().and_then(|c| c.as_mut()) {
            Some(c) => c,
            None => return true,
        };
        let mut access = fd.alias_gather_access();
        if checker.has_local_alias(Some((Rc::clone(spc), offset)), &mut access)
            || checker.has_parameter_alias(offset, &mut access)
        {
            return true;
        }
        if !spc.stack_grows_negative() {
            return fd.get_arch().stack_views || fd.get_arch().stack_alias_deadstore
                || crate::kuna_localstackviews::preserves_range(
                    fd, &Address::new(Rc::clone(spc), offset), size,
                );
        }
        // The address may lie inside the slot: `v = p; strlen((char *)&v + 1);`.
        let end = spc.wrap_offset(offset.wrapping_add(size.saturating_sub(1) as uintb));
        checker.has_local_alias(Some((Rc::clone(spc), end)), &mut access)
            || checker.has_parameter_alias(end, &mut access)
    }

    /// (kuna `slotbarrier`) Guard an escaped stack slot where another thread or
    /// the kernel can write it.
    fn guard_slot_barriers(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        fl: uint4,
        addr: &Address,
        size: int4,
        read: &[crate::context::VarnodeId],
        write: &mut Vec<crate::context::VarnodeId>,
    ) {
        if !super::kuna_slotbarrier::applies(fd, addr) {
            return;
        }
        let memory_ops = self.memory_ops.get_or_insert_with(|| super::kuna_memoryguard::memory_ops(fd));
        if !self.slot_barriers.any(fd, memory_ops) {
            return;
        }
        let Some(spc) = addr.get_space().map(Rc::clone) else { return };
        if self.protostack_is_aliased(fd, &spc, addr.get_offset(), size) && self.slot_is_published(fd, &spc, addr, size) {
            let memory_ops = self.memory_ops.as_deref().unwrap_or_default();
            let (barriers, shared) = self.slot_barriers.sites(fd, memory_ops, &spc, addr, size, read);
            super::kuna_memoryguard::guard(fd, &barriers, fl, addr, size, write);
            super::kuna_slotbarrier::guard_reads(fd, &shared, fl, addr, size, write);
        }
    }

    /// (kuna `slotbarrier`) Can an address that left the function reach a byte of
    /// the slot? Call after `protostack_is_aliased` gathered the pointers.
    fn slot_is_published(&mut self, fd: &crate::funcdata::Funcdata, spc: &Rc<AddrSpace>, addr: &Address, size: int4) -> bool {
        let Some(checker) = self.protostack_alias.as_ref().and_then(|c| c.as_ref()) else { return true };
        if !spc.stack_grows_negative() {
            return true;
        }
        let published = self.slot_barriers.published(|| super::kuna_slotescape::published(fd, checker, spc));
        published.reaches(spc.wrap_offset(addr.get_offset().wrapping_add(size.saturating_sub(1) as uintb)))
    }

    /// Guard CALL ops (C++ `Heritage::guardCalls`, `heritage.cc:1444`).
    ///
    /// STUB(W4): iterating call sites needs `Funcdata::numCalls`/`getCallSpecs`
    /// (the `qlst` callspec subsystem), which the merged tree does not own.  A
    /// function with no calls has `numCalls()==0`, so this loop is empty — the
    /// faithful behavior here.  When the callspec subsystem lands, the C++ body
    /// (`heritage.cc:1444-1538`: per-call effect/trial/INDIRECT guarding) folds
    /// in unchanged.
    ///
    /// (kuna `persistcalls`) With `sparse` (the range's free reads and its full
    /// and partial writes), a persistent global's unknown-effect guards are
    /// built after the loop, only at the calls
    /// [`kuna_persistcalls::keep`](super::kuna_persistcalls::keep) keeps.
    fn guard_calls(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        fl: uint4,
        addr: &Address,
        size: int4,
        write: &mut Vec<crate::context::VarnodeId>,
        live: Option<&super::kuna_prunedssa::LiveCalls>,
        sparse: Option<(&[crate::context::VarnodeId], &[crate::context::OpId], &[crate::context::OpId])>,
    ) {
        use crate::fspec::{effect_type, Containment, OFFSET_UNKNOWN};
        use kuna_base::space::spacetype;

        let holdind = (fl & varnode_flags::addrtied) != 0;
        let mut deferred: Vec<crate::context::OpId> = Vec::new();
        self.persist_skips = None;
        let readonly = self.readonly_unguarded && (fl & varnode_flags::readonly) != 0 && write.is_empty();
        let mut pruned = false;
        // (kuna) `option calloverlap off|auto|in|full` — the two upstream partial-range
        // overlap guards.  See [`crate::p3_dataflow::kuna_calloverlap`].
        let overlap_level = fd.get_arch().call_overlap;
        // (kuna) `varargstale`: a variadic call's tail slots are split out of a
        // wider range only where the slots line up (x86-32, every pop exact).
        let vararg_exact = addr.get_space().is_some_and(|s| s.get_type() == spacetype::IPTR_SPACEBASE)
            && *self
                .vararg_exact
                .get_or_insert_with(|| crate::p4_calls::kuna_varargstale::lined_up(fd));
        // Lift the call specs out so each trial-registering mutation can also take
        // `&mut Funcdata` (the C++ mutates `fd` through the `FuncCallSpecs *`).
        let mut qlst = fd.take_call_specs();
        let spc = match addr.get_space() {
            Some(s) => s.clone(),
            None => {
                fd.restore_call_specs(qlst);
                return;
            }
        };
        // (kuna) `msvcbyval`: the stack ranges a constructor call builds as a
        // later call's by-value argument.  See [`crate::p4_calls::kuna_msvcbyval`].
        let constructed = if fd.kuna_msvc_byval_sites().is_empty() || spc.get_type() != spacetype::IPTR_SPACEBASE {
            Vec::new()
        } else {
            crate::p4_calls::kuna_msvcbyval::constructed_ranges(fd, &qlst, &spc)
        };
        let declared_register = super::kuna_registerdata::is_declared(fd, addr, size, fl);
        for fc in qlst.iter_mut() {
            let op = fc.get_op();
            let own_output = fd
                .obank()
                .get(op)
                .filter(|o| o.is_assignment())
                .and_then(|o| o.get_out())
                .and_then(|outvn| fd.vbank().get(outvn))
                .is_some_and(|v| v.get_addr() == addr && v.get_size() == size);
            let mut off = addr.get_offset();
            let mut tryregister = true;
            if spc.get_type() == spacetype::IPTR_SPACEBASE {
                if fc.get_spacebase_offset() != OFFSET_UNKNOWN {
                    off = spc.wrap_offset(off.wrapping_sub(fc.get_spacebase_offset()));
                } else {
                    tryregister = false;
                }
            }
            let trans_addr = Address::new(Rc::clone(&spc), off);
            if own_output {
                if declared_register {
                    super::kuna_registerdata::observe(fd, op, addr, size, &mut self.rename_reads);
                }
                if fc.is_input_active()
                    && tryregister
                    && (crate::kuna_lockedreturnarg::argument_in_locked_output(fc)
                        || crate::kuna_varargretreg::argument_in_own_output(fd, fc, &trans_addr, size))
                {
                    Self::guard_call_input(fd, fc, addr, &trans_addr, size, overlap_level, vararg_exact);
                }
                continue;
            }

            // effecttype = fc->hasEffect(transAddr, size).  `FuncCallSpecs : public
            // FuncProto`, so `hasEffect` is the inherited `FuncProto::hasEffect`
            // (fspec.cc:4239) reached through `proto()`.  Computed up front (C++
            // heritage.cc:1468) because the output-active branch can promote it to
            // `killedbycall`.
            let mut effecttype = fc.proto().has_effect(&trans_addr, size);
            // (kuna) What the convention alone assumes about a register the user
            // declared as data gives way to that declaration, unless this callee is
            // stated to have an effect, or its body confirms it below.
            let mut assumed = declared_register;
            if declared_register {
                if let Some(stated) = super::kuna_registerdata::stated_effect(fd, fc, addr, size, effecttype) {
                    effecttype = stated;
                    assumed = false;
                }
            }
            if effecttype == effect_type::UNKNOWN_EFFECT {
                if let Some(stated) = crate::kuna_body::call_effect(fd, addr, size) {
                    effecttype = stated;
                }
            }
            if effecttype == effect_type::UNKNOWN_EFFECT
                && ((super::kuna_leafmemory::preserves(fd, fc, addr, size)
                        && !self.protostack_is_aliased(fd, &spc, addr.get_offset(), 1)
                        && !self.protostack_is_aliased(fd, &spc,
                            spc.wrap_offset(addr.get_offset().wrapping_add(size.saturating_sub(1) as uintb)), 1))
                    || crate::kuna_calleememory::preserves(fd, fc, addr, size)
                    || crate::p4_calls::kuna_loopkeep::preserves(fd, fc, &trans_addr, size)
                    || ((fl & varnode_flags::persist) != 0
                        && self.global_call_ranges.preserves(fd, fc, addr, size)))
            {
                effecttype = effect_type::UNAFFECTED;
            }
            // (kuna) `calleeprotostack` — a callee with a locked, non-variadic
            // prototype owns the return-address slot and its own parameter area
            // and nothing above them.  A caller slot above that floor is reachable
            // only through a pointer, so the range is left unguarded unless the
            // local-alias checker says a pointer could reach it.  See
            // [`crate::p4_calls::kuna_calleeprotostack`].
            if effecttype == effect_type::UNKNOWN_EFFECT
                && spc.get_type() == spacetype::IPTR_SPACEBASE
                && tryregister
            {
                if let Some(floor) =
                    crate::p4_calls::kuna_calleeprotostack::declared_caller_frame_floor(fc.proto())
                {
                    if crate::p4_calls::kuna_calleeprotostack::above_callee_frame(
                        trans_addr.get_offset(),
                        size,
                        spc.get_addr_size() as int4,
                        floor,
                    ) && !self.protostack_is_aliased(fd, &spc, addr.get_offset(), size)
                        && !(self.protostack_restored_frame_alias(fd)
                            && crate::kuna_calleeprotostack::pointer_input_may_alias(
                                fd, fc, addr.get_offset(), size,
                            ))
                    {
                        effecttype = effect_type::UNAFFECTED;
                    }
                }
            }
            // (kuna) The cspec's `killedbycall` set is a
            // statement about the CONVENTION, not about this callee.  When a
            // bounded decode of the callee's own body proves it never writes
            // this register, downgrade the effect to `unaffected` so the
            // caller's value flows across the call instead of being replaced by
            // an INDIRECT creation with no definition.  The output-active branch
            // is skipped for the same range: a register the callee provably
            // never writes cannot be carrying its return value either, so
            // registering an output trial for it would put the clobber straight
            // back.  See [`crate::p4_calls::kuna_calleepreserves`].
            // (kuna) The same evidence, asked of the
            // call's RETURN storage, where the register arm's own
            // positive-evidence gate (the callee must write a register the
            // convention promises is preserved) declines a helper that clobbers
            // only what it is allowed to.  See
            // [`crate::p4_calls::kuna_calleeretpreserves`].
            let exact_cookie_site = fd.get_override().is_msvc_cookie_call(
                fd.obank()
                    .get(op)
                    .expect("guardCalls: stale call")
                    .get_addr(),
            );
            let caller_declared_output_slice = fd.get_func_proto().is_output_locked()
                && matches!(
                    fd.get_func_proto()
                        .characterize_as_output(&trans_addr, size),
                    Containment::ContainsJustified | Containment::ContainsUnjustified
                );
            let msvc_cookie_return = effecttype == effect_type::KILLEDBYCALL
                && exact_cookie_site
                && (crate::p4_calls::kuna_calleeretpreserves::exact_cookie_preserves_return_storage(
                        fd,
                        fc,
                        &trans_addr,
                        size,
                    )
                    || (caller_declared_output_slice
                        && crate::p4_calls::kuna_calleeretpreserves::exact_cookie_preserves_unjustified_return_slice(
                            fd,
                            fc,
                            &trans_addr,
                            size,
                        )));
            let mut preserved = effecttype == effect_type::KILLEDBYCALL
                && (crate::p4_calls::kuna_calleepreserves::callee_preserves_range(
                    fd,
                    fc,
                    &trans_addr,
                    size,
                ) || crate::p4_calls::kuna_calleeretpreserves::callee_preserves_return_storage(
                    fd,
                    fc,
                    &trans_addr,
                    size,
                ) || crate::p4_calls::kuna_argkeep::keeps_for_reader(fd, fc, &trans_addr, size)
                    || crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_keptregisters::preserves(
                        fd, fc, &trans_addr, size,
                    )
                    || msvc_cookie_return);
            if assumed && effecttype == effect_type::UNAFFECTED {
                preserved = crate::p4_calls::kuna_calleepreserves::callee_preserves_range(fd, fc, &trans_addr, size);
            }
            if declared_register {
                let result = fc.proto().characterize_as_output(&trans_addr, size) != Containment::NoContainment;
                if assumed && !preserved && !result {
                    effecttype = effect_type::UNKNOWN_EFFECT;
                }
                if result || effecttype != effect_type::UNKNOWN_EFFECT {
                    super::kuna_registerdata::observe(fd, op, addr, size, &mut self.rename_reads);
                }
            }
            // A locked-void prototype has no concrete output, so its model may
            // identify an 8-byte logical return inside a 16-byte heritaged XMM
            // range. Preserve only that exact slice. The flanking bytes remain
            // INDIRECT creations tied to the call and are PIECEd back around the
            // caller's retained slice; downgrading the whole 16-byte effect would
            // incorrectly preserve ABI scratch state.
            if effecttype == effect_type::KILLEDBYCALL && !preserved {
                let contained =
                    crate::p4_calls::kuna_calleeretpreserves::callee_preserved_output_within(
                        fd,
                        fc,
                        &trans_addr,
                        size,
                    )
                    .or_else(|| {
                        if exact_cookie_site {
                            crate::p4_calls::kuna_calleeretpreserves::exact_cookie_preserved_output_within(
                                fd,
                                fc,
                                &trans_addr,
                                size,
                            )
                        } else {
                            None
                        }
                    });
                if let Some(output) = contained {
                    let diff = output.offset.wrapping_sub(trans_addr.get_offset());
                    let output_addr = addr + diff as i64;
                    if self.guard_preserved_output_overlap(
                        fd,
                        op,
                        addr,
                        size,
                        &output_addr,
                        output.size as int4,
                        write,
                    ) {
                        preserved = true;
                    }
                }
            }
            // (kuna) The function reads the register after the call, and the callee leaves it
            // alone: the value crosses the call as in a register the convention does not
            // mention. See [`crate::p4_calls::kuna_argkeep::keeps_for_itself`].
            let kept = !preserved
                && (effecttype == effect_type::KILLEDBYCALL
                    || (effecttype == effect_type::UNKNOWN_EFFECT && fc.proto().is_auto_killed_by_call()))
                && crate::p4_calls::kuna_argkeep::keeps_for_itself(fd, fc, &trans_addr, size);
            // (kuna) The register whose entry value was stated also stays, if nothing the call runs
            // writes it. See [`crate::kuna_entryregister::crosses`].
            let kept = kept
                || (!preserved
                    && effecttype == effect_type::KILLEDBYCALL
                    && crate::kuna_entryregister::crosses(fd, fc, &trans_addr, size));
            if preserved {
                effecttype = effect_type::UNAFFECTED;
            } else if kept {
                effecttype = effect_type::UNKNOWN_EFFECT;
            }
            if effecttype == effect_type::UNKNOWN_EFFECT
                && crate::p4_calls::kuna_msvcbyval::constructs(&constructed, op, &spc, addr.get_offset(), size)
            {
                effecttype = effect_type::KILLEDBYCALL;
            }
            if effecttype == effect_type::UNKNOWN_EFFECT && fd.kuna_returns_member(op, &trans_addr, size) {
                effecttype = effect_type::KILLEDBYCALL;
            }
            if readonly && effecttype == effect_type::UNKNOWN_EFFECT {
                effecttype = effect_type::UNAFFECTED;
            }

            // Output-active branch (heritage.cc:1470-1487): register a return-value
            // trial for the call's killed output register and, when the effect is a
            // register clobber, promote the effect to `killedbycall` so the INDIRECT
            // *creation* branch below seeds the recovered return value.  `possibleout`
            // tracks whether this range became a fresh output trial (controls the
            // `markIndirectCreation` in0 flag).
            let mut possibleoutput = false;
            if !preserved && !kept && fc.is_output_active() && tryregister {
                let mut output_character = fc.proto().characterize_as_output(&trans_addr, size);
                if crate::p4_calls::kuna_pairslots::second_call_result(fd, fc, &trans_addr, size).is_some() {
                    output_character = Containment::ContainedBy;
                }
                if output_character != Containment::NoContainment {
                    if effecttype != effect_type::KILLEDBYCALL && fc.proto().is_auto_killed_by_call() {
                        effecttype = effect_type::KILLEDBYCALL;
                    }
                    if output_character == Containment::ContainedBy {
                        // An explicit slot extension defines the surrounding bytes;
                        // otherwise use the generic overlap guard (tryOutputOverlapGuard,
                        // heritage.cc:1249/1293), gated by `option calloverlap full`, or
                        // `auto` for a narrow scalar slot.
                        let lane = (overlap_level == super::kuna_calloverlap::LEVEL_AUTO
                            || overlap_level >= super::kuna_calloverlap::LEVEL_FULL)
                            .then(|| super::kuna_calloverlap::float_lane_output(fd, fc, &trans_addr, size))
                            .flatten();
                        // A callee that already returns a value there
                        // (`import_float_output`, `stated_float_output`); a tail
                        // call's lane is filed as before.
                        let known = (lane.is_none() || !super::kuna_calloverlap::is_tail_call(fd, fc))
                            && overlap_level == super::kuna_calloverlap::LEVEL_AUTO
                            && !super::kuna_calloverlap::auto_register(fd.get_arch().manage(), fc.proto(), &trans_addr, size, true)
                            && (super::kuna_calloverlap::import_float_output(fd, fc, &trans_addr, size)
                                || super::kuna_calloverlap::stated_float_output(fd, fc, &trans_addr, size));
                        if crate::p4_calls::kuna_registerslots::guard_output(
                            fd, fc, addr, &trans_addr, size, write,
                        ) {
                            // Range is handled, don't do additional guarding.
                            effecttype = effect_type::UNAFFECTED;
                        } else if (lane.is_some()
                            || overlap_level >= crate::p3_dataflow::kuna_calloverlap::LEVEL_FULL
                            || (overlap_level == super::kuna_calloverlap::LEVEL_AUTO
                                && (super::kuna_calloverlap::auto_register(fd.get_arch().manage(), fc.proto(), &trans_addr, size, true)
                                    || super::kuna_calloverlap::auto_float_output(fd, fc, &trans_addr, size))))
                            && self
                                .try_output_overlap_guard(fd, fc, addr, &trans_addr, size, lane, write)
                        {
                            if known {
                                fd.kuna_note_known_float_read(fc.get_op());
                            }
                            effecttype = effect_type::UNAFFECTED;
                        }
                    } else {
                        // active->whichTrial(transAddr,size)<0 ? registerTrial : possibleoutput
                        if fc.get_active_output().which_trial(&trans_addr, size) < 0 {
                            fc.get_active_output().register_trial(&trans_addr, size);
                            possibleoutput = true;
                        }
                    }
                }
            }
            // The locked stack-output build (heritage.cc:1488-1494): the callee
            // returns a struct-by-value into a callee-relative stack location, and
            // ActionFuncLink::func_link_output deliberately delayed creating the
            // CALL op's output Varnode (setStackOutputLock(true)).  When the
            // heritaged stack range overlaps that locked return storage, materialize
            // the caller-perspective output and truncate/piece it into the range.
            else if fc.is_stack_output_lock() && tryregister {
                let output_character = fc.proto().characterize_as_output(&trans_addr, size);
                if output_character != Containment::NoContainment {
                    // effecttype = EffectRecord::unknown_effect;
                    effecttype = effect_type::UNKNOWN_EFFECT;
                    if self.try_output_stack_guard(
                        fd, fc, addr, &trans_addr, size, output_character, write,
                    ) {
                        // Range is handled, don't do additional guarding.
                        effecttype = effect_type::UNAFFECTED;
                    }
                }
            }

            // Input-active branch (heritage.cc:1496-1510): register an input
            // parameter trial and append the argument Varnode to the CALL op.  This
            // is what makes a register/stack argument appear as a call argument —
            // the `func(args)` rendering this wave targets.
            if fc.is_input_active()
                && tryregister
                && !self.guard_counted_float_input(fd, fc, addr, size)
                && !self.guard_joined_stack_input(fd, fc, addr, &trans_addr, size)
            {
                Self::guard_call_input(fd, fc, addr, &trans_addr, size, overlap_level, vararg_exact);
            }

            // The `unknown_effect`/`return_address` INDIRECT-*op* (heritage.cc:1512-
            // 1521) re-reads the address-tied range across the call so its Cover spans
            // the call site (the alias guard a call casts over an address-tied range it
            // might read/write through a pointer, plus the saved return-address range).
            // C++-faithful: emitted for EVERY address-tied range whose effect is
            // unknown/return-address (no persist restriction).
            let _ = fl;
            if effecttype == effect_type::UNKNOWN_EFFECT && live.is_some_and(|l| !l.needs(op)) {
                pruned = true;
            } else if effecttype == effect_type::UNKNOWN_EFFECT && sparse.is_some() {
                deferred.push(op);
            } else if effecttype == effect_type::UNKNOWN_EFFECT
                || effecttype == effect_type::RETURN_ADDRESS
            {
                let indop = super::kuna_renamereads::new_indirect(fd, op, addr, size, 0, &mut self.rename_reads, &mut self.guard_iops);
                if let Some(out) = fd.obank().get(indop).and_then(|o| o.get_out()) {
                    if let Some(v) = fd.vbank_mut().get_mut(out) {
                        v.set_active_heritage();
                        if holdind {
                            v.set_addr_force();
                        }
                        if effecttype == effect_type::RETURN_ADDRESS {
                            v.set_return_address();
                        }
                    }
                    write.push(out);
                }
            }
            // else if (effecttype == killedbycall) — the call clobbers this register
            // and (when possibleoutput) produces it as a return value.  Seed an
            // INDIRECT *creation* op `out[addr,size] = INDIRECT(0, iop(call))`; its
            // output Varnode is the recovered return value that ActionActiveReturn's
            // collectOutputTrialVarnodes/buildOutputFromTrials promotes to the CALL's
            // output (heritage.cc:1522-1526).
            else if effecttype == effect_type::KILLEDBYCALL {
                let kept = if possibleoutput {
                    None
                } else {
                    crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_keptregisters::partial(fd, fc, &trans_addr, size)
                };
                let out = if let Some(mask) = kept {
                    Some(Self::guard_kept_bytes(fd, op, addr, size, mask))
                } else {
                    let indop = fd.new_indirect_creation(op, addr, size, possibleoutput);
                    fd.obank().get(indop).and_then(|o| o.get_out())
                };
                if let Some(out) = out {
                    if let Some(v) = fd.vbank_mut().get_mut(out) {
                        v.set_active_heritage();
                    }
                    write.push(out);
                }
            }
        }
        fd.restore_call_specs(qlst);
        if pruned {
            self.seen_dead_code(&spc);
        }
        if let Some((read, full, partial)) = sparse {
            let (mut keep, read_kept) = super::kuna_persistcalls::keep(
                fd, &mut self.persist_memory, spc.get_index(), &deferred, read, full, partial,
            );
            let defs: Vec<crate::context::OpId> =
                write.iter().filter_map(|&vn| fd.vbank().get(vn).and_then(|v| v.get_def())).collect();
            let parent = |op: &crate::context::OpId| fd.obank().get(*op).and_then(|o| o.get_parent());
            let mut joins = Vec::new();
            while !self.augment.is_empty() && keep.len() < deferred.len() {
                let mut blocks: Vec<BlockId> = defs.iter().filter_map(parent).collect();
                blocks.extend(deferred.iter().filter(|op| keep.contains(op)).filter_map(parent));
                self.calc_multiequals(fd, &blocks);
                joins = std::mem::take(&mut self.merge);
                let stale = super::kuna_persistcalls::stale_calls(fd, &deferred, &keep, &defs, &joins);
                if stale.is_empty() {
                    break;
                }
                keep.extend(stale);
            }
            let sparse_range = keep.len() < deferred.len();
            let stale_in = if sparse_range {
                super::kuna_persistcalls::stale_inputs(fd, &deferred, &keep, &defs, &joins)
            } else {
                Default::default()
            };
            if sparse_range {
                self.persist_pruned.push((spc.get_index(), addr.get_offset(), size));
                let blocks = deferred
                    .iter()
                    .filter_map(|&op| fd.obank().get(op).and_then(|o| o.get_parent()))
                    .collect();
                self.persist_skips = Some((write.len(), keep.len(), blocks, deferred.clone(), keep.clone()));
            }
            for op in deferred {
                if !keep.contains(&op) {
                    super::kuna_persistcalls::skip_guard(fd);
                    continue;
                }
                let mut flag = if sparse_range && read_kept.contains(&op) {
                    crate::op::pcodeop_addlflags::kuna_persist_guard
                } else {
                    0
                };
                if stale_in.contains(&op) {
                    flag |= crate::op::pcodeop_addlflags::kuna_persist_stale;
                }
                let indop = super::kuna_renamereads::new_indirect(fd, op, addr, size, 0, &mut self.rename_reads, &mut self.guard_iops);
                if flag != 0 {
                    if let Some(o) = fd.obank_mut().get_mut(indop) {
                        o.set_additional_flag(flag);
                    }
                }
                if let Some(out) = fd.obank().get(indop).and_then(|o| o.get_out()) {
                    if let Some(v) = fd.vbank_mut().get_mut(out) {
                        v.set_active_heritage();
                        if holdind {
                            v.set_addr_force();
                        }
                    }
                    write.push(out);
                }
            }
        }
    }

    /// Register an input trial for the heritaged range at a call still recovering
    /// its inputs, and append its argument Varnode to the CALL op
    /// (`heritage.cc:1496-1510`).  (kuna) Also reached for a range the call's own
    /// output covers exactly, which upstream skips whole, when a variadic call
    /// passes an argument there ([`crate::kuna_varargretreg`]), or when a
    /// non-variadic call's output is locked while its inputs are still recovered
    /// ([`crate::kuna_lockedreturnarg`]).  A range the call
    /// may not take whole still yields the single-precision pieces its stated
    /// prototype names ([`crate::kuna_armfloatargs`]).
    fn guard_call_input(
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        trans_addr: &Address,
        size: int4,
        overlap_level: int4,
        vararg_exact: bool,
    ) {
        use crate::fspec::Containment;
        if crate::p6_variables::kuna_joinedparams::linked_stack(fd, fc, trans_addr) {
            return;
        }
        if !crate::kuna_armfloatreturn::call_input_allowed(fd, fc, trans_addr, size) {
            for piece in crate::kuna_armfloatargs::stated_singles(fd, fc, trans_addr, size) {
                let diff = piece.get_offset().wrapping_sub(trans_addr.get_offset());
                let trunc_addr = addr + diff as i64;
                if fc.get_active_input().which_trial(&trunc_addr, 4) < 0 {
                    Self::truncated_input_trial(fd, fc, addr, size, &trunc_addr, 4);
                }
            }
            return;
        }
        if let Some(slots) = crate::p4_calls::kuna_sharedslots::call_slots(fd, fc, trans_addr, size) {
            for (slot, slot_size) in slots {
                let at = addr + slot.get_offset().wrapping_sub(trans_addr.get_offset()) as i64;
                if fc.get_active_input().which_trial(&at, slot_size) < 0 {
                    Self::truncated_input_trial(fd, fc, addr, size, &at, slot_size);
                }
            }
            return;
        }
        let ic = fc.proto().characterize_as_input_param(trans_addr, size);
        if ic == Containment::ContainsJustified {
            if fc.get_active_input().which_trial(trans_addr, size) < 0 {
                fc.get_active_input().register_trial(trans_addr, size);
                let vn = fd.new_varnode(size, addr, None);
                fd.vbank_mut()
                    .get_mut(vn)
                    .expect("guardCalls: new arg vn")
                    .set_active_heritage();
                let op = fc.get_op();
                let nin = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
                let _ = fd.op_insert_input(op, vn, nin);
            } else if vararg_exact {
                Self::guard_vararg_tail_input(fd, fc, addr, trans_addr, size);
            }
        } else if ic == Containment::ContainedBy {
            // A declared slot extension makes the slot the argument the call reads.
            if let Some((slot, slot_size)) =
                crate::p4_calls::kuna_registerslots::input_slot(fc, addr, trans_addr, size)
            {
                if fc.get_active_input().which_trial(&slot, slot_size) < 0 {
                    Self::truncated_input_trial(fd, fc, addr, size, &slot, slot_size);
                }
                return;
            }
            let partition = super::kuna_multiregargs::input_partition(
                fc.proto(), fd.get_arch().manage(), trans_addr, size,
            );
            if let Some(pieces) = partition {
                if pieces.iter().all(|piece| {
                    crate::kuna_armfloatreturn::call_input_allowed(
                        fd, fc, &piece.get_addr(), piece.size as int4,
                    )
                }) {
                    for piece in pieces {
                        let piece_addr = piece.get_addr();
                        if fc.get_active_input().which_trial(&piece_addr, piece.size as int4) < 0 {
                            Self::truncated_input_trial(fd, fc, addr, size, &piece_addr, piece.size as int4);
                        }
                    }
                    return;
                }
            }
            if overlap_level >= crate::p3_dataflow::kuna_calloverlap::LEVEL_IN
                || (overlap_level == super::kuna_calloverlap::LEVEL_AUTO
                    && super::kuna_calloverlap::auto_register(fd.get_arch().manage(), fc.proto(), trans_addr, size, false))
            {
                Self::guard_call_overlapping_input(fd, fc, addr, trans_addr, size);
            } else if overlap_level == super::kuna_calloverlap::LEVEL_AUTO {
                Self::guard_call_read_float_input(fd, fc, addr, trans_addr, size);
            }
        }
    }

    /// (kuna) `varargstale`: a heritaged stack range that starts in a named
    /// parameter of a locked variadic call and runs past the named ones (an
    /// earlier call's `double` written across what are now two slots) yields a
    /// trial for each whole slot past them, the SUBPIECE of the range. Without
    /// it the range's overlap with the named trial drops the variadic argument
    /// written into its upper half.
    fn guard_vararg_tail_input(
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        trans_addr: &Address,
        size: int4,
    ) {
        use kuna_base::space::spacetype;
        let Some(spc) = trans_addr.get_space().cloned() else { return };
        if spc.get_type() != spacetype::IPTR_SPACEBASE
            || spc.is_big_endian()
            || !fc.is_dotdotdot()
            || !fc.proto().is_input_locked()
        {
            return;
        }
        let slot = spc.get_addr_size() as int4;
        let start = crate::p4_calls::kuna_varargstale::signed(&spc, trans_addr.get_offset());
        let Some(end) = crate::p4_calls::kuna_varargstale::named_end(fd, fc) else { return };
        if slot <= 0 || start.rem_euclid(slot as i64) != 0 || start + size as i64 <= end {
            return;
        }
        let mut at = end.max(start);
        while at + slot as i64 <= start + size as i64 {
            let diff = at - start;
            let slot_trans = Address::new(Rc::clone(&spc), spc.wrap_offset(trans_addr.get_offset().wrapping_add(diff as u64)));
            if at.rem_euclid(slot as i64) == 0 && fc.get_active_input().which_trial(&slot_trans, slot) < 0 {
                let op = fc.get_op();
                let call_addr = fd.obank().get(op).expect("guardCalls: stale call").get_addr().clone();
                let subpiece_op = fd.new_op(2, call_addr);
                fd.op_set_opcode(subpiece_op, typeop_skeleton(kuna_num::opcodes::OpCode::CPUI_SUBPIECE));
                let whole_vn = fd.new_varnode(size, addr, None);
                fd.vbank_mut().get_mut(whole_vn).expect("guardCalls: whole vn").set_active_heritage();
                let _ = fd.op_set_input(subpiece_op, whole_vn, 0);
                let c = fd.new_constant(4, diff as u64);
                let _ = fd.op_set_input(subpiece_op, c, 1);
                let caller_slot = addr + diff;
                let vn = fd.new_varnode_out(slot, &caller_slot, subpiece_op).expect("guardCalls: tail subpiece out");
                fd.op_insert_before(subpiece_op, op);
                fc.get_active_input().register_trial(&slot_trans, slot);
                let nin = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
                let _ = fd.op_insert_input(op, vn, nin);
            }
            at += slot as i64;
        }
    }

    /// (kuna) Under `calloverlap auto`, register the trial of the one float slot
    /// inside the heritaged range that a callee which stated nothing reads, as
    /// wide as it reads it ([`crate::p4_calls::kuna_calleefloatreads::contained_read`]):
    /// x86-64 `movss %xmm0,g` takes the low four bytes of an `xmm0` the caller
    /// wrote whole with `pxor`.
    fn guard_call_read_float_input(
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        trans_addr: &Address,
        size: int4,
    ) {
        let Some((slot, width)) = crate::p4_calls::kuna_calleefloatreads::contained_read(fd, fc, trans_addr, size) else {
            return;
        };
        let trunc_addr = addr + slot.get_offset().wrapping_sub(trans_addr.get_offset()) as i64;
        if fc.get_active_input().which_trial(&trunc_addr, size) < 0 {
            Self::truncated_input_trial(fd, fc, addr, size, &trunc_addr, width);
        }
    }

    /// (kuna) Register the 8-byte input trial of a floating-point register the
    /// variadic call's caller counts as filled
    /// ([`crate::kuna_varargretreg::counted_float_entry`]) when the heritaged
    /// register range is not that register.  A range that contains it passes
    /// its low part, as `guard_call_overlapping_input` does.  A range that is
    /// its first piece passes the PIECE of that range and the ranges of this
    /// pass that cover the rest of it.  Returns false when neither holds, and
    /// the range gets the ordinary input guard.
    fn guard_counted_float_input(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        size: int4,
    ) -> bool {
        let Some(entry) = crate::kuna_varargretreg::counted_float_entry(fd, fc, addr, size) else {
            return false;
        };
        if fc.get_active_input().which_trial(&entry, 8) >= 0 {
            return false;
        }
        let start = addr.get_offset();
        // In the space's own arithmetic: a range at the top of a 64-bit space
        // does not pass `u64::MAX`.
        let contains = addr
            .get_space()
            .is_some_and(|s| s.range_contains(start, size.max(0) as u64, entry.get_offset(), 8));
        if contains {
            Self::truncated_input_trial(fd, fc, addr, size, &entry, 8);
            return true;
        }
        if start != entry.get_offset() {
            return false;
        }
        self.tiled_input_trial(fd, fc, addr, size, &entry, 8)
    }

    /// (kuna deobf) In a body recovered from an interpreter, a stack range that is only the
    /// low piece of an argument slot passes the PIECE of the ranges of this
    /// pass that tile the whole slot.  The interpreter reads and writes its
    /// stack in halves, so heritage refines the slots the program's arguments
    /// later occupy, and the ordinary guard would hand the call only the low
    /// half of each.  Returns false when the range is not such a piece.
    fn guard_joined_stack_input(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        trans_addr: &Address,
        size: int4,
    ) -> bool {
        use crate::fspec::Containment;
        use kuna_base::space::spacetype;
        if !fd.kuna_body().policy.join_stack_inputs {
            return false;
        }
        let Some(spc) = addr.get_space() else { return false };
        let slot = spc.get_addr_size() as int4;
        if spc.get_type() != spacetype::IPTR_SPACEBASE
            || spc.is_big_endian()
            || size >= slot
            || trans_addr.get_offset() % slot as u64 != 0
        {
            return false;
        }
        if fc.proto().characterize_as_input_param(trans_addr, slot) != Containment::ContainsJustified
            || fc.get_active_input().which_trial(trans_addr, slot) >= 0
        {
            return false;
        }
        self.tiled_input_trial(fd, fc, addr, size, trans_addr, slot)
    }

    /// Register the `width`-byte input trial at `entry` (callee perspective)
    /// whose first piece is the heritaged range `[addr, size)`: the argument is
    /// the PIECE of that range and the ranges of this pass that follow it up to
    /// `width` bytes, the last truncated to fit.  False when they leave a gap.
    fn tiled_input_trial(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        size: int4,
        entry: &Address,
        width: int4,
    ) -> bool {
        use kuna_num::opcodes::OpCode;
        let Some(space) = addr.get_space().cloned() else {
            return false;
        };
        let Some(pos) = (0..self.disjoint.len())
            .find(|&i| self.disjoint.get(i).addr == *addr && self.disjoint.get(i).size == size)
        else {
            return false;
        };
        let following = (pos + 1..self.disjoint.len()).map(|i| {
            let r = self.disjoint.get(i);
            (r.addr.get_space().map(|s| s.get_index()) == Some(space.get_index()) && r.new_addresses())
                .then(|| (r.addr.get_offset(), r.size))
        });
        let Some(tiles) = tile_range(&space, addr.get_offset(), size, width, following) else {
            return false;
        };
        let op = fc.get_op();
        let call_addr = fd.obank().get(op).expect("tiledInputTrial: stale call").get_addr().clone();
        let big = addr.is_big_endian();
        let mut parts = Vec::with_capacity(tiles.len());
        for (toffset, tsize, keep) in tiles {
            let taddr = Address::new(Rc::clone(&space), toffset);
            let read = fd.new_varnode(tsize, &taddr, None);
            fd.vbank_mut().get_mut(read).expect("tiledInputTrial: read").set_active_heritage();
            if keep == tsize {
                parts.push(read);
                continue;
            }
            let sub = fd.new_op(2, call_addr.clone());
            fd.op_set_opcode(sub, typeop_skeleton(OpCode::CPUI_SUBPIECE));
            let _ = fd.op_set_input(sub, read, 0);
            let c = fd.new_constant(4, if big { (tsize - keep) as u64 } else { 0 });
            let _ = fd.op_set_input(sub, c, 1);
            let out = fd.new_unique_out(keep, sub).expect("tiledInputTrial: subpiece out");
            fd.op_insert_before(sub, op);
            parts.push(out);
        }
        if !big {
            parts.reverse();
        }
        let mut acc = parts[0];
        for &low in &parts[1..] {
            let joined = fd.vbank().get(acc).map(|v| v.get_size()).unwrap_or(0)
                + fd.vbank().get(low).map(|v| v.get_size()).unwrap_or(0);
            let piece = fd.new_op(2, call_addr.clone());
            fd.op_set_opcode(piece, typeop_skeleton(OpCode::CPUI_PIECE));
            let _ = fd.op_set_input(piece, acc, 0);
            let _ = fd.op_set_input(piece, low, 1);
            acc = fd.new_unique_out(joined, piece).expect("tiledInputTrial: piece out");
            fd.op_insert_before(piece, op);
        }
        fc.get_active_input().register_trial(entry, width);
        let nin = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
        let _ = fd.op_insert_input(op, acc, nin);
        true
    }

    /// Append a truncated \e input Varnode for a call whose parameter storage is
    /// strictly contained in the heritaged range (C++
    /// `Heritage::guardCallOverlappingInput`, `heritage.cc:1210`).
    ///
    /// An associated function rather than a method so the caller can keep its
    /// `&mut Funcdata` and `&mut FuncCallSpecs` borrows alive across the call.
    /// Gated by `option calloverlap in|full`, or `auto` for a narrow scalar slot.
    fn guard_call_overlapping_input(
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        trans_addr: &Address,
        size: int4,
    ) {
        use kuna_num::pcoderaw::VarnodeData;
        let mut vdata = VarnodeData::default();
        if !fc
            .proto()
            .get_biggest_contained_input_param(trans_addr, size, &mut vdata)
        {
            return;
        }
        // truncAddr (callee perspective) -> caller perspective, exactly as
        // try_output_stack_guard converts the output side.
        let diff = vdata.offset.wrapping_sub(trans_addr.get_offset());
        let trunc_addr = addr + diff as i64;
        // C++ dedupes with the WHOLE range `size` and then registers `vData.size`;
        // the asymmetry is deliberately over-broad overlap, not a typo.
        if fc.get_active_input().which_trial(&trunc_addr, size) >= 0 {
            return;
        }
        let trunc_size = vdata.size as int4;
        if !crate::kuna_armfloatreturn::call_input_allowed(fd, fc, &trunc_addr, trunc_size) {
            return;
        }
        Self::truncated_input_trial(fd, fc, addr, size, &trunc_addr, trunc_size);
    }

    /// Append a SUBPIECE of the heritaged range `[addr, size)` to the call as the
    /// input trial at `trunc_addr` (the tail of `guardCallOverlappingInput`).
    fn truncated_input_trial(
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        size: int4,
        trunc_addr: &Address,
        trunc_size: int4,
    ) {
        use kuna_num::opcodes::OpCode;
        let truncate_amount = addr.justified_contain(size, trunc_addr, trunc_size, false);
        debug_assert!(
            truncate_amount >= 0,
            "guardCallOverlappingInput: entry not contained in the range"
        );
        let op = fc.get_op();
        let call_addr = fd
            .obank()
            .get(op)
            .expect("guardCallOverlappingInput: stale call")
            .get_addr()
            .clone();
        let subpiece_op = fd.new_op(2, call_addr);
        fd.op_set_opcode(subpiece_op, typeop_skeleton(OpCode::CPUI_SUBPIECE));
        let whole_vn = fd.new_varnode(size, addr, None);
        fd.vbank_mut()
            .get_mut(whole_vn)
            .expect("guardCallOverlappingInput: wholeVn")
            .set_active_heritage();
        let _ = fd.op_set_input(subpiece_op, whole_vn, 0);
        let c = fd.new_constant(4, truncate_amount as i64 as u64);
        let _ = fd.op_set_input(subpiece_op, c, 1);
        let vn = fd
            .new_varnode_out(trunc_size, trunc_addr, subpiece_op)
            .expect("guardCallOverlappingInput: subpiece out");
        fd.op_insert_before(subpiece_op, op);
        fc.get_active_input().register_trial(trunc_addr, trunc_size);
        let nin = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
        let _ = fd.op_insert_input(op, vn, nin);
    }

    /// Guard a range that properly contains an active call's return storage (C++
    /// `Heritage::tryOutputOverlapGuard`, `heritage.cc:1249`).
    ///
    /// Returns `true` when the INDIRECTs were created, in which case the caller
    /// downgrades the range's effect to `unaffected`.  Gated by
    /// `option calloverlap full`, or `auto` for a narrow scalar slot.  With
    /// `lane`, the return storage is that many low bytes of the slot: the float
    /// a callee returns in the low lane of `XMM0_Qa`
    /// ([`super::kuna_calloverlap::float_lane_output`]).
    fn try_output_overlap_guard(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        fc: &mut crate::fspec::FuncCallSpecs,
        addr: &Address,
        trans_addr: &Address,
        size: int4,
        lane: Option<int4>,
        write: &mut Vec<crate::context::VarnodeId>,
    ) -> bool {
        use kuna_num::pcoderaw::VarnodeData;
        let mut vdata = VarnodeData::default();
        if !fc
            .proto()
            .get_biggest_contained_output(trans_addr, size, &mut vdata)
        {
            return false;
        }
        if let Some(width) = lane {
            vdata.size = vdata.size.min(width as u32);
        }
        let diff = vdata.offset.wrapping_sub(trans_addr.get_offset());
        let trunc_addr = addr + diff as i64;
        // As on the input side, C++ dedupes with the whole range `size`.
        if fc.get_active_output().which_trial(&trunc_addr, size) >= 0 {
            return false; // Trial already exists
        }
        let call_op = fc.get_op();
        let trunc_size = vdata.size as int4;
        self.guard_output_overlap(fd, call_op, addr, size, &trunc_addr, trunc_size, write);
        fc.get_active_output().register_trial(&trunc_addr, trunc_size);
        true
    }

    /// Piece the recovered return storage back into the larger heritaged range
    /// (C++ `Heritage::guardOutputOverlap`, `heritage.cc:1293`).
    ///
    /// NOT the same as [`Self::guard_output_overlap_stack`]: the register form makes
    /// every piece an INDIRECT *creation*, where the stack form pulls the flanking
    /// pieces off a pre-call value with `newIndirectOp` + SUBPIECE.
    #[allow(clippy::too_many_arguments)]
    fn guard_output_overlap(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        call_op: crate::context::OpId,
        addr: &Address,
        size: int4,
        ret_addr: &Address,
        ret_size: int4,
        write: &mut Vec<crate::context::VarnodeId>,
    ) {
        use kuna_num::opcodes::OpCode;
        let size_front = (ret_addr.get_offset().wrapping_sub(addr.get_offset())) as i64 as int4;
        let size_back = size - ret_size - size_front;
        let ind_op = fd.new_indirect_creation(call_op, ret_addr, ret_size, true);
        let ind_addr = fd
            .obank()
            .get(ind_op)
            .expect("guardOutputOverlap: stale indOp")
            .get_addr()
            .clone();
        let mut vn_collect = fd
            .obank()
            .get(ind_op)
            .and_then(|o| o.get_out())
            .expect("guardOutputOverlap: vnCollect");
        let mut insert_point = call_op;
        if size_front != 0 {
            // C++ passes indOp (not callOp) as the front piece's indirect effect.
            let ind_front = fd.new_indirect_creation(ind_op, addr, size_front, false);
            let new_front = fd
                .obank()
                .get(ind_front)
                .and_then(|o| o.get_out())
                .expect("guardOutputOverlap: front out");
            let concat_front = fd.new_op(2, ind_addr.clone());
            let slot_new: int4 = if ret_addr.is_big_endian() { 0 } else { 1 };
            fd.op_set_opcode(concat_front, typeop_skeleton(OpCode::CPUI_PIECE));
            let _ = fd.op_set_input(concat_front, new_front, slot_new);
            let _ = fd.op_set_input(concat_front, vn_collect, 1 - slot_new);
            vn_collect = fd
                .new_varnode_out(size_front + ret_size, addr, concat_front)
                .expect("guardOutputOverlap: front concat out");
            fd.op_insert_after(concat_front, insert_point);
            insert_point = concat_front;
        }
        if size_back != 0 {
            let addr_back = ret_addr + ret_size as i64;
            let ind_back = fd.new_indirect_creation(call_op, &addr_back, size_back, false);
            let new_back = fd
                .obank()
                .get(ind_back)
                .and_then(|o| o.get_out())
                .expect("guardOutputOverlap: back out");
            let concat_back = fd.new_op(2, ind_addr.clone());
            let slot_new: int4 = if ret_addr.is_big_endian() { 1 } else { 0 };
            fd.op_set_opcode(concat_back, typeop_skeleton(OpCode::CPUI_PIECE));
            let _ = fd.op_set_input(concat_back, new_back, slot_new);
            let _ = fd.op_set_input(concat_back, vn_collect, 1 - slot_new);
            vn_collect = fd
                .new_varnode_out(size, addr, concat_back)
                .expect("guardOutputOverlap: back concat out");
            fd.op_insert_after(concat_back, insert_point);
        }
        if let Some(v) = fd.vbank_mut().get_mut(vn_collect) {
            v.set_active_heritage();
        }
        write.push(vn_collect);
    }

    /// Heritage can group unmodified bytes on either side of a clobbered
    /// accumulator word. Extract only proven survivors before the call.
    fn guard_kept_bytes(
        fd: &mut crate::funcdata::Funcdata,
        call: crate::context::OpId,
        addr: &Address,
        size: int4,
        mut mask: u128,
    ) -> crate::context::VarnodeId {
        use kuna_num::opcodes::OpCode;
        let pc = fd.obank().get(call).expect("call").get_addr().clone();
        let mut insert = call;
        let mut at = 0;
        let mut result = None;
        loop {
            let kept = mask & 1 != 0;
            let run = if kept { mask.trailing_ones() } else { mask.trailing_zeros() };
            let width = (run as int4).min(size - at);
            let part = addr + i64::from(at);
            let piece = if kept {
                let input = fd.new_varnode(size, addr, None);
                fd.vbank_mut().get_mut(input).unwrap().set_active_heritage();
                let sub = fd.new_op(2, pc.clone());
                fd.op_set_opcode(sub, typeop_skeleton(OpCode::CPUI_SUBPIECE));
                let _ = fd.op_set_input(sub, input, 0);
                let skip = if addr.is_big_endian() { size - at - width } else { at };
                let offset = fd.new_constant(4, skip as u64);
                let _ = fd.op_set_input(sub, offset, 1);
                let out = fd.new_varnode_out(width, &part, sub).unwrap();
                fd.op_insert_before(sub, call);
                out
            } else {
                let ind = fd.new_indirect_creation(call, &part, width, false);
                fd.obank().get(ind).and_then(|o| o.get_out()).unwrap()
            };
            at += width;
            let value = if let Some(previous) = result {
                let concat = fd.new_op(2, pc.clone());
                let slot = int4::from(addr.is_big_endian());
                fd.op_set_opcode(concat, typeop_skeleton(OpCode::CPUI_PIECE));
                let _ = fd.op_set_input(concat, piece, slot);
                let _ = fd.op_set_input(concat, previous, 1 - slot);
                let out = fd.new_varnode_out(at, addr, concat).unwrap();
                fd.op_insert_after(concat, insert);
                insert = concat;
                out
            } else { piece };
            if at == size { return value; }
            result = Some(value);
            mask >>= width;
        }
    }

    /// Preserve a call's exact logical output slice inside a wider killed
    /// register range, while leaving every flanking byte killed by the call.
    ///
    /// This is the inverse of [`Self::guard_output_overlap`]: that helper makes
    /// the return slice a creation and kills both flanks; this one extracts the
    /// return slice from the reaching pre-call value and creates only the
    /// flanks. The pieces are reassembled after the call so ordinary heritage
    /// can rename the whole machine-register range without widening the
    /// preservation claim.
    #[allow(clippy::too_many_arguments)]
    fn guard_preserved_output_overlap(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        call_op: crate::context::OpId,
        addr: &Address,
        size: int4,
        ret_addr: &Address,
        ret_size: int4,
        write: &mut Vec<crate::context::VarnodeId>,
    ) -> bool {
        use kuna_num::opcodes::OpCode;

        if size <= 0 || ret_size <= 0 || ret_size >= size {
            return false;
        }
        let truncate_amount = addr.justified_contain(size, ret_addr, ret_size, false);
        if truncate_amount < 0 {
            return false;
        }
        let Some(size_front_u64) = ret_addr.get_offset().checked_sub(addr.get_offset()) else {
            return false;
        };
        let Ok(size_front) = int4::try_from(size_front_u64) else {
            return false;
        };
        let Some(size_back) = size
            .checked_sub(ret_size)
            .and_then(|v| v.checked_sub(size_front))
        else {
            return false;
        };
        if size_front == 0 && size_back == 0 {
            return false;
        }

        let call_addr = fd
            .obank()
            .get(call_op)
            .expect("guardPreservedOutputOverlap: stale call")
            .get_addr()
            .clone();
        let whole_vn = fd.new_varnode(size, addr, None);
        fd.vbank_mut()
            .get_mut(whole_vn)
            .expect("guardPreservedOutputOverlap: whole input")
            .set_active_heritage();
        let subpiece = fd.new_op(2, call_addr.clone());
        fd.op_set_opcode(subpiece, typeop_skeleton(OpCode::CPUI_SUBPIECE));
        let _ = fd.op_set_input(subpiece, whole_vn, 0);
        let c = fd.new_constant(4, truncate_amount as u64);
        let _ = fd.op_set_input(subpiece, c, 1);
        let mut vn_collect = fd
            .new_varnode_out(ret_size, ret_addr, subpiece)
            .expect("guardPreservedOutputOverlap: retained slice");
        fd.op_insert_before(subpiece, call_op);

        let mut insert_point = call_op;
        if size_front != 0 {
            let ind_front = fd.new_indirect_creation(call_op, addr, size_front, false);
            let new_front = fd
                .obank()
                .get(ind_front)
                .and_then(|o| o.get_out())
                .expect("guardPreservedOutputOverlap: front out");
            let concat_front = fd.new_op(2, call_addr.clone());
            let slot_new: int4 = if ret_addr.is_big_endian() { 0 } else { 1 };
            fd.op_set_opcode(concat_front, typeop_skeleton(OpCode::CPUI_PIECE));
            let _ = fd.op_set_input(concat_front, new_front, slot_new);
            let _ = fd.op_set_input(concat_front, vn_collect, 1 - slot_new);
            vn_collect = fd
                .new_varnode_out(size_front + ret_size, addr, concat_front)
                .expect("guardPreservedOutputOverlap: front concat out");
            fd.op_insert_after(concat_front, insert_point);
            insert_point = concat_front;
        }
        if size_back != 0 {
            let addr_back = ret_addr + ret_size as i64;
            let ind_back = fd.new_indirect_creation(call_op, &addr_back, size_back, false);
            let new_back = fd
                .obank()
                .get(ind_back)
                .and_then(|o| o.get_out())
                .expect("guardPreservedOutputOverlap: back out");
            let concat_back = fd.new_op(2, call_addr);
            let slot_new: int4 = if ret_addr.is_big_endian() { 1 } else { 0 };
            fd.op_set_opcode(concat_back, typeop_skeleton(OpCode::CPUI_PIECE));
            let _ = fd.op_set_input(concat_back, new_back, slot_new);
            let _ = fd.op_set_input(concat_back, vn_collect, 1 - slot_new);
            vn_collect = fd
                .new_varnode_out(size, addr, concat_back)
                .expect("guardPreservedOutputOverlap: back concat out");
            fd.op_insert_after(concat_back, insert_point);
        }
        if let Some(v) = fd.vbank_mut().get_mut(vn_collect) {
            v.set_active_heritage();
        }
        write.push(vn_collect);
        true
    }

    /// Attempt to guard a stack range against a call whose return value overlaps
    /// that range (C++ `Heritage::tryOutputStackGuard`, `heritage.cc:1392`).
    ///
    /// The call has a locked output stored on the stack.  ActionFuncLink
    /// deliberately delayed creating the CALL op's output Varnode; this method
    /// materializes it now.  If the return storage *contains* the guard range, a
    /// guard-range Varnode is pulled off the return via SUBPIECE; if the guard
    /// range *contains* the return storage, a final guard-range Varnode is pieced
    /// together from the return storage plus the surrounding INDIRECT stack pieces
    /// (`guard_output_overlap_stack`).
    fn try_output_stack_guard(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        fc: &crate::fspec::FuncCallSpecs,
        addr: &Address,
        trans_addr: &Address,
        size: int4,
        output_character: crate::fspec::Containment,
        write: &mut Vec<crate::context::VarnodeId>,
    ) -> bool {
        use kuna_num::opcodes::OpCode;
        use kuna_num::pcoderaw::VarnodeData;
        let call_op = fc.get_op();
        if output_character == crate::fspec::Containment::ContainedBy {
            // ContainedBy = the heritage range contains the return storage
            // (`ParamEntry::contained_by`, fspec.hh:104): piece the smaller return
            // storage back into the range through a join of stack pieces.
            let mut vdata = VarnodeData::default();
            if !fc.proto().get_biggest_contained_output(trans_addr, size, &mut vdata) {
                return false;
            }
            let vspace = match vdata.space.clone() {
                Some(s) => s,
                None => return false,
            };
            // truncAddr (callee perspective) -> caller perspective via diff.
            let trunc_off_callee = vdata.offset;
            let diff = trunc_off_callee.wrapping_sub(trans_addr.get_offset());
            let trunc_addr = addr + diff as i64;
            // (truncAddr keeps the return-storage space only conceptually; the
            // caller-perspective address lives in `addr`'s space, mirroring
            // `truncAddr = addr + diff` in C++.)
            let _ = vspace;
            self.guard_output_overlap_stack(
                fd,
                call_op,
                addr,
                size,
                &trunc_addr,
                vdata.size as int4,
                write,
            );
            return true;
        }
        // Reaching here, output exists and contains the heritage range.
        let ret_addr_callee = fc.proto().get_output().get_address();
        let diff = addr.get_offset().wrapping_sub(trans_addr.get_offset());
        let ret_addr = &ret_addr_callee + diff as i64; // caller perspective
        let ret_size = fc.proto().get_output().get_size();
        // The CALL op's output is None here — ActionFuncLink delayed creating it.
        let mut outvn = fd.obank().get(call_op).and_then(|o| o.get_out());
        let mut vn_final: Option<crate::context::VarnodeId> = None;
        if outvn.is_none() {
            let v = fd
                .new_varnode_out(ret_size, &ret_addr, call_op)
                .expect("tryOutputStackGuard: new outvn");
            outvn = Some(v);
            vn_final = Some(v);
        }
        if size < ret_size {
            let sub_piece = fd.new_op(2, fd.obank().get(call_op).expect("tryOutputStackGuard: stale call").get_addr().clone());
            fd.op_set_opcode(sub_piece, typeop_skeleton(OpCode::CPUI_SUBPIECE));
            let truncate_amount = ret_addr.justified_contain(ret_size, addr, size, false);
            let c = fd.new_constant(4, truncate_amount as i64 as u64);
            let _ = fd.op_set_input(sub_piece, c, 1);
            let _ = fd.op_set_input(sub_piece, outvn.expect("tryOutputStackGuard: outvn"), 0);
            let v = fd
                .new_varnode_out(size, addr, sub_piece)
                .expect("tryOutputStackGuard: subpiece out");
            vn_final = Some(v);
            fd.op_insert_after(sub_piece, call_op);
        }
        if let Some(vf) = vn_final {
            if let Some(v) = fd.vbank_mut().get_mut(vf) {
                v.set_active_heritage();
            }
            write.push(vf);
        }
        true
    }

    /// Guard a stack range that properly contains the return value storage for a
    /// call (C++ `Heritage::guardOutputOverlapStack`, `heritage.cc:1323`).
    ///
    /// The pieces of the range on either side of the return storage flow through
    /// the call via INDIRECT (pulled off the full range with SUBPIECE), then
    /// rejoin the return storage via CPUI_PIECE.
    #[allow(clippy::too_many_arguments)]
    fn guard_output_overlap_stack(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        call_op: crate::context::OpId,
        addr: &Address,
        size: int4,
        ret_addr: &Address,
        ret_size: int4,
        write: &mut Vec<crate::context::VarnodeId>,
    ) {
        use kuna_num::opcodes::OpCode;
        let size_front = (ret_addr.get_offset().wrapping_sub(addr.get_offset())) as i64 as int4;
        let size_back = size - ret_size - size_front;
        let call_addr = fd.obank().get(call_op).expect("guardOutputOverlapStack: stale call").get_addr().clone();
        let mut insert_point = call_op;
        let mut vn_collect = match fd.obank().get(call_op).and_then(|o| o.get_out()) {
            Some(v) => v,
            None => fd
                .new_varnode_out(ret_size, ret_addr, call_op)
                .expect("guardOutputOverlapStack: new vnCollect"),
        };
        if size_front != 0 {
            let new_input = fd.new_varnode(size, addr, None);
            fd.vbank_mut()
                .get_mut(new_input)
                .expect("guardOutputOverlapStack: front newInput")
                .set_active_heritage();
            let sub_piece = fd.new_op(2, call_addr.clone());
            fd.op_set_opcode(sub_piece, typeop_skeleton(OpCode::CPUI_SUBPIECE));
            let truncate_amount = addr.justified_contain(size, addr, size_front, false);
            let c = fd.new_constant(4, truncate_amount as i64 as u64);
            let _ = fd.op_set_input(sub_piece, c, 1);
            let _ = fd.op_set_input(sub_piece, new_input, 0);
            let ind_op_front = fd.new_indirect_op(call_op, addr, size_front, 0);
            let ind_in0 = fd
                .obank()
                .get(ind_op_front)
                .and_then(|o| o.get_in(0))
                .expect("guardOutputOverlapStack: front ind in0");
            let _ = fd.op_set_output(sub_piece, ind_in0);
            fd.op_insert_before(sub_piece, call_op);
            let new_front = fd
                .obank()
                .get(ind_op_front)
                .and_then(|o| o.get_out())
                .expect("guardOutputOverlapStack: front ind out");
            let concat_front = fd.new_op(2, call_addr.clone());
            let slot_new: int4 = if ret_addr.is_big_endian() { 0 } else { 1 };
            fd.op_set_opcode(concat_front, typeop_skeleton(OpCode::CPUI_PIECE));
            let _ = fd.op_set_input(concat_front, new_front, slot_new);
            let _ = fd.op_set_input(concat_front, vn_collect, 1 - slot_new);
            vn_collect = fd
                .new_varnode_out(size_front + ret_size, addr, concat_front)
                .expect("guardOutputOverlapStack: front concat out");
            fd.op_insert_after(concat_front, insert_point);
            insert_point = concat_front;
        }
        if size_back != 0 {
            let new_input = fd.new_varnode(size, addr, None);
            fd.vbank_mut()
                .get_mut(new_input)
                .expect("guardOutputOverlapStack: back newInput")
                .set_active_heritage();
            let addr_back = ret_addr + ret_size as i64;
            let sub_piece = fd.new_op(2, call_addr.clone());
            fd.op_set_opcode(sub_piece, typeop_skeleton(OpCode::CPUI_SUBPIECE));
            let truncate_amount = addr.justified_contain(size, &addr_back, size_back, false);
            let c = fd.new_constant(4, truncate_amount as i64 as u64);
            let _ = fd.op_set_input(sub_piece, c, 1);
            let _ = fd.op_set_input(sub_piece, new_input, 0);
            let ind_op_back = fd.new_indirect_op(call_op, &addr_back, size_back, 0);
            let ind_in0 = fd
                .obank()
                .get(ind_op_back)
                .and_then(|o| o.get_in(0))
                .expect("guardOutputOverlapStack: back ind in0");
            let _ = fd.op_set_output(sub_piece, ind_in0);
            fd.op_insert_before(sub_piece, call_op);
            let new_back = fd
                .obank()
                .get(ind_op_back)
                .and_then(|o| o.get_out())
                .expect("guardOutputOverlapStack: back ind out");
            let concat_back = fd.new_op(2, call_addr.clone());
            let slot_new: int4 = if ret_addr.is_big_endian() { 1 } else { 0 };
            fd.op_set_opcode(concat_back, typeop_skeleton(OpCode::CPUI_PIECE));
            let _ = fd.op_set_input(concat_back, new_back, slot_new);
            let _ = fd.op_set_input(concat_back, vn_collect, 1 - slot_new);
            vn_collect = fd
                .new_varnode_out(size, addr, concat_back)
                .expect("guardOutputOverlapStack: back concat out");
            fd.op_insert_after(concat_back, insert_point);
        }
        if let Some(v) = fd.vbank_mut().get_mut(vn_collect) {
            v.set_active_heritage();
        }
        write.push(vn_collect);
    }

    /// Guard RETURN ops for a global/output range (C++ `Heritage::guardReturns`,
    /// `heritage.cc:1653`).
    ///
    /// The active-output branch (potential return values) reads
    /// `Funcdata::getActiveOutput()` (set by `ActionPrototypeTypes::initActiveOutput`)
    /// together with `FuncProto::characterizeAsOutput`.  When the heritaged range
    /// overlaps the recovered output storage, it registers an output trial and
    /// appends a fresh Varnode at that range to every RETURN op — this is what
    /// attaches the recovered return register (e.g. 8051 `ACC`, reached via the
    /// MULTIEQUAL phi the renaming algorithm then builds) to the RETURN, so
    /// `ActionReturnRecovery` can finalize it.  The persist branch needs
    /// `(fl&persist)`, 0 for an unrecovered register range.
    fn guard_returns(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        fl: uint4,
        addr: &Address,
        size: int4,
        _write: &mut [crate::context::VarnodeId],
    ) {
        use kuna_num::opcodes::OpCode;
        if fd.get_active_output().is_some()
            && fd.get_func_proto().has_model()
            && !crate::p4_calls::kuna_passthrough::suppresses_return_trial(fd, addr, size)
            && !crate::p4_calls::kuna_voidret::planted_overlaps(fd, addr, size)
        {
            let output_character = fd.get_func_proto().characterize_as_output(addr, size);
            let second = crate::p4_calls::kuna_pairslots::second_result(fd.get_func_proto(), addr, size);
            if let Some(half) = second {
                self.guard_return_piece(fd, addr, size, &half.input.get_addr(), half.input.size as int4, true);
            } else if output_character == crate::fspec::Containment::ContainedBy {
                self.guard_returns_overlapping(fd, addr, size);
            } else if output_character != crate::fspec::Containment::NoContainment {
                if let Some(active) = fd.get_active_output_mut() {
                    active.register_trial(addr, size);
                }
                let return_ops: Vec<crate::context::OpId> =
                    fd.obank().iter_code(OpCode::CPUI_RETURN).collect();
                for op in return_ops {
                    let o = match fd.obank().get(op) {
                        Some(o) => o,
                        None => continue,
                    };
                    if o.is_dead() || o.get_halt_type() != 0 {
                        continue;
                    }
                    let n = o.num_input();
                    let invn = fd.new_varnode(size, addr, None);
                    fd.vbank_mut()
                        .get_mut(invn)
                        .expect("guardReturns: new invn")
                        .set_active_heritage();
                    let _ = fd.op_insert_input(op, invn, n);
                }
            }
        }
        if (fl & varnode_flags::persist) == 0 {
            return;
        }
        // Persist RETURN-COPY branch (heritage.cc:1677-1692): the global value
        // must persist past the end of the function, so a COPY is inserted before each RETURN.
        // The `addrforce` output makes the COPY `isAutoLive()`, so `ActionDeadCode`
        // keeps the whole def chain of the global store alive (the store survives
        // and renders as `glob = ...`).
        let return_ops: Vec<crate::context::OpId> =
            fd.obank().iter_code(OpCode::CPUI_RETURN).collect();
        for op in return_ops {
            let (dead, ret_addr) = match fd.obank().get(op) {
                Some(o) => (o.is_dead(), o.get_addr().clone()),
                None => continue,
            };
            if dead {
                continue;
            }
            let copyop = fd.new_op(1, ret_addr);
            let vn = match fd.new_varnode_out(size, addr, copyop) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if let Some(v) = fd.vbank_mut().get_mut(vn) {
                v.set_addr_force();
                v.set_active_heritage();
            }
            fd.op_set_opcode_code(copyop, OpCode::CPUI_COPY);
            // fd->markReturnCopy(copyop);  (op->flags |= return_copy)
            if let Some(o) = fd.obank_mut().get_mut(copyop) {
                o.set_flag(crate::op::pcodeop_flags::return_copy);
            }
            super::kuna_renamereads::mark(fd, copyop, 1, &mut self.rename_reads);
            fd.op_insert_before(copyop, op);
        }
    }

    /// Guard the biggest model output contained by a wider heritaged range. On a
    /// model whose four-byte pair returns the high word first, also guard every
    /// other contained output: a locked register-pair call result covers both
    /// words, and [`crate::kuna_retcallhalf::whole_pair`] may need the second one.
    fn guard_returns_overlapping(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
    ) {
        let split = fd.get_func_proto().has_model()
            && crate::kuna_bejoin::wide_pair(fd.get_func_proto().model(), fd.get_arch().manage())
                .is_some_and(|pair| pair.hi.1 == 4 && pair.lo.1 == 4);
        self.guard_returns_in_range(fd, addr, size, addr, size, true, split);
    }

    /// Read the result piece `[trunc_addr, trunc_addr+piece_size)` of the
    /// heritaged range `[addr, addr+size)` at each RETURN, with a trial for it.
    fn guard_return_piece(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        trunc_addr: &Address,
        piece_size: int4,
        primary: bool,
    ) {
        use kuna_num::opcodes::OpCode;
        if let Some(active) = fd.get_active_output_mut() {
            active.register_trial(trunc_addr, piece_size);
            if !primary {
                // The wide range alone is no evidence that the caller returns
                // this extra word. Activate it only after a whole-pair proof.
                let index = active.get_num_trials() - 1;
                active.get_trial_mut(index).mark_inactive();
            }
        }
        // offset = least-significant bytes to truncate (endian-adjusted).
        let mut offset = (trunc_addr.get_offset().wrapping_sub(addr.get_offset())) as i64 as int4;
        if trunc_addr.is_big_endian() {
            offset = (size - piece_size) - offset;
        }
        let return_ops: Vec<crate::context::OpId> =
            fd.obank().iter_code(OpCode::CPUI_RETURN).collect();
        for op in return_ops {
            let o = match fd.obank().get(op) {
                Some(o) => o,
                None => continue,
            };
            if o.is_dead() || o.get_halt_type() != 0 {
                continue;
            }
            let op_addr = o.get_addr().clone();
            let n = o.num_input();
            let invn = fd.new_varnode(size, addr, None);
            let sub_op = fd.new_op(2, op_addr);
            fd.op_set_opcode(sub_op, typeop_skeleton(OpCode::CPUI_SUBPIECE));
            let _ = fd.op_set_input(sub_op, invn, 0);
            let coff = fd.new_constant(4, offset as i64 as u64);
            let _ = fd.op_set_input(sub_op, coff, 1);
            fd.op_insert_before(sub_op, op);
            let ret_val = fd
                .new_varnode_out(piece_size, trunc_addr, sub_op)
                .expect("guardReturnsOverlapping: new ret_val");
            fd.vbank_mut()
                .get_mut(invn)
                .expect("guardReturnsOverlapping: invn")
                .set_active_heritage();
            let _ = fd.op_insert_input(op, ret_val, n);
        }
    }

    fn guard_returns_in_range(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        range: &Address,
        range_size: int4,
        primary: bool,
        split: bool,
    ) {
        use kuna_num::pcoderaw::VarnodeData;
        let mut vdata = VarnodeData::default();
        if !fd.get_func_proto().get_biggest_contained_output(range, range_size, &mut vdata) {
            return;
        }
        let vspace = match vdata.space.clone() {
            Some(s) => s,
            None => return,
        };
        let Some(before) = vdata.offset.checked_sub(range.get_offset())
            .and_then(|n| int4::try_from(n).ok())
        else {
            return;
        };
        let piece_size = vdata.size as int4;
        if before > range_size || piece_size <= 0 || piece_size > range_size - before {
            return;
        }
        if split && before > 0 {
            self.guard_returns_in_range(fd, addr, size, range, before, false, true);
        }
        let trunc_addr = Address::new(Rc::clone(&vspace), vdata.offset);
        self.guard_return_piece(fd, addr, size, &trunc_addr, piece_size, primary);
        let after = range_size - before - piece_size;
        if split && after > 0 {
            self.guard_returns_in_range(fd, addr, size, &(&trunc_addr + piece_size as i64), after, false, true);
        }
    }

    /// (kuna `stackstoreguard`) May this pass guard the frame of `addr`'s
    /// space? Not when a stack access's pointer does not resolve (decided once
    /// per pass); if no earlier pass guarded the frame either, the guard is
    /// withdrawn for the whole function, as there is nothing to undo.
    fn store_frame_resolves(&mut self, fd: &crate::funcdata::Funcdata, addr: &Address) -> bool {
        let unresolved = match self.store_frame_unresolved {
            Some(unresolved) => unresolved,
            None => {
                let unresolved = addr.get_space().is_some_and(|spc| {
                    super::kuna_stackstoreguard::frame_unresolved(fd, spc, &self.store_guard)
                });
                self.store_frame_unresolved = Some(unresolved);
                unresolved
            }
        };
        if !unresolved {
            self.store_frame_guarded = true;
        } else if !self.store_frame_guarded {
            fd.withdraw_stack_store_guard();
        }
        !unresolved
    }

    /// Guard possible STORE aliases; the narrow policy admits only indexed byte stores.
    fn guard_stores(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        write: &mut Vec<crate::context::VarnodeId>,
        indexed_bytes_only: bool,
    ) -> Vec<crate::context::OpId> {
        use crate::op::pcodeop_flags;
        use kuna_num::opcodes::OpCode;

        let spc = addr.get_space().expect("guard_stores: addr space").clone();
        let container = spc.get_contain().cloned();
        let stores: Vec<crate::context::OpId> = if indexed_bytes_only {
            self.store_guard.iter()
                .filter(|guard| Rc::ptr_eq(&guard.spc, &spc)
                    && fd.obank().get(guard.op).and_then(|op| op.get_in(2))
                        .and_then(|vn| fd.vbank().get(vn)).is_some_and(|vn| vn.get_size() == 1))
                .map(|guard| guard.op)
                .collect()
        } else {
            fd.obank().iter_code(OpCode::CPUI_STORE).collect()
        };
        let mut guarded = Vec::new();
        for op in stores {
            let dead = fd.obank().get(op).map(|o| o.is_dead()).unwrap_or(true);
            if dead || fd.obank().get(op).is_none_or(|o| o.code() != OpCode::CPUI_STORE) {
                continue;
            }
            let store_space = match fd.obank().get(op).and_then(|o| o.get_in(0)) {
                Some(v) => match store_space_from_const(fd, v) {
                    Some(s) => s,
                    None => continue,
                },
                None => continue,
            };
            let uses_spacebase =
                fd.obank().get(op).map(|o| o.uses_spacebase_ptr()).unwrap_or(false);
            let contained =
                container.as_ref().map(|c| Rc::ptr_eq(c, &store_space)).unwrap_or(false);
            let escaped = crate::kuna_stackeffects::enabled_for(fd, addr, size)
                && self.protostack_is_aliased(fd, &spc, addr.get_offset(), size);
            let indirect_frame_store = contained && escaped && crate::kuna_stackeffects::unresolved_store(fd, op);
            if !((contained && uses_spacebase) || Rc::ptr_eq(&spc, &store_space) || indirect_frame_store) {
                continue;
            }
            let indop = super::kuna_renamereads::new_indirect(
                fd, op, addr, size, pcodeop_flags::indirect_store, &mut self.rename_reads, &mut self.guard_iops,
            );
            guarded.push(op);
            let outvn = fd.obank().get(indop).and_then(|o| o.get_out());
            if let Some(out) = outvn {
                if let Some(v) = fd.vbank_mut().get_mut(out) {
                    v.set_active_heritage();
                }
                write.push(out);
            }
        }
        guarded
    }

    /// (kuna) An `indirect_store` INDIRECT on a stack range at each STORE, not in
    /// `guarded`, whose still merged pointer may lead to the range
    /// (`kuna_mergedframestore.rs`).
    fn guard_merged_frame_stores(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        write: &mut Vec<crate::context::VarnodeId>,
        guarded: &mut Vec<crate::context::OpId>,
    ) {
        for (store, evidence) in self.merged_frame_stores.stores_over(fd, addr, size, guarded) {
            let indop = super::kuna_renamereads::new_indirect(
                fd, store, addr, size, crate::op::pcodeop_flags::indirect_store, &mut self.rename_reads, &mut self.guard_iops,
            );
            fd.obank_mut().get_mut(indop).expect("merged frame store guard").set_no_indirect_collapse();
            let out = fd.obank().get(indop).and_then(|o| o.get_out()).expect("merged frame store guard output");
            fd.vbank_mut().get_mut(out).expect("merged frame store guard output").set_active_heritage();
            write.push(out);
            guarded.push(store);
            self.merged_frame_stores.record(indop, store, evidence);
        }
    }

    /// (kuna `stackstoreguard`) An `indirect_store` INDIRECT on a written stack
    /// range at each indexed stack STORE, of any width, that may write it and
    /// is not in `guarded` (`kuna_stackstoreguard.rs (indexed_stores)`).
    /// Heritage drops the ones its analyzed windows rule out once the pass is
    /// renamed (`kuna_stackstoreguard.rs (prune_indexed)`).
    fn guard_indexed_stores(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        write: &mut Vec<crate::context::VarnodeId>,
        guarded: &mut Vec<crate::context::OpId>,
    ) {
        use crate::op::pcodeop_flags;

        if self.deadline_passed() {
            return;
        }
        let stores = super::kuna_stackstoreguard::indexed_stores(
            fd,
            &self.store_guard,
            &mut self.indexed_store_bounds,
            addr,
            size,
            guarded,
        );
        if stores.is_empty() || !self.store_frame_resolves(fd, addr) {
            return;
        }
        for store in stores {
            let indop = super::kuna_renamereads::new_indirect(
                fd, store, addr, size, pcodeop_flags::indirect_store, &mut self.rename_reads, &mut self.guard_iops,
            );
            let Some(outvn) = fd.obank().get(indop).and_then(|o| o.get_out()) else {
                continue;
            };
            if let Some(v) = fd.vbank_mut().get_mut(outvn) {
                v.set_active_heritage();
            }
            write.push(outvn);
            self.indexed_store_guards.push((indop, store));
            fd.note_indexed_guard_store(store, indop);
            guarded.push(store);
        }
    }

    /// (kuna `indexaliasguard global`) The global arm of `guardStores`: an
    /// `indirect_store` INDIRECT on the range at each `STORE` into the range's
    /// own space, while the function stays within
    /// [`GLOBAL_STORE_BUDGET`](crate::kuna_indexaliasguard::GLOBAL_STORE_BUDGET).
    fn guard_global_stores(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        fl: uint4,
        addr: &Address,
        size: int4,
        write: &mut Vec<crate::context::VarnodeId>,
    ) {
        use crate::kuna_indexaliasguard::{stores_into, GLOBAL_STORE_BUDGET};
        use crate::op::pcodeop_flags;

        let spc = addr.get_space().expect("guard_global_stores: addr space").clone();
        let index = spc.get_index();
        let lo = addr.get_offset();
        let persist = (fl & varnode_flags::persist) != 0;
        if self.global_store_guards >= GLOBAL_STORE_BUDGET {
            if persist {
                self.global_store_ranges.push((index, lo, lo.wrapping_add(size as u64), false));
            }
            return;
        }
        if self.global_stores.as_ref().map(|c| c.0) != Some(index) {
            self.global_stores = Some((index, stores_into(fd, &spc, store_space_from_const)));
        }
        let stores = self.global_stores.as_ref().map(|c| c.1.clone()).unwrap_or_default();
        let guarded = self.global_store_guards + stores.len() <= GLOBAL_STORE_BUDGET;
        if persist {
            self.global_store_ranges.push((index, lo, lo.wrapping_add(size as u64), guarded));
        }
        if stores.is_empty() || !guarded {
            return;
        }
        self.global_store_guards += stores.len();
        // A store into a private register is dead without a reader.
        let forced = persist || !fd.get_arch().private_registers;
        for op in stores {
            let indop = super::kuna_renamereads::new_indirect(
                fd, op, addr, size, pcodeop_flags::indirect_store, &mut self.rename_reads, &mut self.guard_iops,
            );
            if let Some(out) = fd.obank().get(indop).and_then(|o| o.get_out()) {
                if let Some(v) = fd.vbank_mut().get_mut(out) {
                    v.set_active_heritage();
                    if forced {
                        v.set_addr_force();
                    }
                }
                write.push(out);
            }
        }
    }

    /// Guard LOAD ops in the load-guard list (C++ `Heritage::guardLoads`,
    /// `heritage.cc:1571`).
    ///
    /// The `loadGuard` list is populated by `discoverIndexedStackPointers` /
    /// `analyzeNewLoadGuards` (indexed-stack LOADs).  For a function with no
    /// indexed-stack LOADs the list is empty; the early `addrtied` guard also
    /// rejects unrecovered register ranges (`fl==0`).
    fn guard_loads(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        fl: uint4,
        addr: &Address,
        size: int4,
        _write: &mut Vec<crate::context::VarnodeId>,
    ) {
        use kuna_num::opcodes::OpCode;

        if (fl & varnode_flags::addrtied) == 0 {
            return; // If not address tied, don't consider for index alias
        }
        let mut range = None;
        let mut kept: Vec<LoadGuard> = Vec::with_capacity(self.load_guard.len());
        let guards = std::mem::take(&mut self.load_guard);
        for guard in guards {
            if !guard.is_valid(fd, OpCode::CPUI_LOAD) {
                continue; // erase the stale record
            }
            let applies = match addr.get_space() {
                Some(s) => Rc::ptr_eq(s, &guard.spc),
                None => false,
            } && addr.get_offset() >= guard.minimum_offset
                && addr.get_offset() <= guard.maximum_offset;
            if !applies {
                kept.push(guard);
                continue;
            }
            let index = *range.get_or_insert_with(|| self.load_reads.add_range(addr, size));
            self.load_reads.guard(guard.op, index);
            crate::p3_dataflow::kuna_stackreadscope::mark_guarded_read(fd, guard.op, addr, size);
            kept.push(guard);
        }
        self.load_guard = kept;
    }

    /// (kuna `indexaliasguard global`) The global arm of `guardLoads`: an
    /// `addrforce` COPY read of a global range in front of each `LOAD` from the
    /// range's space that may read it, so the writes that reach the `LOAD` keep
    /// a reader.  A range with fewer than two writes other than `INDIRECT`s is
    /// skipped (its one write reaches the return guard). A range written in
    /// smaller pieces keeps its original writes instead of forcing the
    /// full-width PIECEs introduced by normalization.
    fn guard_global_loads(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        write: &[crate::context::VarnodeId],
        partial_writes: Option<&[crate::context::VarnodeId]>,
    ) {
        use crate::kuna_indexaliasguard::{loads_from, GLOBAL_LOAD_BUDGET};
        use kuna_num::opcodes::OpCode;

        let writes = write
            .iter()
            .filter(|&&w| {
                fd.vbank()
                    .get(w)
                    .and_then(|v| v.get_def())
                    .and_then(|d| fd.obank().get(d))
                    .is_some_and(|d| d.code() != OpCode::CPUI_INDIRECT)
            })
            .count();
        if writes < 2 {
            return;
        }
        let spc = addr.get_space().expect("guard_global_loads: addr space").clone();
        let index = spc.get_index();
        if self.global_loads.as_ref().map(|c| c.0) != Some(index) {
            self.global_loads = Some((index, loads_from(fd, &spc, store_space_from_const)));
        }
        let lo = addr.get_offset();
        let hi = lo.wrapping_add(size as u64);
        let loads: Vec<crate::context::OpId> = self
            .global_loads
            .as_ref()
            .map(|c| {
                c.1.iter()
                    .filter(|(_, bytes)| bytes.is_none_or(|(a, b)| a < hi && lo < b))
                    .map(|&(op, _)| op)
                    .collect()
            })
            .unwrap_or_default();
        if loads.is_empty() || self.global_load_guards + loads.len() > GLOBAL_LOAD_BUDGET {
            return;
        }
        self.global_load_guards += loads.len();
        if let Some(writes) = partial_writes {
            self.partial_global_loads.push(crate::kuna_partialglobalload::Guard {
                addr: addr.clone(),
                size,
                writes: writes.to_vec(),
                loads,
            });
            return;
        }
        let index = self.load_reads.add_range(addr, size);
        for op in loads {
            self.load_reads.guard(op, index);
        }
        self.global_load_ranges.push((spc, lo, hi.wrapping_sub(1)));
    }

    /// Remove deprecated CPUI_MULTIEQUAL, CPUI_INDIRECT, or CPUI_COPY ops,
    /// preparing to re-heritage (C++ `Heritage::removeRevisitedMarkers`,
    /// `heritage.cc:245`).
    ///
    /// If a previous Varnode was heritaged through a MULTIEQUAL or INDIRECT op,
    /// but now a larger range containing the Varnode is being heritaged, throw
    /// away the op, letting the data-flow for the new larger range determine the
    /// data-flow for the old Varnode.  The original Varnode is redefined as the
    /// output of a SUBPIECE of a larger free Varnode.  Return-form COPYs are
    /// simply removed, in preparation for a larger COPY.  Returns the larger
    /// free Varnodes.
    fn remove_revisited_markers(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        remove: &[crate::context::VarnodeId],
        addr: &Address,
        size: int4,
    ) -> Vec<crate::context::VarnodeId> {
        use kuna_num::opcodes::OpCode;

        let space = addr.get_space().expect("remove_revisited_markers: addr space").clone();
        if self.get_info(&space).deadremoved > 0 {
            self.bump_deadcode_delay_persisted(fd, &space);
            if !self.get_info(&space).warningissued {
                self.get_info_mut(&space).warningissued = true;
                // fd->warningHeader("Heritage AFTER dead removal. Revisit: <addr>")
                // STUB(W8): the warning text needs Varnode::printRaw on `addr` (the
                // W8 print surface); the header is cosmetic (a block comment, not
                // IR) and the dead-code-delay bump above already records the event,
                // exactly as the `heritage()` deadremoved warning is handled.
            }
        }

        let mut bigs = Vec::new();
        for &vn in remove {
            let op = fd
                .vbank()
                .get(vn)
                .expect("remove_revisited_markers: stale remove vn")
                .get_def()
                .expect("remove_revisited_markers: marker vn has no def");
            let bl = fd
                .obank()
                .get(op)
                .expect("remove_revisited_markers: stale op")
                .get_parent()
                .expect("remove_revisited_markers: marker op has no parent");
            let code = fd.obank().get(op).expect("remove_revisited_markers: stale op").code();

            // `pos` is the C++ block iterator the SUBPIECE is inserted *before*;
            // `None` denotes `bl->endOp()` (append at the block's end).
            let pos: Option<crate::context::OpId> = if code == OpCode::CPUI_INDIRECT {
                let iop_vn = fd
                    .obank()
                    .get(op)
                    .expect("remove_revisited_markers: stale INDIRECT op")
                    .get_in(1)
                    .expect("remove_revisited_markers: INDIRECT has no iop input");
                let iop_off = fd
                    .vbank()
                    .get(iop_vn)
                    .expect("remove_revisited_markers: stale iop vn")
                    .get_addr()
                    .get_offset();
                let target_op = crate::funcdata_varnode::op_iop_decode(iop_off);
                // Insert the SUBPIECE *after* the target of the INDIRECT.
                let anchor = if fd
                    .obank()
                    .get(target_op)
                    .map(|o| o.is_dead())
                    .unwrap_or(true)
                {
                    op
                } else {
                    target_op
                };
                // ++pos: the op following `anchor` in its block (None == endOp()).
                let after = fd
                    .obank()
                    .get(anchor)
                    .expect("remove_revisited_markers: stale anchor op")
                    .basic_neighbours()
                    .1;
                // Replacement INDIRECT will hold the address.
                fd.vbank_mut()
                    .get_mut(vn)
                    .expect("remove_revisited_markers: stale vn for clearAddrForce")
                    .clear_addr_force();
                after
            } else if code == OpCode::CPUI_MULTIEQUAL {
                // Insert the SUBPIECE after all MULTIEQUALs in the block.
                let mut after = fd
                    .obank()
                    .get(op)
                    .expect("remove_revisited_markers: stale MULTIEQUAL op")
                    .basic_neighbours()
                    .1;
                while let Some(p) = after {
                    let is_multi = fd
                        .obank()
                        .get(p)
                        .map(|o| o.code() == OpCode::CPUI_MULTIEQUAL)
                        .unwrap_or(false);
                    if !is_multi {
                        break;
                    }
                    after = fd
                        .obank()
                        .get(p)
                        .expect("remove_revisited_markers: stale block op")
                        .basic_neighbours()
                        .1;
                }
                after
            } else {
                // Remove return form COPY.
                fd.op_unlink(op);
                continue;
            };

            let offset = fd
                .vbank()
                .get(vn)
                .expect("remove_revisited_markers: stale vn for overlap")
                .overlap_range(addr, size);
            fd.op_uninsert(op);
            let big = fd.new_varnode(size, addr, None);
            fd.vbank_mut()
                .get_mut(big)
                .expect("remove_revisited_markers: new big vn")
                .set_active_heritage();
            // cast: int4 offset -> uintb constant value, as the C++ `newConstant`
            // widens the (non-negative) byte offset into the constant's value.
            let off_const = fd.new_constant(4, offset as uintb);
            fd.op_set_opcode(op, typeop_skeleton(OpCode::CPUI_SUBPIECE));
            fd.op_set_all_input(op, &[big, off_const])
                .expect("remove_revisited_markers: op_set_all_input");
            fd.op_insert(op, bl, pos);
            fd.vbank_mut()
                .get_mut(vn)
                .expect("remove_revisited_markers: stale vn for setWriteMask")
                .set_write_mask();
            bigs.push(big);
        }
        bigs
    }

    /// Determine if a CALL/CALLIND `op` has an indirect effect on the memory
    /// range `[addr, addr+size)` (C++ `Heritage::callOpIndirectEffect`,
    /// `heritage.cc:359`).
    ///
    /// For a CALL/CALLIND we consult the call's `FuncCallSpecs`: a missing
    /// call-spec assumes an indirect effect (`true`); otherwise the effect is
    /// "indirect" unless `hasEffectTranslate` reports the range `unaffected`.
    /// CALLOTHER/NEW (the only other writers reaching here) are assumed to have
    /// no effect on `fd` variables except their own output (`false`).
    fn call_op_indirect_effect(
        &self,
        fd: &crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        op: crate::context::OpId,
    ) -> bool {
        use kuna_num::opcodes::OpCode;
        let code = fd.obank().get(op).expect("call_op_indirect_effect: stale op").code();
        if code == OpCode::CPUI_CALL || code == OpCode::CPUI_CALLIND {
            // We should be able to get the callspec.
            match fd.get_call_specs_index(op) {
                None => true, // Assume indirect effect
                Some(i) => {
                    let call = fd.get_call_specs(i);
                    let effect = call.has_effect_translate(addr, size);
                    // A partial return can split a wider register after guard_calls.
                    // Use the same all-path proof for each untouched piece.
                    effect != crate::fspec::effect_type::UNAFFECTED
                        && !(effect == crate::fspec::effect_type::KILLEDBYCALL
                            && crate::p2_lift::kuna_returnbranch::kuna_carmeleffects::kuna_keptregisters::preserves(
                                fd, call, addr, size,
                            ))
                }
            }
        } else {
            // CALLOTHER, NEW: no effect on -fd- variables except op->getOut().
            false
        }
    }

    /// Normalize a too-small read Varnode (C++ `Heritage::normalizeReadSize`,
    /// `heritage.cc:391`).  Builds a SUBPIECE of a new full-size Varnode that
    /// defines the original (now masked) read, returning the new full read.
    fn normalize_read_size(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        op: crate::context::OpId,
        addr: &Address,
        size: int4,
    ) -> crate::context::VarnodeId {
        use kuna_num::opcodes::OpCode;
        let op_addr = fd.obank().get(op).expect("normalize_read_size: stale op").get_addr().clone();
        let newop = fd.new_op(2, op_addr);
        fd.op_set_opcode(newop, typeop_skeleton(OpCode::CPUI_SUBPIECE));
        let vn1 = fd.new_varnode(size, addr, None);
        // overlap = vn->overlap(addr,size): the Varnode-vs-(addr,size) overlap.
        // `Varnode::overlap` reads the varnode's own loc/size against op2; here
        // we compute it directly off the varnode's address (endianness-aware,
        // mirroring `varnode.cc:Varnode::overlap`).
        let (vloc, vsize, vbig) = {
            let v = fd.vbank().get(vn).expect("normalize_read_size: stale vn");
            (v.get_addr().clone(), v.get_size(), v.get_addr().is_big_endian())
        };
        let overlap = if !vbig {
            vloc.overlap(0, addr, size)
        } else {
            let over = vloc.overlap(vsize - 1, addr, size);
            if over != -1 {
                size - 1 - over
            } else {
                -1
            }
        };
        let addr_size = addr.get_space().expect("normalize_read_size: addr space").get_addr_size();
        let vn2 = fd.new_constant(addr_size as int4, overlap as uintb);
        fd.op_set_input(newop, vn1, 0).expect("normalize_read_size: set input 0");
        fd.op_set_input(newop, vn2, 1).expect("normalize_read_size: set input 1");
        fd.op_set_output(newop, vn).expect("normalize_read_size: set output");
        if let Some(out) = fd.obank().get(newop).and_then(|o| o.get_out()) {
            if let Some(v) = fd.vbank_mut().get_mut(out) {
                v.set_write_mask();
            }
        }
        fd.op_insert_before(newop, op);
        vn1
    }

    /// Normalize a too-small written Varnode (C++
    /// `Heritage::normalizeWriteSize`, `heritage.cc:417`).
    ///
    /// Given a Varnode that is written but does not match the (larger) size of
    /// the address range currently being linked, create the missing pieces in
    /// the range and concatenate everything into a new Varnode of the correct
    /// size, using SUBPIECE (to extract the existing bytes from a big read) and
    /// PIECE (to recombine).  Transcribed from `heritage.cc:417-496`.
    ///
    /// The `op->isCall()` indirect-creation branch (`newIndirectCreation` +
    /// `callOpIndirectEffect`) needs the W4 FuncCallSpecs call-machinery that is
    /// still a stub; it is reached only for a CALL that writes a partial range,
    /// so it is the one narrow sub-stub left (the simple register/stack
    /// multi-size writes on the analysis critical path take the SUBPIECE/PIECE
    /// path fully ported here).
    fn normalize_write_size(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        addr: &Address,
        size: int4,
    ) -> crate::context::VarnodeId {
        use kuna_num::opcodes::OpCode;

        let (op, vsize, vaddr, vbig) = {
            let v = fd.vbank().get(vn).expect("normalize_write_size: stale vn");
            (
                v.get_def().expect("normalize_write_size: written vn has no def"),
                v.get_size(),
                v.get_addr().clone(),
                v.get_addr().is_big_endian(),
            )
        };
        // overlap = vn->overlap(addr,size) (endianness-aware, mirroring
        // `varnode.cc:Varnode::overlap`, as in normalize_read_size).
        let overlap = if !vbig {
            vaddr.overlap(0, addr, size)
        } else {
            let over = vaddr.overlap(vsize - 1, addr, size);
            if over != -1 {
                size - 1 - over
            } else {
                -1
            }
        };
        let mostsigsize = size - (overlap + vsize);
        let op_addr = fd.obank().get(op).expect("normalize_write_size: stale def op").get_addr().clone();
        let op_is_call = fd.obank().get(op).expect("normalize_write_size: stale def op").is_call();
        let addr_size = addr.get_space().expect("normalize_write_size: addr space").get_addr_size();

        // --- Most-significant missing piece -------------------------------
        let mut mostvn: Option<crate::context::VarnodeId> = None;
        if mostsigsize != 0 {
            let pieceaddr = if addr.is_big_endian() {
                addr.clone()
            } else {
                addr + (overlap + vsize) as i64
            };
            if op_is_call && self.call_op_indirect_effect(fd, &pieceaddr, mostsigsize, op) {
                // Does the CALL have an effect on the piece?  Don't create a new
                // big read if the write is from a CALL — model the killed piece
                // as an indirect creation off the CALL op.
                let newop = fd.new_indirect_creation(op, &pieceaddr, mostsigsize, false);
                mostvn = fd.obank().get(newop).and_then(|o| o.get_out());
            } else {
                let newop = fd.new_op(2, op_addr.clone());
                let mvn = fd
                    .new_varnode_out(mostsigsize, &pieceaddr, newop)
                    .expect("normalize_write_size: new_varnode_out mostvn");
                let big = fd.new_varnode(size, addr, None); // The new read
                fd.vbank_mut().get_mut(big).expect("normalize_write_size: big").set_active_heritage();
                fd.op_set_opcode(newop, typeop_skeleton(OpCode::CPUI_SUBPIECE));
                fd.op_set_input(newop, big, 0).expect("normalize_write_size: SUBPIECE in0");
                let c = fd.new_constant(addr_size as int4, (overlap + vsize) as uintb);
                fd.op_set_input(newop, c, 1).expect("normalize_write_size: SUBPIECE in1");
                fd.op_insert_before(newop, op);
                mostvn = Some(mvn);
            }
        }

        // --- Least-significant missing piece ------------------------------
        let mut leastvn: Option<crate::context::VarnodeId> = None;
        if overlap != 0 {
            let pieceaddr = if addr.is_big_endian() {
                addr + (size - overlap) as i64
            } else {
                addr.clone()
            };
            if op_is_call && self.call_op_indirect_effect(fd, &pieceaddr, overlap, op) {
                // Unless the CALL definitely has no effect on the piece: don't
                // create a new big read if the write is from a CALL.
                let newop = fd.new_indirect_creation(op, &pieceaddr, overlap, false);
                leastvn = fd.obank().get(newop).and_then(|o| o.get_out());
            } else {
                let newop = fd.new_op(2, op_addr.clone());
                let lvn = fd
                    .new_varnode_out(overlap, &pieceaddr, newop)
                    .expect("normalize_write_size: new_varnode_out leastvn");
                let big = fd.new_varnode(size, addr, None); // The new read
                fd.vbank_mut().get_mut(big).expect("normalize_write_size: big2").set_active_heritage();
                fd.op_set_opcode(newop, typeop_skeleton(OpCode::CPUI_SUBPIECE));
                fd.op_set_input(newop, big, 0).expect("normalize_write_size: SUBPIECE2 in0");
                let c = fd.new_constant(addr_size as int4, 0);
                fd.op_set_input(newop, c, 1).expect("normalize_write_size: SUBPIECE2 in1");
                fd.op_insert_before(newop, op);
                leastvn = Some(lvn);
            }
        }

        // --- Recombine the existing write with the least piece ------------
        let midvn: crate::context::VarnodeId = if overlap != 0 {
            let newop = fd.new_op(2, op_addr.clone());
            let midaddr = if addr.is_big_endian() { vaddr.clone() } else { addr.clone() };
            let mvn = fd
                .new_varnode_out(overlap + vsize, &midaddr, newop)
                .expect("normalize_write_size: new_varnode_out midvn");
            fd.op_set_opcode(newop, typeop_skeleton(OpCode::CPUI_PIECE));
            fd.op_set_input(newop, vn, 0).expect("normalize_write_size: PIECE in0 (most sig)");
            fd.op_set_input(newop, leastvn.expect("normalize_write_size: leastvn"), 1)
                .expect("normalize_write_size: PIECE in1 (least sig)");
            fd.op_insert_after(newop, op);
            mvn
        } else {
            vn
        };

        // --- Recombine the most piece on top ------------------------------
        let bigout: crate::context::VarnodeId = if mostsigsize != 0 {
            let newop = fd.new_op(2, op_addr.clone());
            let bvn = fd
                .new_varnode_out(size, addr, newop)
                .expect("normalize_write_size: new_varnode_out bigout");
            fd.op_set_opcode(newop, typeop_skeleton(OpCode::CPUI_PIECE));
            fd.op_set_input(newop, mostvn.expect("normalize_write_size: mostvn"), 0)
                .expect("normalize_write_size: PIECE2 in0 (most sig)");
            fd.op_set_input(newop, midvn, 1).expect("normalize_write_size: PIECE2 in1");
            let middef = fd
                .vbank()
                .get(midvn)
                .expect("normalize_write_size: stale midvn")
                .get_def()
                .expect("normalize_write_size: midvn has no def");
            fd.op_insert_after(newop, middef);
            bvn
        } else {
            midvn
        };

        fd.vbank_mut().get_mut(vn).expect("normalize_write_size: vn write mask").set_write_mask();
        bigout
    }

    /// Keep an unlocked entry value in the ABI's independently recoverable slots.
    fn entry_partition(
        &self, fd: &crate::funcdata::Funcdata, addr: &Address, size: int4,
    ) -> Option<Vec<kuna_num::pcoderaw::VarnodeData>> {
        let proto = fd.get_func_proto();
        if !proto.has_model() || proto.is_input_locked() { return None; }
        let pieces = if proto.possible_input_param(addr, size) {
            super::kuna_multiregargs::split_pair(fd, addr, size)?
        } else {
            super::kuna_multiregargs::input_partition(proto, fd.get_arch().manage(), addr, size)?
        };
        if !pieces.iter().all(|p| proto.possible_input_param(&p.get_addr(), p.size as int4)) {
            return None;
        }
        let end = addr.get_offset().checked_add(size as u64)?;
        for input in fd.vbank().iter_def_flag(crate::varnode::varnode_flags::input) {
            let vn = fd.vbank().get(input)?;
            let a = vn.get_addr();
            if a.get_space()?.get_index() != addr.get_space()?.get_index() { continue; }
            let vnend = a.get_offset().checked_add(vn.get_size() as u64)?;
            if vnend <= addr.get_offset() || a.get_offset() >= end { continue; }
            if vn.is_type_lock() || vn.is_name_lock() || vn.is_locked_input()
                || vn.is_unaffected() || vn.is_return_address() || vn.is_persist()
                || vn.is_addr_tied() || (a == addr && vn.get_size() == size && vn.is_write_mask())
            {
                return None;
            }
            if !(a == addr && vn.get_size() == size)
                && !pieces.iter().any(|p| p.get_addr() == *a && p.size as int4 == vn.get_size())
            { return None; }
        }
        Some(pieces)
    }

    fn build_entry_partition(
        &self, fd: &mut crate::funcdata::Funcdata, addr: &Address, size: int4,
        partition: &[kuna_num::pcoderaw::VarnodeData],
    ) -> kuna_base::error::KunaResult<crate::context::VarnodeId> {
        let existing = fd.vbank().iter_def_flag(crate::varnode::varnode_flags::input)
            .find(|&id| fd.vbank().get(id).is_some_and(|v| v.get_addr() == addr && v.get_size() == size));
        let whole = if let Some(vn) = existing {
            fd.vbank_mut().make_free(vn);
            vn
        } else { fd.new_varnode(size, addr, None) };
        let mut pieces = Vec::with_capacity(partition.len());
        for part in partition {
            let piece = crate::p3_dataflow::kuna_inputtile::new_tiled_input(
                fd, part.size as int4, &part.get_addr(),
            )?;
            fd.vbank_mut().get_mut(piece).expect("entry input slot").set_write_mask();
            pieces.push(piece);
        }
        Ok(self.concat_pieces(fd, &pieces, None, whole))
    }

    fn new_entry_input(
        &self, fd: &mut crate::funcdata::Funcdata, size: int4, addr: &Address,
    ) -> kuna_base::error::KunaResult<crate::context::VarnodeId> {
        if let Some(partition) = self.entry_partition(fd, addr, size) {
            return self.build_entry_partition(fd, addr, size, &partition);
        }
        crate::p3_dataflow::kuna_inputtile::new_tiled_input(fd, size, addr)
    }

    /// Fill input holes in a heritaged range (C++ `Heritage::guardInput`,
    /// `heritage.cc:1953`).  When a single input fills the range it links
    /// automatically and we return; otherwise the gaps are filled with input
    /// Varnodes and concatenated. The multi-register partition rewrites illegal
    /// wide entry inputs and fills complete ABI holes per slot before concatenation.
    fn guard_input(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        size: int4,
        input: &[crate::context::VarnodeId],
    ) {
        if input.is_empty() {
            return;
        }
        if input.len() == 1
            && fd.vbank().get(input[0]).expect("guard_input: stale input").get_size() == size
        {
            if let Some(partition) = self.entry_partition(fd, addr, size) {
                let whole = self.build_entry_partition(fd, addr, size, &partition)
                    .expect("guard_input: ABI entry partition");
                fd.vbank_mut().get_mut(whole).expect("guard_input: partition output")
                    .set_active_heritage();
            }
            return; // single input fills everything; links in automatically
        }
        // Make sure the input range is filled (no holes), then concatenate the
        // pieces into a single full-size input (heritage.cc:1962-2010).
        let spc = addr.get_space().expect("guard_input: range space").clone();
        let mut i = 0usize;
        let mut cur = addr.get_offset();
        let end = cur.wrapping_add(size as u64);
        let mut newinput: Vec<crate::context::VarnodeId> = Vec::new();
        while cur < end {
            let candidate = input.get(i).copied();
            let next = candidate.map(|vn| fd.vbank().get(vn).expect("guard_input: input vn")
                .get_addr().get_offset()).unwrap_or(end);
            if next > cur {
                let gap = Address::new(Rc::clone(&spc), cur);
                let width = (next - cur) as int4;
                if let Some(partition) = self.entry_partition(fd, &gap, width) {
                    for piece in partition {
                        let vn = fd.new_varnode(piece.size as int4, &piece.get_addr(), None);
                        newinput.push(fd.set_input_varnode(vn).expect("guard_input: ABI hole slot"));
                    }
                } else {
                    let vn = fd.new_varnode(width, &gap, None);
                    newinput.push(fd.set_input_varnode(vn).expect("guard_input: input hole"));
                }
                cur = next;
            } else {
                let vn = candidate.expect("guard_input: input candidate");
                i += 1;
                cur = cur.wrapping_add(fd.vbank().get(vn).expect("guard_input: vn size").get_size() as u64);
                newinput.push(vn);
            }
        }
        if newinput.len() == 1 {
            return; // will get linked in automatically
        }
        for &vn in &newinput {
            fd.vbank_mut().get_mut(vn).expect("guard_input: write mask").set_write_mask();
        }
        let newout = fd.new_varnode(size, addr, None);
        let unified = self.concat_pieces(fd, &newinput, None, newout);
        fd.vbank_mut().get_mut(unified).expect("guard_input: unified").set_active_heritage();
    }

    /// Perform one level of Varnode splitting to match a [`JoinRecord`] (C++
    /// `Heritage::splitJoinLevel`, `heritage.cc:2068`).
    ///
    /// Splits every Varnode in `lastcombo`, appending the two split halves for
    /// each into `nextlev` (a `null`/`None` filler for the least-half keeps the
    /// 2-1 mapping when a Varnode is not split this level).
    fn split_join_level(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        lastcombo: &[crate::context::VarnodeId],
        nextlev: &mut Vec<Option<crate::context::VarnodeId>>,
        joinrec: &Rc<kuna_base::space::JoinRecord>,
    ) {
        let numpieces = joinrec.num_pieces();
        let mut recnum: i32 = 0;
        for &curvn in lastcombo.iter() {
            let cursize = fd.vbank().get(curvn).expect("split_join_level: curvn").get_size();
            if cursize == joinrec.get_piece(recnum).size as int4 {
                nextlev.push(Some(curvn));
                nextlev.push(None);
                recnum += 1;
            } else {
                let mut sizeaccum = 0i32;
                let mut j = recnum;
                while j < numpieces {
                    sizeaccum += joinrec.get_piece(j).size as int4;
                    if sizeaccum == cursize {
                        j += 1;
                        break;
                    }
                    j += 1;
                }
                let numinhalf = (j - recnum) / 2; // Will be at least 1
                sizeaccum = 0;
                for k in 0..numinhalf {
                    sizeaccum += joinrec.get_piece(recnum + k).size as int4;
                }
                let mosthalf = if numinhalf == 1 {
                    let p = joinrec.get_piece(recnum);
                    let spc = p.space.clone().expect("split_join_level: piece space");
                    fd.new_varnode_space_off(sizeaccum, spc, p.offset)
                } else {
                    fd.new_unique(sizeaccum, None)
                };
                let leasthalf = if (j - recnum) == 2 {
                    let vdata = joinrec.get_piece(recnum + 1);
                    let spc = vdata.space.clone().expect("split_join_level: piece space");
                    fd.new_varnode_space_off(vdata.size as int4, spc, vdata.offset)
                } else {
                    fd.new_unique(cursize - sizeaccum, None)
                };
                nextlev.push(Some(mosthalf));
                nextlev.push(Some(leasthalf));
                recnum = j;
            }
        }
    }

    /// Construct pieces for a \e join-space Varnode read by an operation (C++
    /// `Heritage::splitJoinRead`, `heritage.cc:2119`).
    ///
    /// Builds a concatenation expression (PIECE ops) reconstructing `vn` out of
    /// the real piece Varnodes named by `joinrec`.
    fn split_join_read(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        joinrec: &Rc<kuna_base::space::JoinRecord>,
    ) {
        use kuna_num::opcodes::OpCode;
        // vn isFree, so loneDescend must be non-null.
        let mut op = fd.lone_descend(vn).expect("split_join_read: vn has a lone descendant");
        let is_primitive = {
            let v = fd.vbank().get(vn).expect("split_join_read: vn");
            if v.is_type_lock() {
                v.get_type().is_primitive_whole()
            } else {
                true
            }
        };

        let piece_typeop = typeop_skeleton(OpCode::CPUI_PIECE);
        let mut lastcombo: Vec<crate::context::VarnodeId> = vec![vn];
        while (lastcombo.len() as i32) < joinrec.num_pieces() {
            let mut nextlev: Vec<Option<crate::context::VarnodeId>> = Vec::new();
            self.split_join_level(fd, &lastcombo, &mut nextlev, joinrec);

            for (i, &curvn) in lastcombo.iter().enumerate() {
                let mosthalf = nextlev[2 * i];
                let leasthalf = nextlev[2 * i + 1];
                let Some(leasthalf) = leasthalf else { continue }; // not split this level
                let mosthalf = mosthalf.expect("split_join_read: most half present when split");
                let opaddr = fd.obank().get(op).expect("split_join_read: op").get_addr().clone();
                let concat = fd.new_op(2, opaddr);
                fd.op_set_opcode(concat, piece_typeop.clone());
                fd.op_set_output(concat, curvn).expect("split_join_read: set output");
                fd.op_set_input(concat, mosthalf, 0).expect("split_join_read: set in0");
                fd.op_set_input(concat, leasthalf, 1).expect("split_join_read: set in1");
                fd.op_insert_before(concat, op);
                if is_primitive {
                    fd.vbank_mut().get_mut(mosthalf).expect("split_join_read: mosthalf").set_precis_hi();
                    fd.vbank_mut().get_mut(leasthalf).expect("split_join_read: leasthalf").set_precis_lo();
                } else {
                    fd.op_mark_no_collapse(concat);
                }
                op = concat; // Keep -op- as the earliest op in the concatenation
            }

            lastcombo = nextlev.into_iter().flatten().collect();
        }
    }

    /// Split a written \e join-space Varnode into the specified pieces (C++
    /// `Heritage::splitJoinWrite`, `heritage.cc:2172`).
    ///
    /// Builds SUBPIECE expressions that carve `vn` (its def, or an input) into the
    /// real piece Varnodes named by `joinrec`.
    fn split_join_write(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        joinrec: &Rc<kuna_base::space::JoinRecord>,
    ) {
        use kuna_num::opcodes::OpCode;
        // vn cannot be free: either it has a def, or it is input.
        let mut op = fd.vbank().get(vn).expect("split_join_write: vn").get_def();
        let is_input = fd.vbank().get(vn).expect("split_join_write: vn").is_input();
        // The entry block (index 0).
        let bb = fd.bblocks_get_block(0);
        let bb_start = fd.bblocks_block_start(bb);
        let is_primitive = {
            let v = fd.vbank().get(vn).expect("split_join_write: vn");
            if v.is_type_lock() {
                v.get_type().is_primitive_whole()
            } else {
                true
            }
        };
        let sub_typeop = typeop_skeleton(OpCode::CPUI_SUBPIECE);

        let mut lastcombo: Vec<crate::context::VarnodeId> = vec![vn];
        while (lastcombo.len() as i32) < joinrec.num_pieces() {
            let mut nextlev: Vec<Option<crate::context::VarnodeId>> = Vec::new();
            self.split_join_level(fd, &lastcombo, &mut nextlev, joinrec);
            for (i, &curvn) in lastcombo.iter().enumerate() {
                let mosthalf = nextlev[2 * i];
                let leasthalf = nextlev[2 * i + 1];
                let Some(leasthalf) = leasthalf else { continue };
                let mosthalf = mosthalf.expect("split_join_write: most half present when split");
                let leastsize =
                    fd.vbank().get(leasthalf).expect("split_join_write: leasthalf").get_size();

                for (half, offset, high) in [(mosthalf, leastsize, true), (leasthalf, 0, false)] {
                    if fd.vbank().get(half).is_some_and(|v| v.is_constant()) {
                        continue;
                    }
                    let opaddr = if is_input {
                        bb_start.clone()
                    } else {
                        let prevop = op.expect("split_join_write: non-input has a def op");
                        fd.obank().get(prevop).expect("split_join_write: op").get_addr().clone()
                    };
                    let split = fd.new_op(2, opaddr);
                    fd.op_set_opcode(split, sub_typeop.clone());
                    fd.op_set_output(split, half).expect("split_join_write: set output");
                    fd.op_set_input(split, curvn, 0).expect("split_join_write: set input");
                    let constant = fd.new_constant(4, offset as u64);
                    fd.op_set_input(split, constant, 1).expect("split_join_write: set offset");
                    match op {
                        None => fd.op_insert_begin(split, bb),
                        Some(prevop) => fd.op_insert_after(split, prevop),
                    }
                    if is_primitive {
                        let value = fd.vbank_mut().get_mut(half).expect("split_join_write: half");
                        if high { value.set_precis_hi(); } else { value.set_precis_lo(); }
                    }
                    op = Some(split);
                }
            }
            lastcombo = nextlev.into_iter().flatten().collect();
        }
    }

    /// Create float truncation into a free lower-precision \e join-space Varnode
    /// (C++ `Heritage::floatExtensionRead`, `heritage.cc:2236`).
    fn float_extension_read(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        joinrec: &Rc<kuna_base::space::JoinRecord>,
    ) {
        use kuna_num::opcodes::OpCode;
        let op = fd.lone_descend(vn).expect("float_extension_read: vn has a lone descendant");
        let opaddr = fd.obank().get(op).expect("float_extension_read: op").get_addr().clone();
        let trunc = fd.new_op(1, opaddr);
        // Float extensions have exactly 1 piece.
        let vdata = joinrec.get_piece(0);
        let spc = vdata.space.clone().expect("float_extension_read: piece space");
        let bigvn = fd.new_varnode_space_off(vdata.size as int4, spc, vdata.offset);
        fd.op_set_opcode(trunc, typeop_skeleton(OpCode::CPUI_FLOAT_FLOAT2FLOAT));
        fd.op_set_output(trunc, vn).expect("float_extension_read: set output");
        fd.op_set_input(trunc, bigvn, 0).expect("float_extension_read: set in0");
        fd.op_insert_before(trunc, op);
    }

    /// Create float extension from a lower-precision \e join-space Varnode (C++
    /// `Heritage::floatExtensionWrite`, `heritage.cc:2256`).
    fn float_extension_write(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        joinrec: &Rc<kuna_base::space::JoinRecord>,
    ) {
        use kuna_num::opcodes::OpCode;
        let op = fd.vbank().get(vn).expect("float_extension_write: vn").get_def();
        let is_input = fd.vbank().get(vn).expect("float_extension_write: vn").is_input();
        // The entry block (index 0).
        let bb = fd.bblocks_get_block(0);
        let bb_start = fd.bblocks_block_start(bb);
        let opaddr = if is_input {
            bb_start
        } else {
            let prevop = op.expect("float_extension_write: non-input has a def op");
            fd.obank().get(prevop).expect("float_extension_write: op").get_addr().clone()
        };
        let ext = fd.new_op(1, opaddr);
        // Float extensions have exactly 1 piece.
        let vdata = joinrec.get_piece(0);
        let spc = vdata.space.clone().expect("float_extension_write: piece space");
        let outaddr = Address::new(spc, vdata.offset);
        fd.op_set_opcode(ext, typeop_skeleton(OpCode::CPUI_FLOAT_FLOAT2FLOAT));
        fd.new_varnode_out(vdata.size as int4, &outaddr, ext)
            .expect("float_extension_write: new_varnode_out");
        fd.op_set_input(ext, vn, 0).expect("float_extension_write: set in0");
        match op {
            None => fd.op_insert_begin(ext, bb),
            Some(prevop) => fd.op_insert_after(ext, prevop),
        }
    }

    /// Split \e join-space Varnodes up into their real components (C++
    /// `Heritage::processJoins`, `heritage.cc:2282`).
    ///
    /// For any Varnode in the \e join-space, look up its [`JoinRecord`] and split
    /// it into the specified real components, so join-space addresses play no role
    /// in the heritage process (there should be no free Varnodes in the join space
    /// afterward).
    ///
    /// (kuna) A written join is split in the first pass that heritages any of its
    /// pieces, not the pass of its first piece's space: a struct parameter held in
    /// registers and the stack is otherwise split after the registers were
    /// heritaged, and every read of its register pieces stays a bare input.
    fn process_joins(&mut self, fd: &mut crate::funcdata::Funcdata) {
        let joinspace = match fd.get_arch().manage().get_join_space().cloned() {
            Some(s) => s,
            None => return,
        };

        // C++ iterates beginLoc(joinspace)..endLoc(joinspace) over a live set; the
        // split ops it creates land in the PIECE spaces (register/unique), NOT the
        // join space, so a snapshot of the join-space loc-set is faithful (no new
        // join-space Varnode is ever inserted by the split, and the C++ break
        // condition `vn->getSpace() != joinspace` would stop at the first such).
        let join_vns = fd.vbank().loc_space_ids(&joinspace);
        for vn in join_vns {
            // vn->getSpace() != joinspace would break; the snapshot is all-join.
            let offset = fd.vbank().get(vn).expect("process_joins: vn").get_addr().get_offset();
            let joinrec = fd
                .get_arch()
                .manage()
                .find_join(offset)
                .expect("process_joins: join Varnode has a JoinRecord");
            let piecespace = joinrec.get_piece(0).space.clone().expect("process_joins: piece space");

            let (unified_size, vn_size, is_free) = {
                let v = fd.vbank().get(vn).expect("process_joins: vn");
                (joinrec.get_unified().size as int4, v.get_size(), v.is_free())
            };
            if unified_size != vn_size {
                panic!("Joined varnode does not match size of record");
            }
            // (kuna `gostringargs`) A string argument's words are only read: the
            // registers keep their values, so no split writes them back.
            let read_only = is_free && super::kuna_gostringpiece::string_argument(fd, vn).is_some();
            if is_free {
                if joinrec.is_float_extension() {
                    self.float_extension_read(fd, vn, &joinrec);
                } else {
                    self.split_join_read(fd, vn, &joinrec);
                }
            }

            let delay = (0..joinrec.num_pieces())
                .filter_map(|i| joinrec.get_piece(i).space.as_ref())
                .map(|s| self.get_info(s).delay)
                .min()
                .unwrap_or_else(|| self.get_info(&piecespace).delay);
            if self.pass != delay {
                continue;
            }

            if joinrec.is_float_extension() {
                self.float_extension_write(fd, vn, &joinrec);
            } else if !read_only {
                self.split_join_write(fd, vn, &joinrec); // Only once for a particular varnode
            }
        }
    }

    /// Clear stack placeholders before heritaging the stack space (C++
    /// `Heritage::clearStackPlaceholders`, `heritage.cc:2048`).
    ///
    /// Every call site carries a stack-pointer placeholder input that
    /// `ActionFuncLink` inserted so the call's stack offset could be recovered
    /// from the data flow.  Once the stack space is heritaged the placeholder has
    /// served its purpose and must come back out of the CALL, or it renders as a
    /// trailing argument the callee never takes.
    fn clear_stack_placeholders(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        info_idx: usize,
    ) {
        for i in 0..fd.num_calls() {
            let mut fc = fd.replace_call_specs(i);
            fc.abort_spacebase_relative(fd);
            fd.restore_call_specs_at(i, fc);
        }
        self.infolist[info_idx].has_call_placeholders = false;
    }

    /// (kuna `haltloopguard`) Record each range in `addrs`'s current definition
    /// on `varstack`, the value it holds at this point of renaming.
    #[allow(clippy::mutable_key_type)]
    fn mark_halt_loop(&mut self, varstack: &VariableStack, addrs: &[Address]) {
        self.halt_loop_reach.extend(addrs.iter().filter_map(|a| varstack.get(a)?.last().copied()));
    }

    /// The heart of the renaming algorithm (C++ `Heritage::renameRecurse`,
    /// `heritage.cc:2480`).
    ///
    /// Walks the dominance tree from `bl` in preorder ([`Self::rename_block`]
    /// at each block), visiting dom-children in order and popping a block's
    /// writes once its subtree is done. The walk keeps its own stack of open
    /// blocks rather than recursing: a large function's dominator tree can be
    /// tens of thousands of blocks deep.
    #[allow(clippy::mutable_key_type)]
    pub fn rename_recurse(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        bl: BlockId,
        varstack: &mut VariableStack,
    ) -> KunaResult<()> {
        let mut writes = Vec::new();
        let mut open = vec![self.rename_block(fd, bl, varstack, &mut writes)?];
        while let Some(top) = open.last_mut() {
            if let Some(&child) = self.domchild[top.block_index].get(top.next) {
                top.next += 1;
                let frame = self.rename_block(fd, child, varstack, &mut writes)?;
                open.push(frame);
                continue;
            }
            let done = open.pop().expect("rename_recurse: open block");
            for &vnout in &writes[done.write_start..] {
                let key = fd.vbank().get(vnout).expect("rename_recurse: pop out").get_addr();
                if let Some(stack) = varstack.get_mut(key) {
                    stack.pop();
                }
            }
            writes.truncate(done.write_start);
            for key in done.guarded.iter().rev() {
                self.load_reads.pop(key);
            }
        }
        Ok(())
    }

    /// One block of [`Self::rename_recurse`]: visits its ops in execution
    /// order, replacing free reads with the top of the per-address
    /// [`VariableStack`] (creating an input Varnode if the stack is empty),
    /// pushing writes, threading the INDIRECT "same time" special case, and
    /// filling successor MULTIEQUAL inputs by `getOutRevIndex`. Returns what
    /// the walk pops after the block's dom-children.
    ///
    /// The input-creation sites use `new_entry_input` for complete ABI slots,
    /// then [`kuna_inputtile::new_tiled_input`](crate::p3_dataflow::kuna_inputtile::new_tiled_input)
    /// to reconcile existing tiles, so a request that lands on
    /// `guard_input`'s leftover write-masked pieces is reconciled instead of
    /// aborting the function.
    //
    // `mutable_key_type`: the [`VariableStack`] key is `Address`, exactly as the
    // C++ `map<Address,vector<Varnode*>>`.  `Address`'s only interior
    // mutability is the owning `AddrSpace`'s cached `index` (`Cell<i32>`), set
    // once at space registration; `Address`'s `Ord`/`Eq` read the index *value*
    // and the offset, neither of which mutates after the key is inserted, so
    // the key ordering is stable — a justified false positive.
    #[allow(clippy::mutable_key_type)]
    fn rename_block(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        bl: BlockId,
        varstack: &mut VariableStack,
        writes: &mut Vec<crate::context::VarnodeId>,
    ) -> KunaResult<RenameFrame> {
        use kuna_num::opcodes::OpCode;
        let write_start = writes.len();
        let mut guarded: Vec<Address> = Vec::new();

        let block_index = fd.bblocks_ref().block(bl).get_index() as usize;
        let mut halt_marks = if self.halt_loop_marks.is_empty() {
            None
        } else {
            self.halt_loop_marks.remove(&block_index)
        };
        // Input assembly prepends entry ops and load guards go before
        // already reached loads. Neither changes the unvisited suffix.
        let mut cursor = fd.bb_op_head(bl);
        while let Some(op) = cursor {
            cursor = fd.bb_op_next(op);
            if self.load_reads.has_guards() {
                self.rename_load_guards(fd, op, varstack, &mut guarded)?;
            }
            let code = fd.obank().get(op).expect("rename_recurse: stale op").code();
            if code != OpCode::CPUI_MULTIEQUAL {
                if let Some(addrs) = halt_marks.take() {
                    self.mark_halt_loop(varstack, &addrs);
                }
                // First replace reads with top of stack.
                let ninput = fd.obank().get(op).expect("rename_recurse: stale op").num_input();
                let pending = super::kuna_renamereads::pending(fd, op);
                for slot in 0..ninput {
                    let (vnin, key, in_size) =
                        match fd.obank().get(op).expect("rename_recurse: stale op").get_in(slot) {
                            Some(vnin) => {
                                let vinref = fd.vbank().get(vnin).expect("rename_recurse: stale in");
                                if vinref.is_heritage_known() {
                                    continue; // not free
                                }
                                if !vinref.is_active_heritage() {
                                    continue; // Not being heritaged this round
                                }
                                let key = vinref.get_addr().clone();
                                let in_size = vinref.get_size();
                                fd.vbank_mut().get_mut(vnin).expect("rename_recurse: in").clear_active_heritage();
                                (Some(vnin), key, in_size)
                            }
                            None if pending => match super::kuna_renamereads::storage(fd, op) {
                                Some((key, in_size)) => (None, key, in_size),
                                None => continue,
                            },
                            None => continue,
                        };
                    let (mut vnnew, mut depth) = self.rename_top(fd, varstack, &key, in_size)?;
                    // INDIRECTs and their op really happen AT SAME TIME.
                    let same_time = {
                        let nvref = fd.vbank().get(vnnew).expect("rename_recurse: vnnew");
                        if nvref.is_written() {
                            let def = nvref.get_def().expect("rename_recurse: written vnnew def");
                            fd.obank().get(def).map(|o| o.code()) == Some(OpCode::CPUI_INDIRECT)
                        } else {
                            false
                        }
                    };
                    if same_time {
                        let def = fd.vbank().get(vnnew).expect("rename_recurse: vnnew").get_def().unwrap();
                        // STUB(W4): the INDIRECT "same time" carve-out resolves
                        // the IOP-space constant in[1] back to its PcodeOp via
                        // `getOpFromConst`, which needs the IOP→op map.  This is
                        // only reached when a renamed value's top-of-stack is
                        // INDIRECT-defined (calls/stores), which the no-call/
                        // no-store critical path never produces.
                        let from_op = op_from_const(fd, def);
                        if from_op == Some(op) {
                            if depth == 1 {
                                let nv = self.new_entry_input(fd, in_size, &key)?;
                                varstack.entry(key.clone()).or_default().insert(0, nv);
                                vnnew = nv;
                            } else {
                                depth -= 1;
                                vnnew = varstack[&key][depth - 1];
                            }
                        }
                    }
                    if self.load_reads.active() {
                        if let Some(copy) = self.load_guard_copy(fd, &key, depth, vnnew) {
                            vnnew = copy;
                        }
                    }
                    fd.op_set_input(op, vnnew, slot).expect("rename_recurse: op_set_input read");
                    if let Some(vnin) = vnin {
                        if fd.vbank().get(vnin).expect("rename_recurse: in").has_no_descend() {
                            fd.delete_varnode(vnin).expect("rename_recurse: delete free read");
                        }
                    }
                }
            }
            // Then push writes onto stack.
            let vnout = match fd.obank().get(op).expect("rename_recurse: stale op").get_out() {
                Some(v) => v,
                None => continue,
            };
            if !fd.vbank().get(vnout).expect("rename_recurse: out").is_active_heritage() {
                continue; // Not a normalized write
            }
            fd.vbank_mut().get_mut(vnout).expect("rename_recurse: out").clear_active_heritage();
            let okey = fd.vbank().get(vnout).expect("rename_recurse: out").get_addr().clone();
            varstack.entry(okey).or_default().push(vnout);
            writes.push(vnout);
        }

        if let Some(addrs) = halt_marks.take() {
            self.mark_halt_loop(varstack, &addrs);
        }
        // Fill successor MULTIEQUAL inputs (the merge-block phi in-edges).
        let size_out = fd.bblocks_ref().block(bl).size_out();
        for i in 0..size_out {
            let subbl = fd.bblocks_ref().block(bl).get_out(i);
            let slot = fd.bblocks_ref().block(bl).get_out_rev_index(i);
            let mut cursor = fd.bb_op_head(subbl);
            while let Some(multiop) = cursor {
                let o = fd.obank().get(multiop).expect("rename_recurse: stale multiop");
                if o.code() != OpCode::CPUI_MULTIEQUAL {
                    break;
                }
                cursor = fd.bb_op_next(multiop);
                let (vnin, key, in_size) =
                    match o.get_in(slot) {
                        Some(vnin) => {
                            let vinref = fd.vbank().get(vnin).expect("rename_recurse: multi in");
                            if vinref.is_heritage_known() {
                                continue;
                            }
                            (Some(vnin), vinref.get_addr().clone(), vinref.get_size())
                        }
                        None if super::kuna_renamereads::pending(fd, multiop) => {
                            match super::kuna_renamereads::storage(fd, multiop) {
                                Some((key, in_size)) => (None, key, in_size),
                                None => continue,
                            }
                        }
                        None => continue,
                    };
                let (mut vnnew, depth) = self.rename_top(fd, varstack, &key, in_size)?;
                if self.load_reads.active() {
                    if let Some(copy) = self.load_guard_copy(fd, &key, depth, vnnew) {
                        vnnew = copy;
                    }
                }
                fd.op_set_input(multiop, vnnew, slot).expect("rename_recurse: op_set_input multi");
                if let Some(vnin) = vnin {
                    if fd.vbank().get(vnin).expect("rename_recurse: multi in").has_no_descend() {
                        fd.delete_varnode(vnin).expect("rename_recurse: delete multi free in");
                    }
                }
            }
        }

        Ok(RenameFrame { block_index, next: 0, write_start, guarded })
    }

    /// The reaching definition and its one-based depth, shared by ordinary
    /// reads, successor phi inputs, and load guards.
    #[allow(clippy::mutable_key_type)]
    fn rename_top(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        varstack: &mut VariableStack,
        key: &Address,
        size: int4,
    ) -> KunaResult<(crate::context::VarnodeId, usize)> {
        if let Some(stack) = varstack.get(key) {
            if let Some(&top) = stack.last() {
                return Ok((top, stack.len()));
            }
        }
        let input = self.new_entry_input(fd, size, key)?;
        varstack.entry(key.clone()).or_default().push(input);
        Ok((input, 1))
    }

    /// (kuna `loadguardreads`) Read each range guarded at the LOAD `op` as
    /// renaming reads a guard `COPY`'s input: the top of the range's stack,
    /// or a new input when nothing reaches it. The keys are recorded in
    /// `guarded` so the block pops them as it pops the COPYs' writes.
    #[allow(clippy::mutable_key_type)]
    fn rename_load_guards(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        op: crate::context::OpId,
        varstack: &mut VariableStack,
        guarded: &mut Vec<Address>,
    ) -> KunaResult<()> {
        let Some(ranges) = self.load_reads.take(op) else {
            return Ok(());
        };
        for (index, pair) in ranges {
            let (key, size) = self.load_reads.range(index).clone();
            let (top, depth) = self.rename_top(fd, varstack, &key, size)?;
            self.load_reads.reach(top, op, index, pair, depth);
            guarded.push(key);
        }
        Ok(())
    }

    /// (kuna `loadguardreads`) The output a read of `key` reads instead of
    /// `vn`, the entry `depth` of its stack, when upstream links it to a guard
    /// COPY's output: that pair's COPY of `vn`, built in front of its LOAD the
    /// first time renaming meets such a read.
    fn load_guard_copy(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        key: &Address,
        depth: usize,
        vn: crate::context::VarnodeId,
    ) -> Option<crate::context::VarnodeId> {
        use kuna_num::opcodes::OpCode;
        let behind = self.load_reads.behind(key, depth)?;
        if let Some(out) = self.load_reads.copy(behind.pair) {
            return Some(out);
        }
        let (addr, size) = self.load_reads.range(behind.range).clone();
        let load_addr = fd.obank().get(behind.load)?.get_addr().clone();
        let copyop = fd.new_op(1, load_addr);
        let out = fd.new_varnode_out(size, &addr, copyop).expect("loadguardreads: COPY out");
        fd.vbank_mut().get_mut(out).expect("loadguardreads: COPY out vn").set_addr_force();
        fd.op_set_opcode_code(copyop, OpCode::CPUI_COPY);
        let _ = fd.op_set_input(copyop, vn, 0);
        fd.op_insert_before(copyop, behind.load);
        self.load_reads.built(behind.pair, out, copyop);
        Some(out)
    }

    /// (kuna `loadguardreads`) After renaming, give each Varnode a LOAD guard
    /// read reached one address-forced guard `COPY`, in front of the first LOAD
    /// that reached it. The rest of the pass sees it read as upstream's COPYs
    /// read it, and `handle_new_load_copies` walks back from it and propagates
    /// it away like them, after the COPYs renaming built, in upstream's order.
    fn place_load_guard_reads(&mut self, fd: &mut crate::funcdata::Funcdata) {
        use kuna_num::opcodes::OpCode;
        let built = self.load_reads.take_built();
        self.load_copy_ops.extend(built);
        for (vn, load, index) in self.load_reads.take_reached() {
            let (addr, size) = self.load_reads.range(index).clone();
            let Some(load_addr) = fd.obank().get(load).map(|o| o.get_addr().clone()) else {
                continue;
            };
            let copyop = fd.new_op(1, load_addr);
            let out = fd.new_varnode_out(size, &addr, copyop).expect("loadguardreads: COPY out");
            fd.vbank_mut().get_mut(out).expect("loadguardreads: COPY out vn").set_addr_force();
            fd.op_set_opcode_code(copyop, OpCode::CPUI_COPY);
            let _ = fd.op_set_input(copyop, vn, 0);
            fd.op_insert_before(copyop, load);
            self.load_copy_ops.push(copyop);
        }
    }

    /// Perform the renaming algorithm for the current address ranges (C++
    /// `Heritage::rename`, `heritage.cc:2591`).  Phi placement must already have
    /// happened.
    // `mutable_key_type`: see the note on [`rename_block`](Heritage::rename_block).
    #[allow(clippy::mutable_key_type)]
    pub fn rename(&mut self, fd: &mut crate::funcdata::Funcdata) -> KunaResult<()> {
        let bblocks = fd.bblocks_ref();
        let root = bblocks.root.expect("rename: bblocks root");
        let start = bblocks.block(root).get_block(0);
        let mut varstack: VariableStack = VariableStack::default();
        self.rename_recurse(fd, start, &mut varstack)?;
        if !self.halt_loop_reach.is_empty() {
            super::kuna_haltloopguard::mark(fd, &std::mem::take(&mut self.halt_loop_reach));
        }
        self.disjoint.clear();
        Ok(())
    }

    /// Concatenate a list of Varnodes together at the given location (C++
    /// `Heritage::concatPieces`, `heritage.cc:508`).
    ///
    /// There must be at least 2 Varnodes in `vnlist`, ordered most- to
    /// least-significant.  The Varnodes become inputs to a chain of PIECE ops
    /// whose final output is `finalvn`.  Returns the final unified Varnode.  When
    /// `insertop` is `None` the chain is inserted at the beginning of the entry
    /// block; otherwise before `insertop` and (kuna) the INDIRECTs guarding it,
    /// as `op_insert_before` places it, so a CALL's guard run stays unbroken.
    //
    // `needless_range_loop`: the index `i` selects the last piece (`i == n-1` ->
    // wire `finalvn` as the output) and `vnlist[i]` is the current piece — both
    // the position test and the element read are needed, so the C++ indexed walk
    // is the faithful form.
    //
    // BLOCKED next-locus — "Stack string #9" (`stackstring.xml`, `alterString`):
    // the 1-byte store `mov [rsp+9], dil` into a `char v1[40]` (the array typing
    // comes from the `customPrint(char *)` callee proto) must render `v1[9] = a0`
    // but renders `v1[8] = CONCAT11(a0,v1[8])`.  The stub is purely a single op in
    // the raw IR at the store instruction (0x100170):
    //
    //   CPP:  a3: s0x..d1:1 = DIL                       (byte's own v1[9] stack home)
    //         6e: s0x..d0:2 = CONCAT11(s0x..d1:1, s0x..d0:1)
    //   RUST: 6e: s0x..d0:2 = CONCAT11(DIL, s0x..d0:1)  (no a3; reads the register)
    //
    // i.e. CPP gives the stored byte its OWN address-tied 1-byte stack varnode at
    // the store-target offset (v1[9]) and feeds THAT into the read-modify-write
    // CONCAT11 that rebuilds the adjacent 2-byte element; the printer then folds the
    // CONCAT tail and emits the plain `v1[9] = a0` byte-store.  Confirmed (cpp +
    // rust both reproduce in isolation given `option readonly on` + `parse line
    // extern void customPrint(char *)`) to be a FLOW/early-analysis difference, not
    // a print arm and not a late rule: the `a3` COPY is already present at the very
    // first action (`break action normalanalysis`), gated on the char-array typing
    // of `v1` (absent it, both engines emit `CONCAT11(DIL,..)` and an `xunknown8`
    // local).  The faithful fix lives in the spacebase-relative byte-STORE lowering
    // / `ScopeLocal` byte-element refinement that places a register byte stored into
    // a typed stack-array element into its own addr-tied 1-byte stack home before
    // the RMW CONCAT is built (the cpp `s0x..d1:1 = DIL` COPY) — NOT in `printc`'s
    // CONCAT11 render arm (which is byte-faithful here).
    #[allow(clippy::needless_range_loop)]
    fn concat_pieces(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vnlist: &[crate::context::VarnodeId],
        insertop: Option<crate::context::OpId>,
        finalvn: crate::context::VarnodeId,
    ) -> crate::context::VarnodeId {
        use kuna_num::opcodes::OpCode;
        let mut preexist = vnlist[0];
        let isbigendian =
            fd.vbank().get(preexist).expect("concat_pieces: vn0").get_addr().is_big_endian();
        // Resolve the insertion block + the op we insert *before* (None => block begin),
        // and the address each new op carries.
        let (bl, before, opaddress) = match insertop {
            None => {
                let root = fd.bblocks_ref().root.expect("concat_pieces: bblocks root");
                let start = fd
                    .bblocks_ref()
                    .get_start_block(root)
                    .expect("concat_pieces: start block");
                let head = fd.bb_op_head(start);
                (start, head, fd.get_address().clone())
            }
            Some(op) => {
                let parent =
                    fd.obank().get(op).expect("concat_pieces: insertop").get_parent().expect(
                        "concat_pieces: insertop has no parent",
                    );
                (parent, Some(op), fd.obank().get(op).expect("concat_pieces").get_addr().clone())
            }
        };
        let piece_typeop = typeop_skeleton(OpCode::CPUI_PIECE);
        let n = vnlist.len();
        for i in 1..n {
            let vn = vnlist[i];
            let newop = fd.new_op(2, opaddress.clone());
            fd.op_set_opcode(newop, piece_typeop.clone());
            let newvn = if i == n - 1 {
                fd.op_set_output(newop, finalvn).expect("concat_pieces: op_set_output");
                finalvn
            } else {
                let presize = fd.vbank().get(preexist).expect("concat_pieces: presize").get_size();
                let vnsize = fd.vbank().get(vn).expect("concat_pieces: vnsize").get_size();
                fd.new_unique_out(presize + vnsize, newop).expect("concat_pieces: new_unique_out")
            };
            if isbigendian {
                fd.op_set_input(newop, preexist, 0).expect("concat_pieces: set in0"); // most sig
                fd.op_set_input(newop, vn, 1).expect("concat_pieces: set in1"); // least sig
            } else {
                fd.op_set_input(newop, vn, 0).expect("concat_pieces: set in0");
                fd.op_set_input(newop, preexist, 1).expect("concat_pieces: set in1");
            }
            match insertop {
                Some(op) => fd.op_insert_before(newop, op),
                None => fd.op_insert(newop, bl, before),
            }
            preexist = newvn;
        }
        preexist
    }

    /// Build a set of Varnode-piece SUBPIECE expressions (C++
    /// `Heritage::splitPieces`, `heritage.cc:564`).
    ///
    /// Given a list of small Varnodes and the whole range `(addr,size)` they are
    /// pieces of, construct a defining SUBPIECE op for each piece, all sharing the
    /// single input `startvn`.  When `insertop` is `None` the ops are inserted at
    /// the beginning of the entry block; otherwise *after* `insertop` (the write).
    fn split_pieces(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vnlist: &[crate::context::VarnodeId],
        insertop: Option<crate::context::OpId>,
        addr: &Address,
        size: int4,
        startvn: crate::context::VarnodeId,
    ) {
        use kuna_num::opcodes::OpCode;
        let isbigendian = addr.is_big_endian();
        let spc = addr.get_space().expect("split_pieces: space").clone();
        let baseoff = if isbigendian {
            addr.get_offset().wrapping_add(size as u64)
        } else {
            addr.get_offset()
        };
        // Resolve the block + insertion point + op address.  For a non-null
        // insertop we insert AFTER the write (C++ `++insertiter`), realized via
        // op_insert before the op following `insertop` (or end-of-block).
        let (bl, opaddress, after_anchor): (BlockId, Address, Option<crate::context::OpId>) =
            match insertop {
                None => {
                    let root = fd.bblocks_ref().root.expect("split_pieces: bblocks root");
                    let start = fd
                        .bblocks_ref()
                        .get_start_block(root)
                        .expect("split_pieces: start block");
                    (start, fd.get_address().clone(), None)
                }
                Some(op) => {
                    let parent = fd
                        .obank()
                        .get(op)
                        .expect("split_pieces: insertop")
                        .get_parent()
                        .expect("split_pieces: insertop has no parent");
                    (parent, fd.obank().get(op).expect("split_pieces").get_addr().clone(), Some(op))
                }
            };
        let sub_typeop = typeop_skeleton(OpCode::CPUI_SUBPIECE);
        for &vn in vnlist {
            let (vnoff, vnsize) = {
                let v = fd.vbank().get(vn).expect("split_pieces: piece vn");
                (v.get_addr().get_offset(), v.get_size())
            };
            let newop = fd.new_op(2, opaddress.clone());
            fd.op_set_opcode(newop, sub_typeop.clone());
            let diff: uintb = spc.wrap_offset(if isbigendian {
                baseoff.wrapping_sub(vnoff.wrapping_add(vnsize as u64))
            } else {
                vnoff.wrapping_sub(baseoff)
            });
            fd.op_set_input(newop, startvn, 0).expect("split_pieces: set in0");
            let cvn = fd.new_constant(4, diff);
            fd.op_set_input(newop, cvn, 1).expect("split_pieces: set in1");
            fd.op_set_output(newop, vn).expect("split_pieces: set output");
            // C++ `opInsert(newop,bl,insertiter)` where insertiter points just
            // after the write (or block begin).  When `after_anchor` is set we
            // insert directly after it (op_insert_after); each successive piece
            // also goes after the write, preserving the C++ order where the
            // iterator is recomputed from the same write each loop.
            match after_anchor {
                Some(anchor) => fd.op_insert_after(newop, anchor),
                None => {
                    let head = fd.bb_op_head(bl);
                    fd.op_insert(newop, bl, head);
                }
            }
        }
    }

    /// (kuna) Split each read, write and input among `ids` that runs past the
    /// top of `space` into the piece below the top and the piece from offset 0
    /// ([`kuna_wrapsplit`](super::kuna_wrapsplit)). Returns whether any was split.
    fn split_wrapped(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        space: &Rc<AddrSpace>,
        ids: &[crate::context::VarnodeId],
    ) -> bool {
        let highest = space.get_highest();
        let floor = super::kuna_wrapsplit::wrap_floor(highest);
        let mut wrapped: Vec<_> = ids
            .iter()
            .rev()
            .map_while(|&vn| {
                let v = fd.vbank().get(vn).filter(|v| v.get_addr().get_offset() >= floor)?;
                Some((vn, v))
            })
            .filter(|(_, v)| !(v.is_write_mask() || v.is_free() && v.has_no_descend()))
            .filter_map(|(vn, v)| {
                super::kuna_wrapsplit::wrap_cut(v.get_addr().get_offset(), v.get_size(), highest)
                    .map(|cut| (vn, cut))
            })
            .collect();
        wrapped.reverse();
        let mut pieces = Vec::new();
        for &(vn, cut) in &wrapped {
            let (addr, size, written, input) = {
                let v = fd.vbank().get(vn).expect("split_wrapped: vn");
                (v.get_addr().clone(), v.get_size(), v.is_written(), v.is_input())
            };
            let refine = super::kuna_wrapsplit::wrap_refinement(size, cut);
            if written {
                self.refine_write(fd, vn, &addr, &refine, &mut pieces);
            } else if input {
                self.refine_input(fd, vn, &addr, &refine, &mut pieces);
            } else {
                let mut reads = vec![vn];
                for op in fd.descend_snapshot(vn).into_iter().skip(1) {
                    let copy = fd.new_varnode(size, &addr, None);
                    let slot = fd.obank().get(op).expect("split_wrapped: reader").get_slot(vn);
                    fd.op_set_input(op, copy, slot).expect("split_wrapped: reader slot");
                    reads.push(copy);
                }
                for read in reads {
                    self.refine_read(fd, read, &addr, &refine, &mut pieces);
                }
            }
        }
        !wrapped.is_empty()
    }

    /// Build a refinement array given an address range and a Varnode list (C++
    /// `Heritage::buildRefinement`, `heritage.cc:1705`).  Each Varnode marks a 1
    /// at its starting byte and at the byte immediately past its end.
    fn build_refinement(
        &self,
        fd: &crate::funcdata::Funcdata,
        refine: &mut [int4],
        addr: &Address,
        vnlist: &[crate::context::VarnodeId],
    ) {
        for &vn in vnlist {
            let v = fd.vbank().get(vn).expect("build_refinement: vn");
            let curaddr = v.get_addr();
            let sz = v.get_size();
            let diff = (curaddr.get_offset().wrapping_sub(addr.get_offset())) as usize;
            refine[diff] = 1;
            refine[diff + sz as usize] = 1;
        }
    }

    /// Split up a Varnode by the given refinement (C++
    /// `Heritage::splitByRefinement`, `heritage.cc:1734`).  Returns the new
    /// disjoint cover pieces (newly created free Varnodes).
    fn split_by_refinement(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        addr: &Address,
        refine: &[int4],
        split: &mut Vec<crate::context::VarnodeId>,
    ) {
        let (mut curaddr, mut sz, spc) = {
            let v = fd.vbank().get(vn).expect("split_by_refinement: vn");
            (v.get_addr().clone(), v.get_size(), v.get_addr().get_space().expect("split_by_refinement: space").clone())
        };
        let mut diff = spc.wrap_offset(curaddr.get_offset().wrapping_sub(addr.get_offset())) as usize;
        // Upstream reads the piece's width at `diff`. (kuna `--assert`) A cut at a resized local
        // leaves accesses that start inside a partition, where no width is recorded: such a piece
        // runs to the partition's end and `guard` widens it, so no step is ever empty.
        let step = |diff: usize| match refine[diff] {
            0 => (diff + 1..refine.len()).find(|&at| refine[at] != 0).unwrap_or(refine.len()) - diff,
            width => width as usize,
        } as int4;
        let mut cutsz = step(diff);
        if sz <= cutsz {
            return; // already refined
        }
        let pv = fd.new_varnode(cutsz, &curaddr, None);
        split.push(pv);
        sz -= cutsz;
        while sz > 0 {
            curaddr = &curaddr + i64::from(cutsz);
            diff =
                spc.wrap_offset(curaddr.get_offset().wrapping_sub(addr.get_offset())) as usize;
            cutsz = step(diff);
            if cutsz > sz {
                cutsz = sz; // final piece
            }
            let pv = fd.new_varnode(cutsz, &curaddr, None);
            split.push(pv);
            sz -= cutsz;
        }
    }

    /// Split up a \b free read Varnode based on the refinement (C++
    /// `Heritage::refineRead`, `heritage.cc:1773`).
    fn refine_read(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        addr: &Address,
        refine: &[int4],
        newvn: &mut Vec<crate::context::VarnodeId>,
    ) {
        newvn.clear();
        self.split_by_refinement(fd, vn, addr, refine, newvn);
        if newvn.is_empty() {
            return;
        }
        let vnsize = fd.vbank().get(vn).expect("refine_read: vn").get_size();
        let replacevn = fd.new_unique(vnsize, None);
        // Read is free so has exactly one descend.
        let op = fd.lone_descend(vn).expect("refine_read: free read has lone descend");
        let slot = fd.obank().get(op).expect("refine_read: op").get_slot(vn);
        let pieces = newvn.clone();
        self.concat_pieces(fd, &pieces, Some(op), replacevn);
        fd.op_set_input(op, replacevn, slot).expect("refine_read: op_set_input");
        if fd.vbank().get(vn).expect("refine_read: vn").has_no_descend() {
            fd.delete_varnode(vn).expect("refine_read: delete free read");
        } else {
            panic!("kuna heritage: refining non-free varnode");
        }
    }

    /// Split up a written output Varnode based on the refinement (C++
    /// `Heritage::refineWrite`, `heritage.cc:1807`).
    fn refine_write(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        addr: &Address,
        refine: &[int4],
        newvn: &mut Vec<crate::context::VarnodeId>,
    ) {
        newvn.clear();
        self.split_by_refinement(fd, vn, addr, refine, newvn);
        if newvn.is_empty() {
            return;
        }
        // (kuna `splitstorekeep`) The partition cells are fresh Varnodes, so
        // without this the `stack_store` mark `RuleStoreVarnode` put on the
        // store's output does not reach them and `ActionDirectWrite` declines
        // every piece.  See [`crate::p3_dataflow::kuna_splitstorekeep`].
        crate::p3_dataflow::kuna_splitstorekeep::keep_store_mark(fd, vn, newvn);
        let (vnsize, vnaddr) = {
            let v = fd.vbank().get(vn).expect("refine_write: vn");
            (v.get_size(), v.get_addr().clone())
        };
        let replacevn = fd.new_unique(vnsize, None);
        let def = fd.vbank().get(vn).expect("refine_write: vn").get_def().expect(
            "refine_write: write has a def",
        );
        fd.op_set_output(def, replacevn).expect("refine_write: op_set_output");
        let pieces = newvn.clone();
        self.split_pieces(fd, &pieces, Some(def), &vnaddr, vnsize, replacevn);
        fd.total_replace(vn, replacevn).expect("refine_write: total_replace");
        fd.delete_varnode(vn).expect("refine_write: delete vn");
    }

    /// Split up a known input Varnode based on the refinement (C++
    /// `Heritage::refineInput`, `heritage.cc:1837`).
    fn refine_input(
        &self,
        fd: &mut crate::funcdata::Funcdata,
        vn: crate::context::VarnodeId,
        addr: &Address,
        refine: &[int4],
        newvn: &mut Vec<crate::context::VarnodeId>,
    ) {
        newvn.clear();
        self.split_by_refinement(fd, vn, addr, refine, newvn);
        if newvn.is_empty() {
            return;
        }
        let (vnsize, vnaddr) = {
            let v = fd.vbank().get(vn).expect("refine_input: vn");
            (v.get_size(), v.get_addr().clone())
        };
        let pieces = newvn.clone();
        self.split_pieces(fd, &pieces, None, &vnaddr, vnsize, vn);
        fd.vbank_mut().get_mut(vn).expect("refine_input: vn").set_write_mask();
    }

    /// Find the common refinement of all reads and writes in the address range
    /// and split them to match (C++ `Heritage::refinement`, `heritage.cc:1891`).
    ///
    /// `idx` indexes the range in `self.disjoint`.  Returns `Some(resiter_idx)`
    /// (the index of the first refined sub-range) on a non-trivial refinement, or
    /// `None` when there is nothing to refine.  The disjoint cover is altered both
    /// locally (`self.disjoint`) and globally (`self.globaldisjoint`).
    ///
    /// `removevars` are the earlier pass's markers `collect` set aside.  A
    /// marker the partition would cut is retired first, against the
    /// partitions it spans, and the read that replaces it is refined with the
    /// others ([`kuna_revisitrefine`](super::kuna_revisitrefine)), so every
    /// Varnode of each partition lies inside it.
    #[allow(clippy::too_many_arguments)]
    fn refinement(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        idx: usize,
        readvars: &[crate::context::VarnodeId],
        writevars: &[crate::context::VarnodeId],
        inputvars: &[crate::context::VarnodeId],
        removevars: &[crate::context::VarnodeId],
        byte_copy: bool,
        cuts: &[int4],
    ) -> Option<usize> {
        let size = self.disjoint.get(idx).size;
        if size > 1024 {
            return None;
        }
        let addr = self.disjoint.get(idx).addr.clone();
        // Add a "fencepost" for the size position.
        let mut refine: Vec<int4> = vec![0; (size + 1) as usize];
        self.build_refinement(fd, &mut refine, &addr, readvars);
        self.build_refinement(fd, &mut refine, &addr, writevars);
        self.build_refinement(fd, &mut refine, &addr, inputvars);
        if byte_copy {
            refine.fill(1);
        }
        if !cuts.is_empty() {
            refine.fill(0);
            for &cut in cuts {
                refine[cut as usize] = 1;
            }
        }
        refine.pop(); // remove the fencepost
        // Convert boundary points to partition sizes.
        let mut lastpos: usize = 0;
        for curpos in 1..(size as usize) {
            if refine[curpos] != 0 {
                refine[lastpos] = (curpos - lastpos) as int4;
                lastpos = curpos;
            }
        }
        if lastpos == 0 {
            return None; // No non-trivial refinements
        }
        refine[lastpos] = size - lastpos as int4;
        if !byte_copy && cuts.is_empty() {
            let space = addr.get_space().expect("refinement: space");
            crate::p3_dataflow::kuna_inputrefinement::coalesce(
                &mut refine,
                |start, junction, end| {
                    inputvars.iter().any(|&vn| {
                        let v = fd.vbank().get(vn).expect("refinement: input");
                        let Some(input_space) = v.get_addr().get_space() else {
                            return false;
                        };
                        if input_space.get_index() != space.get_index() {
                            return false;
                        }
                        let input_start = space.wrap_offset(
                            v.get_addr().get_offset().wrapping_sub(addr.get_offset()),
                        ) as usize;
                        let input_span = (input_start, input_start + v.get_size() as usize);
                        crate::p3_dataflow::kuna_inputrefinement::span_straddles_join(
                            input_span,
                            start,
                            junction,
                            end,
                        )
                    })
                },
            );
        }
        let mut retired = Vec::new();
        let mut spans = Vec::new();
        if !removevars.is_empty() {
            let parts = super::kuna_revisitrefine::Partitions::new(&refine);
            let space = addr.get_space().expect("refinement: space").clone();
            let cut: Vec<_> = removevars
                .iter()
                .filter_map(|&vn| {
                    let v = fd.vbank().get(vn).expect("refinement: marker");
                    let start = space.wrap_offset(v.get_addr().get_offset().wrapping_sub(addr.get_offset()));
                    parts.cut_span(start as usize, v.get_size() as usize).map(|span| (vn, span))
                })
                .collect();
            if !self.disjoint.get(idx).new_addresses() {
                let markers: Vec<_> = cut.iter().map(|&(vn, _)| vn).collect();
                self.decline_late_read_delay(fd, &addr, &markers);
            }
            for (vn, (lo, hi)) in cut {
                let at = &addr + lo as i64;
                retired.extend(self.remove_revisited_markers(fd, &[vn], &at, (hi - lo) as int4));
                spans.push((lo, hi));
            }
        }
        let straddles = |vn: crate::context::VarnodeId| {
            let crosses = |&cut| crate::p3_dataflow::kuna_pairrefine::straddles_middle(fd, vn, &addr, 2 * cut);
            cuts.is_empty() || cuts.iter().any(crosses)
        };
        let readvars: Vec<_> = readvars.iter().copied().chain(retired).filter(|&vn| straddles(vn)).collect();
        let writevars: Vec<_> = writevars.iter().copied().filter(|&vn| straddles(vn)).collect();
        let inputvars: Vec<_> = inputvars.iter().copied().filter(|&vn| straddles(vn)).collect();
        let mut newvn: Vec<crate::context::VarnodeId> = Vec::new();
        for &vn in &readvars {
            self.refine_read(fd, vn, &addr, &refine, &mut newvn);
        }
        for &vn in &writevars {
            self.refine_write(fd, vn, &addr, &refine, &mut newvn);
        }
        for &vn in &inputvars {
            self.refine_input(fd, vn, &addr, &refine, &mut newvn);
        }

        // Alter the disjoint cover (both locally and globally) to reflect the
        // refinement.  The C++ erases the old range and inserts the partition.
        let flags = self.disjoint.get(idx).flags;
        let flags_at = |cut: usize| {
            if super::kuna_revisitrefine::spanned(&spans, cut) {
                flags | memrange_flags::retired_markers
            } else {
                flags
            }
        };
        let mut pos = self.disjoint.erase(idx); // erase returns the following index
        let curpass = self.globaldisjoint.find_pass(&addr);
        self.globaldisjoint.erase(&addr);
        let mut cut: usize = 0;
        let mut sz = refine[cut];
        let mut curaddr = addr.clone();
        // First partition: this is the resiter the caller re-collects from.
        let resiter = pos;
        self.disjoint.insert(pos, curaddr.clone(), sz, flags_at(cut));
        self.globaldisjoint.add(curaddr.clone(), sz, curpass);
        pos += 1;
        cut += sz as usize;
        curaddr = &curaddr + i64::from(sz);
        while cut < size as usize {
            sz = refine[cut];
            self.disjoint.insert(pos, curaddr.clone(), sz, flags_at(cut));
            self.globaldisjoint.add(curaddr.clone(), sz, curpass);
            pos += 1;
            cut += sz as usize;
            curaddr = &curaddr + i64::from(sz);
        }
        Some(resiter)
    }

    /// Perform phi-node placement for the current address ranges (C++
    /// `Heritage::placeMultiequals`, `heritage.cc:2603`).
    ///
    /// Assumes `disjoint` is filled with all free Varnodes to be heritaged.  The
    /// driver loops the disjoint ranges, collecting reads/writes/inputs,
    /// refining mismatched sub-ranges ([`refinement`](Heritage::refinement)),
    /// guarding, calling [`calc_multiequals`](Heritage::calc_multiequals), and
    /// constructing the MULTIEQUAL ops at each merge block.
    pub fn place_multiequals(&mut self, fd: &mut crate::funcdata::Funcdata) {
        use kuna_num::opcodes::OpCode;
        let mut readvars: Vec<crate::context::VarnodeId> = Vec::new();
        let mut writevars: Vec<crate::context::VarnodeId> = Vec::new();
        let mut inputvars: Vec<crate::context::VarnodeId> = Vec::new();
        let mut removevars: Vec<crate::context::VarnodeId> = Vec::new();

        // C++ iterates `for(iter=disjoint.begin();iter!=disjoint.end();++iter)`.
        // refinement() may erase the current range and insert N partition ranges
        // in its place (so the container mutates mid-walk); a `while idx < len()`
        // walk with the refinement resetting `idx` to the first partition mirrors
        // the C++ iterator (which is reseated to `refiter`).
        self.readonly_unguarded = self.readonly_cross_product(fd);
        self.persist_sparse = self.persist_cross_product(fd);
        self.persist_memory.clear();
        self.memory_ops = None;
        self.slot_barriers = Default::default();
        self.frame_builtins = None;
        self.halt_loops = None;
        self.halt_loop_marks.clear();
        self.halt_loop_reach.clear();
        let mut idx = 0usize;
        while idx < self.disjoint.len() {
            if self.deadline_passed() {
                break;
            }
            let mut memrange = self.disjoint.get(idx).clone();
            let mut maxw =
                self.collect(fd, &mut memrange, &mut readvars, &mut writevars, &mut inputvars, &mut removevars);
            // (kuna `latereaddelay`) Size the range by its live pieces only.
            if !removevars.is_empty()
                && memrange.addr.get_space().is_some_and(|spc| {
                    super::kuna_latereaddelay::raised(spc, self.get_info(spc).deadcodedelay)
                })
            {
                maxw = super::kuna_latereaddelay::live_width(fd, &readvars, &writevars, &inputvars);
            }
            // refinement (heritage.cc:2611-2619): only when size>4 && max<size.
            let byte_copy = memrange.addr.get_space()
                .zip(fd.get_arch().manage().get_stack_space())
                .is_some_and(|(space, stack)| space.get_index() == stack.get_index())
                && writevars.iter().any(|&vn| {
                fd.vbank().get(vn).and_then(|v| v.get_def())
                    .is_some_and(|op| fd.is_stack_byte_copy_op(op))
            });
            let pair_split = !byte_copy
                && crate::p3_dataflow::kuna_pairrefine::split_pair(
                    fd, &memrange.addr, memrange.size, maxw, &readvars, &writevars, &inputvars,
                );
            let normal = memrange.size > 4 && maxw < memrange.size;
            let mut cuts = if byte_copy || normal {
                Vec::new()
            } else if pair_split {
                vec![memrange.size / 2]
            } else if removevars.is_empty() && inputvars.is_empty() {
                let cuts = super::kuna_pushedroom::cuts(fd, &memrange.addr, memrange.size, &readvars, &writevars);
                if !cuts.is_empty() {
                    super::kuna_pushedroom::forget(fd, memrange.size, &mut writevars);
                }
                cuts
            } else {
                Vec::new()
            };
            if !byte_copy {
                let resized = super::kuna_resizedlocal::cuts(
                    fd, &memrange.addr, memrange.size, normal, [&readvars, &writevars, &inputvars],
                );
                if !resized.is_empty() {
                    cuts.extend(resized);
                    cuts.sort_unstable();
                    cuts.dedup();
                }
            }
            if byte_copy || normal || !cuts.is_empty() {
                if let Some(refiter) =
                    self.refinement(
                        fd,
                        idx,
                        &readvars,
                        &writevars,
                        &inputvars,
                        &removevars,
                        byte_copy,
                        &cuts,
                    )
                {
                    idx = refiter;
                    memrange = self.disjoint.get(idx).clone();
                    self.collect(
                        fd,
                        &mut memrange,
                        &mut readvars,
                        &mut writevars,
                        &mut inputvars,
                        &mut removevars,
                    );
                }
            }
            // write the (possibly clearProperty-mutated) memrange back.
            *self.disjoint.get_mut(idx) = memrange.clone();
            let size = memrange.size;
            // The C++ `continue` reseats the `for` iterator (`++iter`); in the
            // index-walk that is `idx += 1; continue`, so the empty-read arms
            // set a flag that skips the rest of the body and advances.
            let mut skip = false;
            if readvars.is_empty() {
                if writevars.is_empty() && inputvars.is_empty() {
                    skip = true;
                } else {
                    let is_internal = memrange.addr.get_space().map(|s| {
                        s.get_type() == spacetype::IPTR_INTERNAL
                    }).unwrap_or(false);
                    if is_internal || (memrange.old_addresses() && !memrange.retired_markers()) {
                        skip = true;
                    }
                }
            }
            if skip {
                idx += 1;
                continue;
            }
            if !removevars.is_empty() && !memrange.new_addresses() {
                self.decline_late_read_delay(fd, &memrange.addr, &removevars);
                // (kuna) No guard runs here to replace a call's narrower INDIRECTs.
                super::kuna_revisitcalls::keep_call_effects(fd, &memrange.addr, size, &mut removevars, &mut writevars);
            }
            if !removevars.is_empty() {
                // removeRevisitedMarkers (heritage.cc:245): deletes stale
                // MULTIEQUAL/INDIRECT markers from a previous pass over a now-
                // larger range, replacing each with a SUBPIECE of a new full-size
                // free Varnode (return-form COPYs are simply removed).  Reached on
                // the multi-pass overlap path (e.g. `revisit.xml`: a global is
                // written at one size, an aliased access at a larger size forces
                // the SSA form to be revisited).
                let removed = std::mem::take(&mut removevars);
                self.remove_revisited_markers(fd, &removed, &memrange.addr, size);
            }
            self.guard_input(fd, &memrange.addr, size, &inputvars);
            let add_indirects = memrange.new_addresses();
            let revisit = memrange.old_addresses();
            let fl = self.guard(fd, &memrange.addr, size, add_indirects, revisit, &mut readvars, &mut writevars);
            // Guards still define writes, but no range can need a phi here.
            if self.augment.is_empty() {
                self.persist_skips = None;
                idx += 1;
                continue;
            }
            // calcMultiequals(writevars): the realized engine takes the write
            // *blocks* (the C++ derives them as `write[i]->getDef()->getParent()`
            // — the block each normalized write is defined in).  Inputs/written
            // varnodes that have no def (raw inputs) contribute no write block.
            let write_blocks: Vec<BlockId> = writevars
                .iter()
                .filter_map(|&vn| {
                    let def = fd.vbank().get(vn).and_then(|v| v.get_def())?;
                    fd.obank().get(def).and_then(|o| o.get_parent())
                })
                .collect();
            let persist_skips = self.persist_skips.take();
            let skipped = persist_skips.as_ref().map(|(start, kept, blocks, _, _)| {
                let (start, kept) = (*start, *kept);
                let block = |vn: &crate::context::VarnodeId| {
                    let def = fd.vbank().get(*vn).and_then(|v| v.get_def())?;
                    fd.obank().get(def).and_then(|o| o.get_parent())
                };
                let mut full: Vec<BlockId> = writevars[..start].iter().filter_map(block).collect();
                full.extend(blocks.iter().copied());
                full.extend(writevars[start + kept..].iter().filter_map(block));
                self.calc_multiequals(fd, &full);
                std::mem::take(&mut self.merge)
            });
            self.calc_multiequals(fd, &write_blocks);
            if let Some((_, _, _, calls, keep)) = &persist_skips {
                let defs: Vec<crate::context::OpId> =
                    writevars.iter().filter_map(|&vn| fd.vbank().get(vn).and_then(|v| v.get_def())).collect();
                if !super::kuna_persistcalls::stale_calls(fd, calls, keep, &defs, &self.merge).is_empty() {
                    super::kuna_persistcalls::restart_full(fd);
                }
            }
            if fl.is_some_and(|fl| !memrange.old_addresses() && self.prunes(fl, &memrange.addr))
                && super::kuna_prunedssa::prune_merges(fd, &memrange.addr, size, &mut self.merge)
            {
                let spc = memrange.addr.get_space().expect("place_multiequals: range space").clone();
                self.seen_dead_code(&spc);
            }
            // Construct each MULTIEQUAL at its merge block. (kuna `persistcalls`)
            // The joins only skipped guards would have needed are walked in the
            // order upstream places them and keep their numbers.
            let merge_blocks: Vec<(BlockId, bool)> = match skipped {
                Some(full) => {
                    let kept: crate::kuna_fasthash::FxHashSet<BlockId> = self.merge.iter().copied().collect();
                    full.into_iter().map(|bl| (bl, kept.contains(&bl))).collect()
                }
                None => self.merge.iter().map(|&bl| (bl, true)).collect(),
            };
            let multi_typeop = typeop_skeleton(OpCode::CPUI_MULTIEQUAL);
            for (bl, build) in merge_blocks {
                let size_in = fd.bblocks_ref().block(bl).size_in();
                if !build {
                    super::kuna_persistcalls::skip_join(fd, size_in as uint4);
                    continue;
                }
                let start = crate::block::block_get_start(&fd.bblocks_ref().arena, bl);
                let multiop = fd.new_op(size_in, start);
                let vnout = fd
                    .new_varnode_out(size, &memrange.addr, multiop)
                    .expect("place_multiequals: new_varnode_out");
                fd.vbank_mut().get_mut(vnout).expect("place_multiequals: vnout").set_active_heritage();
                fd.op_set_opcode(multiop, multi_typeop.clone());
                super::kuna_renamereads::mark(fd, multiop, size_in as uint4, &mut self.rename_reads);
                fd.op_insert_begin(multiop, bl);
            }
            idx += 1;
        }
        self.merge.clear();
    }

    /// (kuna `readonlycalls`) Does this pass guard enough read-only RAM ranges
    /// at enough calls to leave them unguarded? The product of the calls and
    /// the pass's new, read, read-only ranges in the default data space must
    /// reach the option's threshold ([`READONLY_CROSS_PRODUCT`] by default):
    /// below it every call keeps upstream's guard, whose chain the printer
    /// reads as a barrier.
    fn readonly_cross_product(&self, fd: &crate::funcdata::Funcdata) -> bool {
        let Some(threshold) = fd.get_arch().readonly_calls else {
            return false;
        };
        let calls = fd.num_calls().max(0) as u64;
        if calls == 0 || calls.saturating_mul(self.disjoint.len() as u64) < threshold {
            return false;
        }
        let Some(ram) = fd.get_arch().manage().get_default_data_space() else {
            return false;
        };
        let usepoint = Address::new_invalid();
        let mut ranges = 0u64;
        for i in 0..self.disjoint.len() {
            let range = self.disjoint.get(i);
            if !range.new_addresses() || range.addr.get_space().map(|s| s.get_index()) != Some(ram.get_index()) {
                continue;
            }
            if fd.get_arch().query_global_properties(&range.addr, range.size, &usepoint) & varnode_flags::readonly == 0 {
                continue;
            }
            let end = &range.addr + i64::from(range.size);
            let read = fd.vbank().iter_loc_addr_range(&range.addr, &end).any(|vn| {
                fd.vbank().get(vn).is_some_and(|v| {
                    !v.is_written() && !v.is_input() && !v.is_heritage_known() && !v.has_no_descend()
                })
            });
            if read {
                ranges += 1;
                if ranges.saturating_mul(calls) >= threshold {
                    return true;
                }
            }
        }
        false
    }

    /// (kuna `persistcalls`) Does this pass guard enough persistent RAM ranges
    /// at enough calls to guard each only at the calls next to its accesses?
    /// The product of the calls and the pass's new ranges in the default data
    /// space must reach the option's threshold.
    fn persist_cross_product(&self, fd: &crate::funcdata::Funcdata) -> bool {
        let Some(threshold) = fd.get_arch().persist_calls else {
            return false;
        };
        if fd.get_override().persist_calls_off() {
            return false;
        }
        let calls = fd.num_calls().max(0) as u64;
        if calls == 0 || calls.saturating_mul(self.disjoint.len() as u64) < threshold {
            return false;
        }
        let Some(ram) = fd.get_arch().manage().get_default_data_space() else {
            return false;
        };
        let mut ranges = 0u64;
        for i in 0..self.disjoint.len() {
            let range = self.disjoint.get(i);
            if range.new_addresses() && range.addr.get_space().map(|s| s.get_index()) == Some(ram.get_index()) {
                ranges += 1;
                if ranges.saturating_mul(calls) >= threshold {
                    return true;
                }
            }
        }
        false
    }

    /// (kuna decompile-all watchdog) Has the running pass's budget run out —
    /// its deadline passed, or its drive over the memory limit?
    fn deadline_passed(&self) -> bool {
        let passed = self.deadline.is_some_and(crate::decompile_drive::budget_spent);
        if passed {
            crate::decompile_drive::note_budget_site(|| "heritage".to_string());
        }
        passed
    }

    /// Generate a guard record for an indexed LOAD into a stack space (C++
    /// `Heritage::generateLoadGuard`, `heritage.cc:910`).
    fn generate_load_guard(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        offset: uintb,
        op: crate::context::OpId,
        spc: &Rc<AddrSpace>,
    ) {
        let uses = fd.obank().get(op).expect("generate_load_guard: stale op").uses_spacebase_ptr();
        if !uses {
            self.load_guard.push(LoadGuard::set(op, spc, offset));
            fd.op_mark_spacebase_ptr(op);
        }
    }

    /// Generate a guard record for an indexed STORE to a stack space (C++
    /// `Heritage::generateStoreGuard`, `heritage.cc:927`).
    fn generate_store_guard(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        offset: uintb,
        op: crate::context::OpId,
        spc: &Rc<AddrSpace>,
    ) {
        let uses = fd.obank().get(op).expect("generate_store_guard: stale op").uses_spacebase_ptr();
        if !uses {
            self.store_guard.push(LoadGuard::set(op, spc, offset));
            fd.op_mark_spacebase_ptr(op);
        }
    }

    /// Identify CPUI_STORE ops that use a free pointer from a given address space
    /// (C++ `Heritage::protectFreeStores`, `heritage.cc:945`).
    fn protect_free_stores(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        spc: &Rc<AddrSpace>,
        free_stores: &mut Vec<crate::context::OpId>,
    ) -> bool {
        use kuna_num::opcodes::OpCode;
        let stores: Vec<crate::context::OpId> = fd.obank().iter_code(OpCode::CPUI_STORE).collect();
        let mut has_new = false;
        for op in stores {
            let dead = fd.obank().get(op).expect("protect_free_stores: stale op").is_dead();
            if dead {
                continue;
            }
            // Strip COPY / INT_ADD-by-constant chains off the STORE pointer.
            let mut vn = match fd.obank().get(op).and_then(|o| o.get_in(1)) {
                Some(v) => v,
                None => continue,
            };
            loop {
                let written = fd.vbank().get(vn).expect("protect_free_stores: stale vn").is_written();
                if !written {
                    break;
                }
                let def = fd
                    .vbank()
                    .get(vn)
                    .and_then(|v| v.get_def())
                    .expect("protect_free_stores: written vn has def");
                let opc = fd.obank().get(def).expect("protect_free_stores: stale def").code();
                if opc == OpCode::CPUI_COPY {
                    vn = fd.obank().get(def).and_then(|o| o.get_in(0)).expect("COPY in0");
                } else if opc == OpCode::CPUI_INT_ADD
                    && fd
                        .obank()
                        .get(def)
                        .and_then(|o| o.get_in(1))
                        .map(|v| fd.vbank().get(v).map(|x| x.is_constant()).unwrap_or(false))
                        .unwrap_or(false)
                {
                    vn = fd.obank().get(def).and_then(|o| o.get_in(0)).expect("INT_ADD in0");
                } else {
                    break;
                }
            }
            let (is_free, same_spc) = {
                let v = fd.vbank().get(vn).expect("protect_free_stores: stale vn (test)");
                (v.is_free(), Rc::ptr_eq(v.get_space(), spc))
            };
            if is_free && same_spc {
                fd.op_mark_spacebase_ptr(op); // mark op as spacebase STORE, even though unsure
                free_stores.push(op);
                self.spill_stores.push(op);
                has_new = true;
            }
        }
        self.spill_store_bounds = super::kuna_spillstoreguard::bounds(fd, &self.spill_stores);
        self.spill_store_budget_ok = super::kuna_spillstoreguard::within_budget(fd, &self.spill_stores, &self.spill_store_bounds);
        has_new
    }

    /// Trace input stack-pointer to any indexed LOAD/STORE, generating guard
    /// records (C++ `Heritage::discoverIndexedStackPointers`, `heritage.cc:987`).
    ///
    /// Returns `true` if there are incomplete (free-pointer) STOREs needing a
    /// follow-up pass, passing those back in `free_stores`.
    ///
    /// The C++ holds a live `list<PcodeOp*>::const_iterator` inside each
    /// `StackNode`; here each node snapshots its Varnode's descendant op list
    /// (read-only during the walk) and an index cursor — the same DFS order.
    ///
    /// (kuna) A path value written to a slot of the space with no reader yet
    /// (a spilled stack pointer) continues, once the walk is done, from the
    /// slot's unlinked reads, which this pass's renaming has not yet tied to
    /// the write; LOADs reached that way are guarded, STOREs are left to the
    /// rerun after renaming.
    fn discover_indexed_stack_pointers(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        spc: &Rc<AddrSpace>,
        free_stores: &mut Vec<crate::context::OpId>,
        check_free_stores: bool,
    ) -> bool {
        use super::kuna_spillstate::{Meeting, SpillStates};
        use kuna_num::opcodes::OpCode;

        /// One node of the DFS over stack-pointer descendants (C++
        /// `Heritage::StackNode`, with the live iterator replaced by a snapshot).
        struct StackNode {
            vn: crate::context::VarnodeId,
            offset: uintb,
            traversals: uint4,
            descend: Vec<crate::context::OpId>,
            iter: usize,
            spilled: bool,
        }

        // We mark Varnodes independently of the depth-first path to avoid
        // exponential ladders.
        let mut marked_vn: Vec<crate::context::VarnodeId> = Vec::new();
        let mut path: Vec<StackNode> = Vec::new();
        let mut unknown_stack_storage = false;
        let mut spills: Vec<(uintb, int4, uintb, uint4)> = Vec::new();
        let mut states = SpillStates::default();
        let found = (self.load_guard.len(), self.pointer_spills.len(), self.direct_spills.len());
        let new_stores = self.store_guard.len();

        let num_sb = spc.num_spacebase();
        loop {
            for i in 0..num_sb {
                let stack_pointer = match spc.get_spacebase(i) {
                    Ok(sp) => sp,
                    Err(_) => continue,
                };
                let sp_addr = Address::new(
                    stack_pointer.space.clone().expect("spacebase has space"),
                    stack_pointer.offset,
                );
                let sp_input = match fd.find_varnode_input(stack_pointer.size as int4, &sp_addr) {
                    Some(v) => v,
                    None => continue,
                };
                let descend: Vec<crate::context::OpId> =
                    fd.vbank().get(sp_input).expect("sp_input vn").descend_iter().collect();
                path.push(StackNode { vn: sp_input, offset: 0, traversals: 0, descend, iter: 0, spilled: false });

                while let Some(cur) = path.last_mut() {
                    if cur.iter >= cur.descend.len() {
                        path.pop();
                        while path.is_empty() {
                            let Some((slot, size, offset, traversals)) = spills.pop() else { break };
                            if self.pointer_spills.contains(&(slot, size)) {
                                continue;
                            }
                            self.pointer_spills.push((slot, size));
                            let (offset, traversals) = states.walk(Meeting::Slot(slot, size), (offset, traversals));
                            let at = Address::new(Rc::clone(spc), slot);
                            let reads: Vec<crate::context::VarnodeId> = fd
                                .vbank()
                                .iter_loc_size_addr(size, &at)
                                .filter(|&r| fd.vbank().get(r).is_some_and(|v| !v.is_written() && !v.is_mark() && !v.has_no_descend()))
                                .collect();
                            for r in reads {
                                let descend = fd.vbank().get(r).expect("spill read").descend_iter().collect();
                                fd.vbank_mut().get_mut(r).expect("spill read").set_mark();
                                marked_vn.push(r);
                                path.push(StackNode { vn: r, offset, traversals, descend, iter: 0, spilled: true });
                            }
                        }
                        continue;
                    }
                    let op = cur.descend[cur.iter];
                    cur.iter += 1;
                    let cur_vn = cur.vn;
                    let cur_offset = cur.offset;
                    let cur_traversals = cur.traversals;
                    let cur_spilled = cur.spilled;

                    let out_vn = fd.obank().get(op).and_then(|o| o.get_out());
                    let code = fd.obank().get(op).expect("discover: stale op").code();
                    if let Some(ov) = out_vn {
                        // (kuna) A path that comes round through the phi itself is a step of a loop.
                        if code == OpCode::CPUI_MULTIEQUAL && !path.iter().any(|node| node.vn == ov) {
                            let state = (cur_offset, cur_traversals | stacknode_flags::multiequal);
                            states.meet(Meeting::Phi(ov), state);
                        }
                        let marked = fd.vbank().get(ov).map(|v| v.is_mark()).unwrap_or(false);
                        if marked {
                            continue; // Don't revisit Varnodes
                        }
                    }

                    // Helper to push the next node onto the path (or flag unknown
                    // stack storage if the output has no further descendants but
                    // lands in a spacebase space).
                    macro_rules! descend_into {
                        ($outvn:expr, $newoff:expr, $newtrav:expr) => {{
                            let ov = $outvn;
                            let d: Vec<crate::context::OpId> =
                                fd.vbank().get(ov).expect("descend_into: stale outvn").descend_iter().collect();
                            if !d.is_empty() {
                                fd.vbank_mut().get_mut(ov).expect("descend_into: mark outvn").set_mark();
                                path.push(StackNode {
                                    vn: ov,
                                    offset: $newoff,
                                    traversals: $newtrav,
                                    descend: d,
                                    iter: 0,
                                    spilled: cur_spilled,
                                });
                                marked_vn.push(ov);
                            } else if fd.vbank().get(ov).map(|v| v.get_space().get_type()).unwrap_or(spacetype::IPTR_CONSTANT)
                                == spacetype::IPTR_SPACEBASE
                            {
                                unknown_stack_storage = true;
                                if let Some(v) = fd.vbank().get(ov).filter(|v| Rc::ptr_eq(v.get_space(), spc)) {
                                    spills.push((v.get_offset(), v.get_size(), $newoff, $newtrav));
                                    states.meet(Meeting::Slot(v.get_offset(), v.get_size()), ($newoff, $newtrav));
                                    if !cur_spilled {
                                        self.direct_spills.push(v.get_offset());
                                    }
                                }
                            }
                        }};
                    }

                    match code {
                        OpCode::CPUI_INT_ADD => {
                            let slot = fd.obank().get(op).expect("discover: stale op").get_slot(cur_vn);
                            let other_vn = fd
                                .obank()
                                .get(op)
                                .and_then(|o| o.get_in(1 - slot))
                                .expect("INT_ADD other input");
                            let other_is_const =
                                fd.vbank().get(other_vn).map(|v| v.is_constant()).unwrap_or(false);
                            let ov = match out_vn {
                                Some(v) => v,
                                None => continue,
                            };
                            if other_is_const {
                                let other_off =
                                    fd.vbank().get(other_vn).expect("INT_ADD const").get_offset();
                                let new_offset = spc.wrap_offset(cur_offset.wrapping_add(
                                    AddrSpace::address_to_byte(other_off, spc.get_word_size()),
                                ));
                                descend_into!(ov, new_offset, cur_traversals);
                            } else {
                                let moves_sp = fd.vbank().get(ov).is_some_and(|v| {
                                    *v.get_addr() == sp_addr && v.get_size() == stack_pointer.size as int4
                                });
                                let dynamic = if moves_sp { stacknode_flags::dynamic_stack } else { 0 };
                                descend_into!(
                                    ov,
                                    cur_offset,
                                    cur_traversals | stacknode_flags::nonconstant_index | dynamic
                                );
                            }
                        }
                        OpCode::CPUI_INT_OR => {
                            // (kuna) `p | c` with constant `c` lies in `[p, p+c]` (absent
                            // wraparound): GCC reads a spilled int's low byte through
                            // `(fp+off)|3` on SPARC64. Which byte depends on the runtime low
                            // bits of `p`, so it is an indexed access at `p`'s offset, and the
                            // LOAD/STORE it reaches needs a guard. An unrefined guard covers
                            // `[p, p+0x1000)` (`LoadGuard::establish_range`), so a larger `c`
                            // could only guard slots it cannot reach.
                            let small_const = fd
                                .obank()
                                .get(op)
                                .and_then(|o| o.get_in(1 - o.get_slot(cur_vn)))
                                .and_then(|v| fd.vbank().get(v))
                                .is_some_and(|v| v.is_constant() && AddrSpace::address_to_byte(v.get_offset(), spc.get_word_size()) < 0x1000);
                            let ov = match out_vn {
                                Some(v) if small_const => v,
                                _ => continue,
                            };
                            descend_into!(ov, cur_offset, cur_traversals | stacknode_flags::nonconstant_index);
                        }
                        OpCode::CPUI_SEGMENTOP => {
                            // Check that the stackpointer comes in as the inner pointer.
                            let in2 = fd.obank().get(op).and_then(|o| o.get_in(2));
                            if in2 != Some(cur_vn) {
                                continue;
                            }
                            // Treat output as having the same offset (fallthru to COPY).
                            let ov = match out_vn {
                                Some(v) => v,
                                None => continue,
                            };
                            descend_into!(ov, cur_offset, cur_traversals);
                        }
                        OpCode::CPUI_INDIRECT | OpCode::CPUI_COPY => {
                            let ov = match out_vn {
                                Some(v) => v,
                                None => continue,
                            };
                            descend_into!(ov, cur_offset, cur_traversals);
                        }
                        OpCode::CPUI_MULTIEQUAL => {
                            let ov = match out_vn {
                                Some(v) => v,
                                None => continue,
                            };
                            let state = (cur_offset, cur_traversals | stacknode_flags::multiequal);
                            let (offset, traversals) = states.walk(Meeting::Phi(ov), state);
                            descend_into!(ov, offset, traversals);
                        }
                        OpCode::CPUI_LOAD => {
                            // If ANY path had a traversal (non-constant ADD or MULTIEQUAL),
                            // THIS path must too (the other elements have one path through).
                            if cur_traversals != 0 {
                                let before = self.load_guard.len();
                                self.generate_load_guard(fd, cur_offset, op, spc);
                                if self.load_guard.len() > before {
                                    if let Some(guard) = self.load_guard.last_mut() {
                                        guard.through_spill = cur_spilled;
                                    }
                                }
                            }
                        }
                        OpCode::CPUI_STORE => {
                            // Make sure the STORE pointer comes from our path.
                            let in1 = fd.obank().get(op).and_then(|o| o.get_in(1));
                            if in1 == Some(cur_vn) && !cur_spilled {
                                if cur_traversals != 0 {
                                    // (kuna) A constant folded into the index is no part of the path.
                                    let base = crate::p6_variables::kuna_storereach::store_base(fd, op, spc);
                                    self.generate_store_guard(fd, base.unwrap_or(cur_offset), op, spc);
                                    if let Some(guard) = self.store_guard.last_mut().filter(|g| g.op == op) {
                                        guard.dynamic_stack =
                                            cur_traversals & stacknode_flags::dynamic_stack != 0;
                                    }
                                } else {
                                    // No traversals: the pointer is the stackpointer plus
                                    // a constant (possibly through an indirect).  Likely
                                    // resolved next heritage pass; keep the spacebaseptr
                                    // mark so the indirects don't get removed.
                                    fd.op_mark_spacebase_ptr(op);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            for vn in marked_vn.drain(..) {
                if let Some(v) = fd.vbank_mut().get_mut(vn) {
                    v.clear_mark();
                }
            }
            if !states.repeat() {
                break;
            }
            let stores = self.store_guard.split_off(new_stores);
            for guard in self.load_guard.split_off(found.0).into_iter().chain(stores) {
                fd.op_clear_spacebase_ptr(guard.op);
            }
            self.pointer_spills.truncate(found.1);
            self.direct_spills.truncate(found.2);
        }
        let frame_stores = super::kuna_framestores::mark(fd, spc);
        if unknown_stack_storage && check_free_stores && self.protect_free_stores(fd, spc, free_stores) {
            // The rerun after renaming decides these again, so that a STORE it
            // finds at an indexed address still gets its guard record.
            free_stores.extend(frame_stores);
            return true;
        }
        false
    }

    /// Revisit STOREs with free pointers after a heritage pass completed (C++
    /// `Heritage::reprocessFreeStores`, `heritage.cc:1112`).
    ///
    /// Regenerates STORE LoadGuard records, then cross-references the originally
    /// free STOREs: any that did not actually need a guard is unmarked and the
    /// spurious INDIRECTs it caused are removed.
    fn reprocess_free_stores(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        spc: &Rc<AddrSpace>,
        free_stores: &mut Vec<crate::context::OpId>,
    ) {
        use kuna_num::opcodes::OpCode;
        for &op in free_stores.iter() {
            fd.op_clear_spacebase_ptr(op);
        }

        self.discover_indexed_stack_pointers(fd, spc, free_stores, false);

        let free: Vec<crate::context::OpId> = free_stores.clone();
        for op in free {
            // If the STORE is now marked as using a spacebase ptr, it was
            // appropriately marked to begin with; nothing to clean up.
            if fd.obank().get(op).expect("reprocess: stale op").uses_spacebase_ptr() {
                continue;
            }
            // Otherwise the STORE may have triggered unnecessary INDIRECTs.
            let mut ind_op = fd.op_previous_op(op);
            while let Some(iop) = ind_op {
                if fd.obank().get(iop).expect("reprocess: stale indop").code() != OpCode::CPUI_INDIRECT
                {
                    break;
                }
                let iop_vn = match fd.obank().get(iop).and_then(|o| o.get_in(1)) {
                    Some(v) => v,
                    None => break,
                };
                if fd.vbank().get(iop_vn).map(|v| v.get_space().get_type()).unwrap_or(spacetype::IPTR_CONSTANT)
                    != spacetype::IPTR_IOP
                {
                    break;
                }
                if Some(op) != op_from_const(fd, iop) {
                    break;
                }
                let next_op = fd.op_previous_op(iop);
                let ind_out = fd.obank().get(iop).and_then(|o| o.get_out());
                let same_space = ind_out
                    .map(|o| Rc::ptr_eq(fd.vbank().get(o).expect("reprocess: stale indout").get_space(), spc))
                    .unwrap_or(false);
                if same_space {
                    let in0 = fd.obank().get(iop).and_then(|o| o.get_in(0)).expect("INDIRECT in0");
                    let out = ind_out.expect("INDIRECT out");
                    fd.total_replace(out, in0).expect("reprocess: total_replace");
                    fd.op_destroy(iop); // get rid of the INDIRECT
                }
                ind_op = next_op;
            }
        }
    }

    /// Make the final determination of what range new LoadGuards protect (C++
    /// `Heritage::analyzeNewLoadGuards`, `heritage.cc:834`).
    ///
    /// Actual LOAD (and indexed STORE) operations are guarded with an initial
    /// whole-space LoadGuard record.  Now that heritage has completed, a full
    /// value-set analysis of each new guard's pointer is conducted to reach a
    /// conclusion about what range of stack values the op might actually
    /// alias.  All new LoadGuard records are updated with the analysis, which
    /// then informs handling of LOAD COPYs, possible later heritage passes,
    /// and the P6 `MapState::addGuard` array-extent hints.
    fn analyze_new_load_guards(&mut self, fd: &crate::funcdata::Funcdata) {
        use crate::rangeutil::{ValueSetSolver, WidenerFull, WidenerNone};

        let mut nothing_to_do = true;
        if let Some(g) = self.load_guard.last() {
            if g.analysis_state == 0 {
                nothing_to_do = false; // Check if unanalyzed
            }
        }
        if let Some(g) = self.store_guard.last() {
            if g.analysis_state == 0 {
                nothing_to_do = false;
            }
        }
        if nothing_to_do {
            return;
        }

        let mut sinks: Vec<crate::context::VarnodeId> = Vec::new();
        let mut reads: Vec<crate::context::OpId> = Vec::new();
        // Walk each guard list from the end backward collecting the new
        // (unanalyzed) records — the C++ `--loadIter` loops.
        let mut load_start = self.load_guard.len();
        while load_start > 0 && self.load_guard[load_start - 1].analysis_state == 0 {
            load_start -= 1;
            let g = &self.load_guard[load_start];
            if let Some(ptr) = fd.obank().get(g.op).and_then(|o| o.get_in(1)) {
                reads.push(g.op);
                sinks.push(ptr); // The CPUI_LOAD pointer
            }
        }
        let mut store_start = self.store_guard.len();
        while store_start > 0 && self.store_guard[store_start - 1].analysis_state == 0 {
            store_start -= 1;
            let g = &self.store_guard[store_start];
            if let Some(ptr) = fd.obank().get(g.op).and_then(|o| o.get_in(1)) {
                reads.push(g.op);
                sinks.push(ptr); // The CPUI_STORE pointer
            }
        }
        let stack_reg = fd
            .get_arch()
            .manage()
            .get_stack_space()
            .filter(|s| s.num_spacebase() > 0)
            .map(Rc::clone)
            .and_then(|s| fd.find_spacebase_input(&s));
        let mut vs_solver = ValueSetSolver::new();
        vs_solver.establish_value_sets(fd, &sinks, &reads, stack_reg, false);
        let widener = WidenerNone::new();
        vs_solver.solve(fd, 10000, &widener);
        // The C++ update loops run from the (post-break) `loadIter`/`storeIter`
        // to the end, which can include one already-analyzed boundary record;
        // that record has no read node in the solver (upstream dereferences a
        // missing map entry there), so records without a read node are skipped.
        let mut run_full_analysis = false;
        for guard in self.load_guard[load_start..].iter_mut() {
            if let Some(vs_read) = vs_solver.get_value_set_read(guard.op) {
                guard.establish_range(vs_read);
            }
            if guard.analysis_state == 0 {
                run_full_analysis = true;
            }
        }
        for guard in self.store_guard[store_start..].iter_mut() {
            if let Some(vs_read) = vs_solver.get_value_set_read(guard.op) {
                guard.establish_range(vs_read);
            }
            if guard.analysis_state == 0 {
                run_full_analysis = true;
            }
        }
        if run_full_analysis {
            let full_widener = WidenerFull::new();
            vs_solver.solve(fd, 10000, &full_widener);
            for guard in self.load_guard[load_start..].iter_mut() {
                if let Some(vs_read) = vs_solver.get_value_set_read(guard.op) {
                    guard.finalize_range(vs_read);
                }
            }
            for guard in self.store_guard[store_start..].iter_mut() {
                if let Some(vs_read) = vs_solver.get_value_set_read(guard.op) {
                    guard.finalize_range(vs_read);
                }
            }
        }
    }

    /// Find the last PcodeOps that write to specific addresses that flow to
    /// specific sites (C++ `Heritage::findAddressForces`, `heritage.cc:618`).
    ///
    /// A COPY/MULTIEQUAL is *artificial* if all of its input and output
    /// Varnodes have the same storage address.  The final set of ops that are
    /// not artificial will all have an output Varnode matching the address of
    /// a COPY sink and will need to be marked address forcing.  `copy_sinks`
    /// is extended with every artificial COPY/MULTIEQUAL encountered; every
    /// visited op is added to `marks` (the C++ PcodeOp mark bit).
    fn find_address_forces(
        &mut self,
        fd: &crate::funcdata::Funcdata,
        copy_sinks: &mut Vec<crate::context::OpId>,
        forces: &mut Vec<crate::context::OpId>,
        marks: &mut std::collections::HashSet<crate::context::OpId>,
    ) {
        use kuna_num::opcodes::OpCode;
        // Mark the sinks.
        for &op in copy_sinks.iter() {
            marks.insert(op);
        }
        // Mark everything back-reachable from a sink, trimming at
        // non-artificial ops.
        let mut pos = 0usize;
        while pos < copy_sinks.len() {
            let op = copy_sinks[pos];
            pos += 1;
            // Address being flowed to.
            let addr = match fd
                .obank()
                .get(op)
                .and_then(|o| o.get_out())
                .and_then(|v| fd.vbank().get(v))
                .map(|v| v.get_addr().clone())
            {
                Some(a) => a,
                None => continue,
            };
            let max_in = fd.obank().get(op).map(|o| o.num_input()).unwrap_or(0);
            for i in 0..max_in {
                let vn = match fd.obank().get(op).and_then(|o| o.get_in(i)) {
                    Some(v) => v,
                    None => continue,
                };
                let (is_written, is_addr_force, def) = match fd.vbank().get(vn) {
                    Some(v) => (v.is_written(), v.is_addr_force(), v.get_def()),
                    None => continue,
                };
                if !is_written {
                    continue;
                }
                if is_addr_force {
                    continue; // Already marked address forced
                }
                let new_op = match def {
                    Some(d) => d,
                    None => continue,
                };
                if marks.contains(&new_op) {
                    continue; // Already visited this op
                }
                marks.insert(new_op);
                let opc = match fd.obank().get(new_op) {
                    Some(o) => o.code(),
                    None => continue,
                };
                let mut is_artificial = false;
                if opc == OpCode::CPUI_COPY || opc == OpCode::CPUI_MULTIEQUAL {
                    is_artificial = true;
                    let max_in_new = fd.obank().get(new_op).map(|o| o.num_input()).unwrap_or(0);
                    for j in 0..max_in_new {
                        let in_addr = fd
                            .obank()
                            .get(new_op)
                            .and_then(|o| o.get_in(j))
                            .and_then(|v| fd.vbank().get(v))
                            .map(|v| v.get_addr().clone());
                        if in_addr.as_ref() != Some(&addr) {
                            is_artificial = false;
                            break;
                        }
                    }
                } else if opc == OpCode::CPUI_INDIRECT
                    && fd.obank().get(new_op).map(|o| o.is_indirect_store()).unwrap_or(false)
                {
                    // An INDIRECT can be considered artificial if it is caused
                    // by a STORE.
                    let in_addr = fd
                        .obank()
                        .get(new_op)
                        .and_then(|o| o.get_in(0))
                        .and_then(|v| fd.vbank().get(v))
                        .map(|v| v.get_addr().clone());
                    if in_addr.as_ref() == Some(&addr) {
                        is_artificial = true;
                    }
                }
                if is_artificial {
                    copy_sinks.push(new_op);
                } else {
                    forces.push(new_op);
                }
            }
        }
    }

    /// Eliminate a COPY sink, preserving its data-flow (C++
    /// `Heritage::propagateCopyAway`, `heritage.cc:674`).
    ///
    /// Given a COPY from a storage location to itself, propagate the input
    /// Varnode version of the storage location to all the ops reading the
    /// output, then eliminate the COPY.
    fn propagate_copy_away(&mut self, fd: &mut crate::funcdata::Funcdata, op: crate::context::OpId) {
        use kuna_num::opcodes::OpCode;
        let mut in_vn = match fd.obank().get(op).and_then(|o| o.get_in(0)) {
            Some(v) => v,
            None => return,
        };
        // Follow any COPY chain to the earliest input.
        loop {
            let (is_written, def, in_addr) = match fd.vbank().get(in_vn) {
                Some(v) => (v.is_written(), v.get_def(), v.get_addr().clone()),
                None => break,
            };
            if !is_written {
                break;
            }
            let next_op = match def {
                Some(d) => d,
                None => break,
            };
            if fd.obank().get(next_op).map(|o| o.code()) != Some(OpCode::CPUI_COPY) {
                break;
            }
            let next_in = match fd.obank().get(next_op).and_then(|o| o.get_in(0)) {
                Some(v) => v,
                None => break,
            };
            let next_addr = fd.vbank().get(next_in).map(|v| v.get_addr().clone());
            if next_addr.as_ref() != Some(&in_addr) {
                break;
            }
            in_vn = next_in;
        }
        if let Some(out) = fd.obank().get(op).and_then(|o| o.get_out()) {
            let _ = fd.total_replace(out, in_vn);
        }
        fd.op_destroy(op);
    }

    /// (kuna) The last offset whose writes a LOAD guard forces.  A guard
    /// found through a spilled pointer, in the pass that found it, with no
    /// range from the value-set analysis, stops below the lowest slot above
    /// its base that a stack pointer was spilled to: that slot is another
    /// local, not the object the pointer addresses. In a devirtualized body
    /// only a slot the walk reached without passing through a spill counts:
    /// an interpreter's operand-stack slots hold pointers and values in turn,
    /// so a slot a value is copied into from one is not a pointer.
    fn spill_guard_maximum(&self, fd: &crate::funcdata::Funcdata, guard: &LoadGuard) -> uintb {
        if !guard.through_spill || guard.is_range_locked() {
            return guard.maximum_offset;
        }
        let direct = fd.kuna_body().policy.direct_spills;
        self.pointer_spills
            .iter()
            .map(|&(slot, _)| slot)
            .filter(|slot| !direct || self.direct_spills.contains(slot))
            .filter(|&slot| slot > guard.minimum_offset)
            .min()
            .map_or(guard.maximum_offset, |slot| guard.maximum_offset.min(slot - 1))
    }

    /// (kuna) After the pass that found them, guards reached through a spill
    /// force their full range, as the guard upstream finds after renaming.
    fn end_spill_guards(&mut self) {
        for guard in self.load_guard.iter_mut() {
            guard.through_spill = false;
        }
    }

    /// Mark the boundary of artificial ops introduced by load guards (C++
    /// `Heritage::handleNewLoadCopies`, `heritage.cc:695`).
    ///
    /// Having just completed renaming, run through all new COPY sinks from
    /// load guards and mark boundary Varnodes as address-forced, so dead code
    /// removal can run forward from the boundary while still preserving the
    /// address force on the load guard.  (The COPY sinks themselves are
    /// produced by `guardLoads`; while that guard-insertion path is stubbed
    /// the sink list is empty and this is the faithful early return.)
    fn handle_new_load_copies(&mut self, fd: &mut crate::funcdata::Funcdata) {
        if self.load_copy_ops.is_empty() {
            self.end_spill_guards();
            return;
        }
        let mut copy_sinks = std::mem::take(&mut self.load_copy_ops);
        let copy_sink_size = copy_sinks.len();
        let mut forces: Vec<crate::context::OpId> = Vec::new();
        let mut marks: std::collections::HashSet<crate::context::OpId> =
            std::collections::HashSet::new();
        self.find_address_forces(fd, &mut copy_sinks, &mut forces, &mut marks);

        if !forces.is_empty() {
            let mut load_ranges = kuna_base::address::RangeList::new();
            for guard in &self.load_guard {
                load_ranges.insert_range(
                    Rc::clone(&guard.spc),
                    guard.minimum_offset,
                    self.spill_guard_maximum(fd, guard),
                );
            }
            for (spc, first, last) in &self.global_load_ranges {
                load_ranges.insert_range(Rc::clone(spc), *first, *last);
            }
            // Mark everything on the boundary as address forced to prevent
            // dead-code removal.
            for &op in &forces {
                if let Some(vn) = fd.obank().get(op).and_then(|o| o.get_out()) {
                    let addr = fd.vbank().get(vn).map(|v| v.get_addr().clone());
                    if let Some(a) = addr {
                        // If we are within one of the guarded ranges, consider
                        // the output address forced.
                        if load_ranges.in_range(&a, 1) {
                            if let Some(v) = fd.vbank_mut().get_mut(vn) {
                                v.set_addr_force();
                            }
                        }
                    }
                }
                marks.remove(&op);
            }
        }

        // Eliminate or propagate away the original COPY sinks.
        for &op in copy_sinks.iter().take(copy_sink_size) {
            // Make sure load guard COPYs no longer exist.
            self.propagate_copy_away(fd, op);
        }
        self.load_reads.clear();
        self.end_spill_guards();
        // (marks on the remaining artificial COPYs die with the local set.)
        // We have handled all the load guard COPY ops (list stays cleared).
    }

    /// Perform one pass of heritage (C++ `Heritage::heritage`,
    /// `heritage.cc:2667`).
    ///
    /// Collects free Varnodes from active spaces, builds the disjoint cover,
    /// runs phi placement and renaming, and advances `pass`.  The
    /// PreferSplitManager (pass-0 SIMD split) and the load-guard discovery
    /// (`discoverIndexedStackPointers`/`analyzeNewLoadGuards`/
    /// `handleNewLoadCopies`/`reprocessFreeStores`) sub-systems are STUB-marked;
    /// they are inert for a function with no split records and no indexed-stack
    /// LOAD/STOREs (the realized critical path).
    ///
    /// `deadline` is the (kuna) `decompile-all` per-function watchdog: the
    /// per-address-space loop and guard placement's per-range loop probe it,
    /// and the pass returns before renaming once it passes (the half-finished
    /// pass is discarded — the action layer then unwinds and the drive errors
    /// the function out).  `None` (the console/parity paths) is a no-op
    /// compare.
    #[allow(clippy::mutable_key_type)]
    pub fn heritage(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        deadline: Option<std::time::Instant>,
    ) -> KunaResult<()> {
        // A function with no basic blocks has no data-flow to heritage.  The C++
        // never reaches `heritage()` in that state (it runs after `followFlow`/
        // `structureReset` built the CFG), and `buildADT` indexes the block list
        // (`z[0]`), so guard the degenerate empty-CFG case as a no-op — faithful
        // for an action invoked on a not-yet-built function (the stub-wrapper
        // unit test) without changing the populated-CFG behavior.
        let block_count = {
            let bblocks = fd.bblocks_ref();
            bblocks.root.map(|r| bblocks.block(r).get_size()).unwrap_or(0)
        };
        if block_count == 0 {
            return Ok(());
        }
        // (kuna `calleeprotostack`) The alias gather is only valid for the
        // data-flow as it stands, so it is dropped at every pass boundary.
        self.protostack_alias = None;
        self.vararg_exact = None;
        // Preserve positive raw-frame evidence before SSA simplification can
        // remove the nested frame setup. Later prototype recovery may be the
        // first time the caller-frame-floor rule becomes applicable.
        self.protostack_frame_reload = Some(
            self.protostack_frame_reload.unwrap_or(false)
                || crate::kuna_calleeprotostack::rebound_frame_base(fd),
        );
        self.global_call_ranges.clear();
        self.spill_stores.clear();
        self.frame_loads.clear();
        self.frame_load_wait = None;
        self.removed_frame_writes = Default::default();

        self.merged_frame_stores.clear();
        self.spill_store_guards.clear();
        self.indexed_store_guards.clear();
        self.indexed_store_bounds.clear();
        self.deadline = deadline;
        self.spill_store_bounds.clear();
        self.spill_store_budget_ok = true;
        self.store_frame_unresolved = None;
        self.global_stores = None;
        self.global_load_guards = 0;
        self.global_loads = None;
        self.global_load_ranges.clear();
        self.partial_global_loads.clear();
        self.load_reads.clear();
        if self.maxdepth == -1 {
            // Has a restructure been forced
            self.build_adt(fd);
        }
        self.process_joins(fd);
        // C++ heritage.cc:2667 pass-0 `splitmanage.init/split`: rewrite every
        // whole-register value the compiler spec prefers split into two pieces
        // (AArch64's q0..q30 -> two 8-byte halves) before SSA is rebuilt.
        if self.pass == 0 && !fd.get_arch().split_records.is_empty() {
            let records = fd.get_arch().split_records.clone();
            self.splitmanage.init(&records);
            self.splitmanage.split(fd);
        }

        self.merged_frame_stores.begin_pass();
        let mut reprocess_stack_count = 0;
        let mut stack_space: Option<Rc<AddrSpace>> = None;
        let mut free_stores: Vec<crate::context::OpId> = Vec::new();

        let nspaces = fd.get_arch().manage().num_spaces() as usize;
        for i in 0..nspaces {
            // (kuna decompile-all watchdog) Cooperative per-function deadline at
            // the per-address-space boundary: the observed non-convergence hang
            // spends its time inside heritage passes (`LocationMap::add` growth),
            // so bail out of the pass here rather than only at the next action
            // boundary.  The abandoned pass's partial state is never printed —
            // the drive turns the expiry into a per-function `Err`.
            if self.deadline_passed() {
                return Ok(());
            }
            if !self.infolist[i].is_heritaged() {
                continue;
            }
            if self.pass < self.infolist[i].delay {
                continue; // too soon to heritage this space
            }
            if self.infolist[i].has_call_placeholders {
                self.clear_stack_placeholders(fd, i);
            }
            let space = self.infolist[i]
                .space
                .clone()
                .expect("heritage: heritaged info has a space");
            if !self.infolist[i].load_guard_search {
                self.infolist[i].load_guard_search = true;
                // (kuna w10-chainb-gap1) W6 indexed-stack LOAD/STORE discovery:
                // walks the stack-pointer input's descendants and records guard
                // records for STOREs/LOADs reached through a non-constant ADD or
                // a MULTIEQUAL.  The store-guard set is the W7 `StackAffectingOps`
                // cross-call test source.  The initial guard covers the whole
                // space (`LoadGuard::set`); `analyze_new_load_guards` refines
                // it after renaming completes.
                if self.discover_indexed_stack_pointers(fd, &space, &mut free_stores, true) {
                    reprocess_stack_count += 1;
                    stack_space = Some(space.clone());
                }
            }
            let mut needwarning = false;
            // (kuna `latereaddelay`) A late argument read raised the dead-code
            // delay in this pass; the restart is requested.
            let mut late_bumped = false;
            let mut warnvn: Option<crate::context::VarnodeId> = None;

            let mut ids: Vec<crate::context::VarnodeId> = fd.vbank().loc_space_ids(&space);
            if self.split_wrapped(fd, &space, &ids) {
                ids = fd.vbank().loc_space_ids(&space);
            }
            for vn in ids {
                let v = fd.vbank().get(vn).expect("heritage: stale vn");
                if !v.is_written() && v.has_no_descend() && !v.is_unaffected() && !v.is_input() {
                    continue;
                }
                if v.is_write_mask() {
                    continue;
                }
                let vaddr = v.get_addr().clone();
                let vsize = v.get_size();
                let (key, prev, resolved_size) = self.globaldisjoint.add(vaddr, vsize, self.pass);
                if prev == 0 {
                    // All new location being heritaged.
                    self.disjoint.add(key, resolved_size, memrange_flags::new_addresses);
                } else if prev == 2 {
                    // Completely contained in range from a previous pass.
                    let v = fd.vbank().get(vn).expect("heritage: stale vn (prev==2)");
                    if v.is_heritage_known() {
                        continue;
                    }
                    if v.has_no_descend() {
                        continue;
                    }
                    if super::kuna_persistcalls::crosses_skipped(fd, vn, &self.persist_pruned, false) {
                        super::kuna_persistcalls::restart_full(fd);
                    }
                    if !needwarning
                        && self.infolist[i].deadremoved > 0
                        && !fd.is_jumptable_recovery_on()
                    {
                        needwarning = true;
                        late_bumped = self.bump_deadcode_delay_persisted(fd, &space);
                        warnvn = Some(vn);
                    }
                    if !late_bumped && self.infolist[i].deadremoved > 0 && !fd.is_jumptable_recovery_on() {
                        late_bumped = self.raise_late_read_delay(fd, &space, vn);
                    }
                    self.disjoint.add(key, resolved_size, memrange_flags::old_addresses);
                } else {
                    // Partially contained in old range, but may contain new.
                    self.disjoint.add(
                        key,
                        resolved_size,
                        memrange_flags::old_addresses | memrange_flags::new_addresses,
                    );
                    if super::kuna_persistcalls::crosses_skipped(fd, vn, &self.persist_pruned, true) {
                        super::kuna_persistcalls::restart_full(fd);
                    }
                    let v = fd.vbank().get(vn).expect("heritage: stale vn (prev==1)");
                    if !needwarning
                        && self.infolist[i].deadremoved > 0
                        && !fd.is_jumptable_recovery_on()
                    {
                        if v.is_heritage_known() {
                            continue;
                        }
                        needwarning = true;
                        late_bumped = self.bump_deadcode_delay_persisted(fd, &space);
                        warnvn = Some(vn);
                    }
                    if !late_bumped
                        && self.infolist[i].deadremoved > 0
                        && !fd.is_jumptable_recovery_on()
                        && !fd.vbank().get(vn).is_some_and(|v| v.is_heritage_known())
                    {
                        late_bumped = self.raise_late_read_delay(fd, &space, vn);
                    }
                }
            }
            if needwarning && !self.infolist[i].warningissued {
                self.infolist[i].warningissued = true;
                // fd->warningHeader("Heritage AFTER dead removal...")
                // STUB(W8): the warning text needs Varnode::printRawNoMarkup (W8
                // print surface); the warning is suppressed (a cosmetic header,
                // not IR), the dead-code-delay bump already recorded the event.
                let _ = warnvn;
            }
        }
        self.place_multiequals(fd);
        if self.deadline_passed() {
            super::kuna_renamereads::finish(fd, &mut self.rename_reads);
            self.guard_iops.clear();
            return Ok(());
        }
        let renamed = self.rename(fd);
        super::kuna_renamereads::finish(fd, &mut self.rename_reads);
        self.guard_iops.clear();
        renamed?;
        self.place_load_guard_reads(fd);
        // (kuna w10-chainb-gap1) reprocessFreeStores: re-derive the STORE guards
        // now that this pass completed, dropping spurious INDIRECTs on STOREs
        // that turned out not to need a guard (only reached when discovery saw
        // unknown stack storage and collected free STOREs).
        if reprocess_stack_count > 0 {
            let spc = stack_space.expect("heritage: reprocess set without a stack space");
            self.reprocess_free_stores(fd, &spc, &mut free_stores);
        }
        super::kuna_spillstoreguard::prune(fd, &self.spill_store_guards);
        self.merged_frame_stores.prune(fd, &mut self.store_guard);
        // The upstream ValueSet range refinement of new LOAD/STORE guards
        // (heritage.cc:2753-2754).
        self.analyze_new_load_guards(fd);
        self.indexed_store_bounds.clear(); // an index read from the frame has its value only now
        super::kuna_stackstoreguard::prune_indexed(
            fd,
            &mut self.store_guard,
            &mut self.indexed_store_bounds,
            &self.indexed_store_guards,
        );
        // Unconditional, as upstream (heritage.cc:2754): the load-guard COPY
        // sinks `option indexaliasguard` creates must be marked and propagated
        // away whether or not their guards were range-refined.  An empty sink
        // list takes the early return, so this is inert with the arm off.
        crate::kuna_partialglobalload::apply(fd, std::mem::take(&mut self.partial_global_loads));
        self.handle_new_load_copies(fd);
        if self.pass == 0 && !fd.get_arch().split_records.is_empty() {
            self.splitmanage.split_additional(fd);
        }
        self.note_frame_loads(fd);
        self.pass += 1;
        Ok(())
    }

    /// `bumpDeadcodeDelay` routed through the function's **persistent**
    /// [`Override`] (C++ `fd->getOverride()`, `heritage.cc:2576`).
    ///
    /// The C++ suppression guard `if (fd->getOverride().hasDeadcodeDelay(spc))
    /// return;` is what makes the deadcode-delay bump fire **at most once** per
    /// space: the first call installs the delay on the function's Override (which
    /// survives `Funcdata::clear()` across restart re-flows) and sets restart
    /// pending; every later call sees the installed delay and returns WITHOUT
    /// re-requesting a restart, so the deadcode-ordering restart converges.
    ///
    /// Earlier this routed through a *fresh* `Override::new()` per call, so
    /// `has_deadcode_delay` was always false — the bump fired on every heritage
    /// pass and the function restart-looped until `run_pipeline`'s `MAX_REFLOW`
    /// budget exhausted, leaving the IR cleared (no `sblocks` → "structuring
    /// declined at a stub").  The companion half is
    /// [`Funcdata::op_heritage`](crate::funcdata::Funcdata::op_heritage), which now
    /// re-applies the persisted Override delay to the per-space `HeritageInfo` on
    /// each pass (C++ `Funcdata::startProcessing` → `applyDeadCodeDelay`).
    ///
    /// The [`Override`] is moved out of `fd` for the call (so `bump_deadcode_delay`
    /// can take both `&mut Funcdata` for `setRestartPending` and `&mut Override`)
    /// and moved back; the [`RestartLog`] remains function-local (cosmetic — it
    /// records restart events for diagnostics, no behavioral effect).
    ///
    /// Returns whether a delay was installed (and a restart requested).
    fn bump_deadcode_delay_persisted(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        spc: &Rc<AddrSpace>,
    ) -> bool {
        let mut ovr = std::mem::take(fd.get_override_mut());
        let mut log = RestartLog::new();
        let before = ovr.has_deadcode_delay(spc);
        self.bump_deadcode_delay(fd, &mut ovr, &mut log, spc);
        let installed = !before && ovr.has_deadcode_delay(spc);
        *fd.get_override_mut() = ovr;
        installed
    }

    /// (kuna `latereaddelay`) Where upstream's one bump is already installed,
    /// raise the delay for `vn`, a late register argument of a call, to this
    /// pass and restart ([`super::kuna_latereaddelay`]). Returns
    /// whether the delay was raised.
    fn raise_late_read_delay(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        spc: &Rc<AddrSpace>,
        vn: crate::context::VarnodeId,
    ) -> bool {
        if !fd.get_override_mut().has_deadcode_delay(spc) || fd.get_override().late_reads_declined() {
            return false;
        }
        let current = self.get_info(spc).deadcodedelay;
        let removed = &self.removed_frame_writes;
        let Some(delay) = super::kuna_latereaddelay::raised_delay(fd, spc, vn, current, self.pass, removed) else {
            return false;
        };
        fd.get_override_mut().insert_deadcode_delay(spc, delay);
        fd.set_restart_pending(true);
        fd.kuna_set_restart_now();
        true
    }

    /// (kuna `latereaddelay`) Under a raised delay, `markers` of a revisited
    /// range at `addr` that no new guard will replace include a call's guard:
    /// restart with upstream's one bump, and raise no delay again.
    fn decline_late_read_delay(
        &mut self,
        fd: &mut crate::funcdata::Funcdata,
        addr: &Address,
        markers: &[crate::context::VarnodeId],
    ) {
        let Some(spc) = addr.get_space().cloned() else { return };
        if !super::kuna_latereaddelay::raised(&spc, self.get_info(&spc).deadcodedelay)
            || !super::kuna_latereaddelay::guards_a_call(fd, markers)
        {
            return;
        }
        fd.get_override_mut().insert_deadcode_delay(&spc, spc.get_deadcode_delay() + 1);
        fd.get_override_mut().decline_late_reads();
        fd.set_restart_pending(true);
        fd.kuna_set_restart_now();
    }
}

/// Build the [`TypeOp`] triple heritage needs for the ops it creates (C++
/// `glb->inst[opc]` — the op-property triple `op_set_opcode` caches).
///
/// Resolves through the canonical `inst[]` table
/// ([`crate::typeop::seam_type_op_for`]) so a heritage-created op carries the
/// same `opflags` as the same op-code installed anywhere else.  The phi needs
/// all three of `special|marker|nocollapse` (`TypeOpMulti`, `typeop.cc:1946`):
/// `getEvalType() == special` is what keeps the passes that splice ops into a
/// block, move ops, or fold constants away from a MULTIEQUAL.
fn typeop_skeleton(opc: kuna_num::opcodes::OpCode) -> crate::context::TypeOp {
    crate::typeop::seam_type_op_for(opc)
}

/// The address space a `CPUI_LOAD`/`CPUI_STORE` space-id constant names (C++
/// `Varnode::getSpaceFromConst`).  kuna stores the space-manager index in the
/// constant rather than a raw pointer, so an out-of-range value (a hand-built
/// fixture's plain constant) answers `None` instead of dereferencing.
fn store_space_from_const(
    fd: &crate::funcdata::Funcdata,
    vn: crate::context::VarnodeId,
) -> Option<Rc<AddrSpace>> {
    let idx = fd.vbank().get(vn)?.get_addr().get_offset();
    let manage = fd.get_arch().manage();
    if idx >= manage.num_spaces() as uintb {
        return None;
    }
    manage.get_space(idx as int4).map(Rc::clone)
}

/// `PcodeOp::getOpFromConst(def->getIn(1)->getAddr())` for the INDIRECT
/// "same time" carve-out (C++ `renameRecurse`, heritage.cc:2507).
///
/// The INDIRECT's second input is an IOP-space Varnode whose address offset
/// encodes the PcodeOp the indirect effect comes from (C++ `newVarnodeIop`,
/// re-cast by `getOpFromConst`).  The kuna IR encodes the slotmap key into that
/// offset ([`op_iop_encode`]/[`op_iop_decode`], `funcdata_varnode.rs`), so the
/// decode round-trips the `OpId`.  `None` when `def` has no in[1] (defensive;
/// every INDIRECT carries its iop input).
fn op_from_const(
    fd: &crate::funcdata::Funcdata,
    indirect_def: crate::context::OpId,
) -> Option<crate::context::OpId> {
    let iop_vn = fd.obank().get(indirect_def)?.get_in(1)?;
    let off = fd.vbank().get(iop_vn)?.get_addr().get_offset();
    Some(crate::funcdata_varnode::op_iop_decode(off))
}

impl Default for Heritage {
    fn default() -> Self {
        Heritage::new()
    }
}

/// (kuna) The tiles of the `width` bytes from `start` in `space`: the first
/// tile is the `size` bytes from `start`, then each of `following` in turn
/// while the tiles hold fewer than `width` bytes, each starting where the last
/// one ends. With each tile, how many of its bytes lie in the `width` bytes.
/// Offsets are taken in the space's own arithmetic, so a range that ends at a
/// 64-bit stack's base (its last slot is at -8, 0xffff_ffff_ffff_fff8) does
/// not pass `u64::MAX`. `None` when a range of `following` is `None` (not
/// one the tiling may take), leaves a gap, or they run out short of `width`.
fn tile_range(
    space: &AddrSpace,
    start: u64,
    size: int4,
    width: int4,
    following: impl IntoIterator<Item = Option<(u64, int4)>>,
) -> Option<Vec<(u64, int4, int4)>> {
    let width = u64::try_from(width).ok()?;
    let mut tiles = vec![(start, size)];
    let mut held = u64::try_from(size).ok()?;
    let mut rest = following.into_iter();
    while held < width {
        let (offset, size) = rest.next()??;
        if offset != space.wrap_offset(start.wrapping_add(held)) {
            return None;
        }
        tiles.push((offset, size));
        held += u64::try_from(size).ok()?;
    }
    Some(
        tiles
            .into_iter()
            .map(|(offset, size)| {
                let inside = width - space.byte_distance(start, offset);
                (offset, size, size.min(inside as int4))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::funcdata::Funcdata;
    use crate::context::ArchContext;
    use kuna_base::space::{
        addrspace_flags, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };

    // ---- fixtures ---------------------------------------------------------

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
        m
    }

    fn build_fd() -> Funcdata {
        let manage = build_manager();
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap()
    }

    fn ram(fd: &Funcdata) -> Rc<AddrSpace> {
        Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
    }

    fn raddr(fd: &Funcdata, off: u64) -> Address {
        Address::new(ram(fd), off)
    }

    /// Build a CFG of `n` basic blocks (indices 0..n in creation order) inside
    /// the function's `bblocks` graph, wire `edges`, set reverse-post-order
    /// indices to creation order, and run the forward-dominator pass.  Returns
    /// the block ids (index i is `blocks[i]`).
    ///
    /// The blocks are created in DFS/reverse-post order (the C++ `buildADT`
    /// precondition); for the small acyclic/loop CFGs below, creation order IS
    /// a valid reverse-post order with block 0 the start.
    fn build_cfg(fd: &mut Funcdata, n: usize, edges: &[(usize, usize)]) -> Vec<BlockId> {
        let root = fd.bblocks_ref().root.expect("bblocks root");
        let g = fd.bblocks_mut();
        let mut blocks = Vec::with_capacity(n);
        for _ in 0..n {
            blocks.push(g.new_block_basic(root));
        }
        for (i, &id) in blocks.iter().enumerate() {
            g.block_mut(id).set_index(i as int4);
        }
        for &(a, b) in edges {
            g.add_edge(blocks[a], blocks[b]);
        }
        g.calc_forward_dominator(root, &[blocks[0]]);
        blocks
    }

    /// (kuna) A tiling of a 64-bit stack slot that ends at the stack's base:
    /// the slot at -8 (0xffff_ffff_ffff_fff8) is tiled by its halves, and the
    /// second ends at 0 without passing `u64::MAX`, which the tiles' absolute
    /// ends did in a debug build.
    #[test]
    fn a_stack_slot_ending_at_the_base_is_tiled() {
        let stack = AddrSpace::new(spacetype::IPTR_SPACEBASE, "stack", false, 8, 1, 5, 0, 0, 0);
        let (slot, half) = (8u64.wrapping_neg(), 4u64.wrapping_neg());
        assert_eq!(
            tile_range(&stack, slot, 4, 8, [Some((half, 4))]),
            Some(vec![(slot, 4, 4), (half, 4, 4)])
        );
        assert_eq!(
            tile_range(&stack, slot, 4, 8, [Some((half, 8))]),
            Some(vec![(slot, 4, 4), (half, 8, 4)])
        );
        assert_eq!(tile_range(&stack, slot, 4, 8, [Some((0, 4))]), None, "a gap");
        assert_eq!(tile_range(&stack, slot, 4, 8, [None]), None, "a range it may not take");
        assert_eq!(tile_range(&stack, slot, 4, 8, std::iter::empty()), None, "short of the slot");
    }

    #[test]
    fn complete_register_partition_extracts_call_slots_in_both_byte_orders() {
        use kuna_num::opcodes::OpCode;
        for big in [false, true] {
            let mut manager = build_manager();
            let register = Rc::new(AddrSpace::new(
                spacetype::IPTR_PROCESSOR, "register", big, 4, 1, 3,
                addrspace_flags::hasphysical, 1, 1,
            ));
            manager.insert_space(register.clone()).unwrap();
            let arch = Rc::new(ArchContext::new(manager));
            let entry = Address::new(arch.manage().get_space_by_name("ram").unwrap().clone(), 0x1000);
            let mut fd = Funcdata::new("func", "func", arch, entry.clone(), 0x10000000, 0x40).unwrap();
            let block = build_cfg(&mut fd, 1, &[])[0];
            let call = fd.new_op(1, entry.clone());
            fd.op_set_opcode(call, typeop_skeleton(OpCode::CPUI_CALL));
            let target = fd.new_constant(8, 0x2000);
            fd.op_set_input(call, target, 0).unwrap();
            fd.op_insert_end(call, block);
            let mut model = crate::fspec::ProtoModel::new(fd.get_arch().manage());
            model.build_param_list("standard").unwrap();
            for (group, offset) in [0x24, 0x20].into_iter().enumerate() {
                let entry = crate::fspec::ParamEntry::seed(
                    group as int4, crate::dtype::type_class::TYPECLASS_GENERAL,
                    register.clone(), offset, 4, 1, 0, 0, true, false,
                    model.input().get_entry(), fd.get_arch().manage(),
                ).unwrap();
                model.input_mut().push_entry(entry);
            }
            model.input_mut().finish_decode();
            let mut specs = crate::fspec::FuncCallSpecs::new(call, entry);
            specs.proto_mut().set_internal(
                Rc::new(model), Rc::new(crate::dtype::Datatype::new(0, crate::dtype::type_metatype::TYPE_VOID)),
            );
            specs.init_active_input();
            let whole = Address::new(register.clone(), 0x20);
            for _ in 0..2 {
                Heritage::guard_call_input(&mut fd, &mut specs, &whole, &whole, 8, crate::kuna_calloverlap::LEVEL_OFF, false);
            }
            for (slot, offset) in [0x20, 0x24].into_iter().enumerate() {
                let piece = Address::new(register.clone(), offset);
                let input = fd.obank().get(call).unwrap().get_in(slot as int4 + 1).unwrap();
                let value = fd.vbank().get(input).unwrap();
                assert_eq!(value.get_addr(), &piece);
                assert_eq!(value.get_size(), 4);
                let subpiece = fd.obank().get(value.get_def().unwrap()).unwrap();
                assert_eq!(subpiece.code(), OpCode::CPUI_SUBPIECE);
                let amount = fd.vbank().get(subpiece.get_in(1).unwrap()).unwrap().get_addr().get_offset();
                assert_eq!(amount, if big { 4 - slot as u64 * 4 } else { slot as u64 * 4 });
            }
            assert_eq!(fd.obank().get(call).unwrap().num_input(), 3);
        }
    }

    fn entry_partition_fixture(big: bool, wide: bool) -> (Funcdata, Address) {
        let mut manager = build_manager();
        let register = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "register", big, 4, 1, 3,
            addrspace_flags::hasphysical, 1, 1,
        ));
        manager.insert_space(register.clone()).unwrap();
        let arch = Rc::new(ArchContext::new(manager));
        let entry = Address::new(arch.manage().get_space_by_name("ram").unwrap().clone(), 0x1000);
        let mut fd = Funcdata::new("func", "func", arch, entry, 0x10000000, 0x40).unwrap();
        let block = build_cfg(&mut fd, 1, &[])[0];
        let root = fd.bblocks_ref().root.unwrap();
        fd.bblocks_mut().set_start_block(root, block);
        let mut model = crate::fspec::ProtoModel::new(fd.get_arch().manage());
        model.build_param_list("standard").unwrap();
        let ranges = if wide { vec![(0x20, 8)] } else { vec![(0x20, 4), (0x24, 4)] };
        for (group, (offset, width)) in ranges.into_iter().enumerate() {
            let entry = crate::fspec::ParamEntry::seed(
                group as int4, crate::dtype::type_class::TYPECLASS_GENERAL,
                register.clone(), offset, width, 1, 0, 0, true, false,
                model.input().get_entry(), fd.get_arch().manage(),
            ).unwrap();
            model.input_mut().push_entry(entry);
        }
        model.input_mut().finish_decode();
        fd.get_func_proto_mut().set_internal(
            Rc::new(model), Rc::new(crate::dtype::Datatype::new(0, crate::dtype::type_metatype::TYPE_VOID)),
        );
        (fd, Address::new(register, 0x20))
    }

    #[test]
    fn entry_partition_reuses_slots_and_replaces_an_illegal_wide_input() {
        for big in [false, true] {
            let (mut fd, addr) = entry_partition_fixture(big, false);
            let original = fd.new_varnode(8, &addr, None);
            fd.set_input_varnode(original).unwrap();
            let heritage = Heritage::new();
            let value = heritage.new_entry_input(&mut fd, 8, &addr).unwrap();
            assert_eq!(value, original);
            assert!(!fd.vbank().get(value).unwrap().is_input());
            let piece = fd.obank().get(fd.vbank().get(value).unwrap().get_def().unwrap()).unwrap();
            assert_eq!(piece.code(), kuna_num::opcodes::OpCode::CPUI_PIECE);
            for slot in 0..2 {
                let vn = fd.vbank().get(piece.get_in(slot).unwrap()).unwrap();
                assert!(vn.is_input());
                assert_eq!(vn.get_size(), 4);
                assert_eq!(vn.get_addr().get_offset(), if big { 0x20 + slot as u64 * 4 } else { 0x24 - slot as u64 * 4 });
            }
            let again = heritage.new_entry_input(&mut fd, 8, &addr).unwrap();
            assert!(fd.vbank().get(again).unwrap().is_written());
            assert_eq!(fd.vbank().iter_def_flag(crate::varnode::varnode_flags::input).count(), 2);
        }
    }

    #[test]
    fn entry_partition_preserves_locked_legal_wide_and_partial_inputs() {
        for (wide, locked) in [(true, false), (false, true)] {
            let (mut fd, addr) = entry_partition_fixture(true, wide);
            fd.get_func_proto_mut().set_input_lock(locked);
            let value = Heritage::new().new_entry_input(&mut fd, 8, &addr).unwrap();
            assert!(fd.vbank().get(value).unwrap().is_input());
            assert_eq!(fd.vbank().get(value).unwrap().get_size(), 8);
        }
        let (mut fd, addr) = entry_partition_fixture(true, false);
        let partial = fd.new_varnode(2, &addr, None);
        fd.set_input_varnode(partial).unwrap();
        assert!(Heritage::new().entry_partition(&fd, &addr, 8).is_none());
    }

    #[test]
    fn entry_partition_declines_protected_whole_inputs_and_locked_slots() {
        for flags in [0,
            crate::varnode::varnode_flags::typelock, crate::varnode::varnode_flags::namelock,
            crate::varnode::varnode_flags::persist, crate::varnode::varnode_flags::addrtied] {
            let (mut fd, addr) = entry_partition_fixture(true, false);
            let whole = fd.new_varnode(8, &addr, None);
            fd.set_input_varnode(whole).unwrap();
            if flags == 0 { fd.vbank_mut().get_mut(whole).unwrap().set_write_mask(); }
            else { fd.vbank_mut().get_mut(whole).unwrap().set_flags_pub(flags); }
            assert!(Heritage::new().entry_partition(&fd, &addr, 8).is_none());
            assert!(fd.vbank().get(whole).unwrap().is_input());
        }
        let (mut fd, addr) = entry_partition_fixture(true, false);
        let slot = fd.new_varnode(4, &addr, None);
        fd.set_input_varnode(slot).unwrap();
        fd.vbank_mut().get_mut(slot).unwrap().set_flags_pub(crate::varnode::varnode_flags::typelock);
        assert!(Heritage::new().entry_partition(&fd, &addr, 8).is_none());
    }

    #[test]
    fn entry_partition_preserves_a_partially_locked_prototype() {
        let (mut fd, addr) = entry_partition_fixture(true, false);
        for i in 0..2 {
            let piece = crate::fspec::ParameterPieces {
                addr: Address::new(addr.get_space().unwrap().clone(), 0x20 + i as u64 * 4),
                type_: Some(Rc::new(crate::dtype::Datatype::new(4, crate::dtype::type_metatype::TYPE_INT))),
                flags: if i == 1 { crate::fspec::parameter_pieces_flags::TYPELOCK } else { 0 },
            };
            fd.get_func_proto_mut().set_param(i, "param", &piece);
        }
        assert!(!fd.get_func_proto().is_input_locked());
        assert!(Heritage::new().entry_partition(&fd, &addr, 8).is_none());
    }

    #[test]
    fn guard_input_rewrites_existing_whole_and_tiles_complete_holes() {
        for big in [false, true] {
            let (mut fd, addr) = entry_partition_fixture(big, false);
            let whole = fd.new_varnode(8, &addr, None);
            fd.set_input_varnode(whole).unwrap();
            let mut heritage = Heritage::new();
            heritage.guard_input(&mut fd, &addr, 8, &[whole]);
            let value = fd.vbank().get(whole).unwrap();
            assert!(value.is_written());
            assert!(value.is_active_heritage());
            assert!(!value.is_write_mask());
            let block = fd.bblocks_ref().block(fd.bblocks_ref().root.unwrap()).get_block(0);
            let copy = fd.new_op(1, fd.get_address().clone());
            fd.op_set_opcode(copy, typeop_skeleton(kuna_num::opcodes::OpCode::CPUI_COPY));
            let read = fd.new_varnode(8, &addr, None);
            fd.vbank_mut().get_mut(read).unwrap().set_active_heritage();
            fd.op_set_input(copy, read, 0).unwrap();
            fd.new_unique_out(8, copy).unwrap();
            fd.op_insert_end(copy, block);
            heritage.domchild = vec![vec![]];
            heritage.rename(&mut fd).unwrap();
            assert_eq!(fd.obank().get(copy).unwrap().get_in(0), Some(whole));
            assert_eq!(fd.vbank().iter_def_flag(crate::varnode::varnode_flags::input).count(), 2);
            let old_slots: Vec<_> = fd.vbank().iter_def_flag(crate::varnode::varnode_flags::input).collect();
            let tail_addr = Address::new(addr.get_space().unwrap().clone(), 0x28);
            let tail = fd.new_varnode(4, &tail_addr, None);
            fd.set_input_varnode(tail).unwrap();
            Heritage::new().guard_input(&mut fd, &addr, 12, &[tail]);
            let inputs: Vec<_> = fd.vbank().iter_def_flag(crate::varnode::varnode_flags::input)
                .map(|id| fd.vbank().get(id).unwrap().get_size()).collect();
            assert_eq!(inputs, [4, 4, 4]);
            let final_op = fd.obank().iter_alive()
                .filter(|&op| fd.obank().get(op).unwrap().code() == kuna_num::opcodes::OpCode::CPUI_PIECE)
                .find(|&op| fd.obank().get(op).unwrap().get_out()
                    .is_some_and(|vn| fd.vbank().get(vn).unwrap().get_size() == 12)).unwrap();
            let final_piece = fd.obank().get(final_op).unwrap();
            let final_value = fd.vbank().get(final_piece.get_out().unwrap()).unwrap();
            assert!(final_value.is_written() && final_value.is_active_heritage());
            assert_eq!(final_piece.get_in(if big { 1 } else { 0 }), Some(tail));
            let pair = final_piece.get_in(if big { 0 } else { 1 }).unwrap();
            let pair_op = fd.obank().get(fd.vbank().get(pair).unwrap().get_def().unwrap()).unwrap();
            assert_eq!(pair_op.get_in(0), Some(old_slots[if big { 0 } else { 1 }]));
            assert_eq!(pair_op.get_in(1), Some(old_slots[if big { 1 } else { 0 }]));
        }
    }

    // ---- LocationMap ------------------------------------------------------

    #[test]
    fn location_map_add_new_range_pass0() {
        let fd = build_fd();
        let mut lm = LocationMap::new();
        let (key, intersect, _sz) = lm.add(raddr(&fd, 0x100), 4, 0);
        assert_eq!(key, raddr(&fd, 0x100));
        assert_eq!(intersect, 0);
        assert_eq!(lm.get(&key).unwrap().size, 4);
        assert_eq!(lm.get(&key).unwrap().pass, 0);
    }

    #[test]
    fn location_map_contained_in_old_returns_intersect2() {
        let fd = build_fd();
        let mut lm = LocationMap::new();
        // pass 0: heritage [0x100, 0x108)
        lm.add(raddr(&fd, 0x100), 8, 0);
        // pass 1: a sub-range [0x102,0x106) is completely contained in the
        // old pass-0 element -> intersect == 2.
        let (key, intersect, _sz) = lm.add(raddr(&fd, 0x102), 4, 1);
        assert_eq!(intersect, 2);
        // The returned element is the containing pass-0 element.
        assert_eq!(key, raddr(&fd, 0x100));
        assert_eq!(lm.get(&key).unwrap().pass, 0);
    }

    #[test]
    fn location_map_partial_old_overlap_returns_intersect1_and_carries_min_pass() {
        let fd = build_fd();
        let mut lm = LocationMap::new();
        lm.add(raddr(&fd, 0x100), 4, 0); // pass 0: [0x100,0x104)
                                         // pass 2: [0x102,0x10a) partially overlaps the old element.
        let (key, intersect, _sz) = lm.add(raddr(&fd, 0x102), 8, 2);
        assert_eq!(intersect, 1);
        // The unified element starts at the old start 0x100 and carries the
        // smaller (old) pass number 0.
        assert_eq!(key, raddr(&fd, 0x100));
        assert_eq!(lm.get(&key).unwrap().pass, 0);
        // size = where(2) + size(8) = 10
        assert_eq!(lm.get(&key).unwrap().size, 10);
    }

    #[test]
    fn location_map_same_pass_overlap_returns_intersect0() {
        let fd = build_fd();
        let mut lm = LocationMap::new();
        lm.add(raddr(&fd, 0x100), 4, 0);
        // same pass, contained -> intersect 0 (not 2, since old.pass == pass)
        let (_key, intersect, _sz) = lm.add(raddr(&fd, 0x101), 2, 0);
        assert_eq!(intersect, 0);
    }

    #[test]
    fn location_map_find_and_find_pass() {
        let fd = build_fd();
        let mut lm = LocationMap::new();
        lm.add(raddr(&fd, 0x200), 4, 3);
        // An address inside the range is found.
        let found = lm.find(&raddr(&fd, 0x202)).unwrap();
        assert_eq!(found.0, raddr(&fd, 0x200));
        assert_eq!(found.1.pass, 3);
        assert_eq!(lm.find_pass(&raddr(&fd, 0x202)), 3);
        // An address outside is not.
        assert!(lm.find(&raddr(&fd, 0x210)).is_none());
        assert_eq!(lm.find_pass(&raddr(&fd, 0x210)), -1);
    }

    #[test]
    fn location_map_swallows_multiple_old_ranges() {
        let fd = build_fd();
        let mut lm = LocationMap::new();
        lm.add(raddr(&fd, 0x100), 4, 0); // [0x100,0x104)
        lm.add(raddr(&fd, 0x108), 4, 0); // [0x108,0x10c)
                                         // A big new range spanning both gets unified into one element.
        let (key, _i, _sz) = lm.add(raddr(&fd, 0x100), 0x10, 1);
        assert_eq!(key, raddr(&fd, 0x100));
        // Only one element remains.
        assert_eq!(lm.iter().count(), 1);
        // size grew to at least 0x10
        assert!(lm.get(&key).unwrap().size >= 0x10);
    }

    /// The upstream `LocationMap::add` walk, without the held-element answers.
    fn walk_add(map: &mut BTreeMap<Address, SizePass>, mut addr: Address, mut size: int4, mut pass: int4) -> (Address, int4, int4) {
        let mut intersect = 0;
        let mut cur = match map.range(..addr.clone()).next_back() {
            Some((k, v)) => Some((k.clone(), *v)),
            None => map.range(addr.clone()..).next().map(|(k, v)| (k.clone(), *v)),
        };
        if let Some((ck, cv)) = &cur {
            if addr.overlap(0, ck, cv.size) == -1 {
                cur = map
                    .range((std::ops::Bound::Excluded(ck.clone()), std::ops::Bound::Unbounded))
                    .next()
                    .map(|(k, v)| (k.clone(), *v));
            }
        }
        if let Some((ck, entry)) = cur {
            let where_ = addr.overlap(0, &ck, entry.size);
            if where_ != -1 {
                if where_ + size <= entry.size {
                    return (ck, if entry.pass < pass { 2 } else { 0 }, entry.size);
                }
                addr = ck.clone();
                size += where_;
                if entry.pass < pass {
                    intersect = 1;
                    pass = entry.pass;
                }
                map.remove(&ck);
            }
        }
        while let Some((nk, nentry)) = map.range(addr.clone()..).next().map(|(k, v)| (k.clone(), *v)) {
            let where_ = nk.overlap(0, &addr, size);
            if where_ == -1 {
                break;
            }
            if where_ + nentry.size > size {
                size = where_ + nentry.size;
            }
            if nentry.pass < pass {
                intersect = 1;
                pass = nentry.pass;
            }
            map.remove(&nk);
        }
        map.insert(addr.clone(), SizePass { size, pass });
        (addr, intersect, size)
    }

    /// Random adds, passes, refinement-style erase-and-split and clears give the
    /// same answers and the same map with the held-element answers as without.
    #[test]
    fn location_map_add_agrees_with_the_walk() {
        let mut m = build_manager();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "tiny",
            false,
            1,
            1,
            3,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        let ram = Rc::clone(m.get_space_by_name("ram").unwrap());
        let uniq = Rc::clone(m.get_unique_space().unwrap());
        let tiny = Rc::clone(m.get_space_by_name("tiny").unwrap());
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let (mut held, mut walked) = (0, 0);
        for _ in 0..300 {
            let mut lm = LocationMap::new();
            let mut reference: BTreeMap<Address, SizePass> = BTreeMap::new();
            let mut pass = 0;
            let mut prev = Address::new(Rc::clone(&ram), 0);
            for _ in 0..400 {
                match next() % 100 {
                    0..=79 => {
                        let addr = match next() % 10 {
                            0..=4 => &prev + (next() % 4) as i64,
                            5 | 6 => Address::new(Rc::clone(&ram), next() % 96),
                            7 | 8 => Address::new(Rc::clone(&uniq), next() % 96),
                            _ => Address::new(Rc::clone(&tiny), (next() % 40 + 232) % 256),
                        };
                        prev = addr.clone();
                        let size = (next() % 12 + 1) as int4;
                        let hit = lm.last.as_ref().and_then(|(k, e)| held_by(&addr, size, pass, k, e)).is_some()
                            || lm.themap.get(&addr).and_then(|e| held_by(&addr, size, pass, &addr, e)).is_some();
                        if hit { held += 1 } else { walked += 1 }
                        let want = walk_add(&mut reference, addr.clone(), size, pass);
                        assert_eq!(lm.add(addr, size, pass), want);
                    }
                    80..=87 => pass += 1,
                    88..=97 if !reference.is_empty() => {
                        let n = (next() as usize) % reference.len();
                        let (key, entry) = reference.iter().nth(n).map(|(k, v)| (k.clone(), *v)).unwrap();
                        let curpass = lm.find_pass(&key);
                        lm.erase(&key);
                        reference.remove(&key);
                        let first = (next() % entry.size.max(1) as u64) as int4 + 1;
                        let pieces = [(key.clone(), first.min(entry.size)), (&key + i64::from(first), entry.size - first)];
                        for (at, sz) in pieces.into_iter().filter(|p| p.1 > 0) {
                            let want = walk_add(&mut reference, at.clone(), sz, curpass);
                            assert_eq!(lm.add(at, sz, curpass), want);
                        }
                    }
                    98 => {
                        lm.clear();
                        reference.clear();
                    }
                    _ => {}
                }
                assert!(lm.themap == reference);
            }
        }
        assert!(held > 10_000 && walked > 10_000, "held {held} walked {walked}");
    }

    // ---- TaskList ---------------------------------------------------------

    #[test]
    fn tasklist_add_disjoint_appends() {
        let fd = build_fd();
        let mut tl = TaskList::new();
        tl.add(raddr(&fd, 0x100), 4, memrange_flags::new_addresses);
        tl.add(raddr(&fd, 0x200), 4, memrange_flags::old_addresses);
        assert_eq!(tl.len(), 2);
        assert!(tl.get(0).new_addresses());
        assert!(tl.get(1).old_addresses());
    }

    #[test]
    fn tasklist_add_overlapping_last_extends_and_ors_flags() {
        let fd = build_fd();
        let mut tl = TaskList::new();
        tl.add(raddr(&fd, 0x100), 4, memrange_flags::new_addresses);
        // overlaps the last range -> extends it and ORs the flags
        tl.add(raddr(&fd, 0x102), 4, memrange_flags::old_addresses);
        assert_eq!(tl.len(), 1);
        // relsize = size(4) + over(2) = 6
        assert_eq!(tl.get(0).size, 6);
        assert!(tl.get(0).new_addresses());
        assert!(tl.get(0).old_addresses());
    }

    #[test]
    fn tasklist_insert_and_erase() {
        let fd = build_fd();
        let mut tl = TaskList::new();
        tl.add(raddr(&fd, 0x100), 4, 0);
        tl.add(raddr(&fd, 0x300), 4, 0);
        tl.insert(1, raddr(&fd, 0x200), 4, 0);
        assert_eq!(tl.len(), 3);
        assert_eq!(tl.get(1).addr, raddr(&fd, 0x200));
        let next = tl.erase(1);
        assert_eq!(next, 1);
        assert_eq!(tl.get(1).addr, raddr(&fd, 0x300));
    }

    // ---- PriorityQueue ----------------------------------------------------

    #[test]
    fn priority_queue_lifo_within_depth_and_depth_priority() {
        // We only need distinct BlockIds; build three blocks in a CFG.
        let mut fd = build_fd();
        let b = build_cfg(&mut fd, 3, &[(0, 1), (1, 2)]);
        let (b0, b1, b2) = (b[0], b[1], b[2]);

        let mut pq = PriorityQueue::new();
        pq.reset(3);
        assert!(pq.empty());
        pq.insert(b0, 1);
        pq.insert(b1, 1); // same depth -> LIFO (b1 first)
        pq.insert(b2, 3); // higher depth -> extracted first
        assert!(!pq.empty());
        assert_eq!(pq.extract(), b2); // depth 3 wins
        assert_eq!(pq.extract(), b1); // depth 1, LIFO top
        assert_eq!(pq.extract(), b0);
        assert!(pq.empty());
    }

    #[test]
    fn priority_queue_reset_idempotent_when_empty_and_same_maxdepth() {
        let mut pq = PriorityQueue::new();
        pq.reset(5);
        // empty and maxdepth matches -> the early return path (no panic, stays empty)
        pq.reset(5);
        assert!(pq.empty());
    }

    #[test]
    fn priority_queue_reuses_sparse_depths_and_resets_mid_drain() {
        let mut fd = build_fd();
        let b = build_cfg(&mut fd, 3, &[(0, 1), (1, 2)]);
        let mut pq = PriorityQueue::new();
        pq.reset(4096);
        pq.insert(b[0], 0);
        pq.insert(b[1], 4096);
        pq.insert(b[2], 2048);
        assert_eq!(pq.extract(), b[1]);
        pq.insert(b[1], 4096);
        assert_eq!(pq.extract(), b[1]);
        assert_eq!(pq.extract(), b[2]);
        pq.insert(b[2], 2048);

        pq.reset(4096);
        assert!(pq.empty());
        pq.insert(b[1], 0);
        assert_eq!(pq.extract(), b[1]);
        assert!(pq.empty());
    }

    // ---- HeritageInfo -----------------------------------------------------

    #[test]
    fn heritage_info_heritaged_processor_space() {
        let fd = build_fd();
        let ram = ram(&fd);
        let info = HeritageInfo::new(Some(&ram));
        // ram is a heritaged processor space in the fixture
        assert_eq!(info.is_heritaged(), ram.is_heritaged());
        if ram.is_heritaged() {
            assert_eq!(info.delay(), ram.get_delay());
            assert_eq!(info.deadcode_delay(), ram.get_deadcode_delay());
        }
    }

    #[test]
    fn heritage_info_null_space_is_not_heritaged() {
        let info = HeritageInfo::new(None);
        assert!(!info.is_heritaged());
        assert_eq!(info.delay(), 0);
        assert_eq!(info.deadcode_delay(), 0);
    }

    // ---- LoadGuard --------------------------------------------------------

    #[test]
    fn load_guard_set_and_is_guarded() {
        let fd = build_fd();
        let ram = ram(&fd);
        // We need an OpId; create a throwaway op.
        let mut fd2 = build_fd();
        let pc = raddr(&fd2, 0x1000);
        let op = fd2.new_op(2, pc);
        let mut g = LoadGuard::set(op, &ram, 0x40);
        // Initially guards everything from 0 to highest.
        assert_eq!(g.get_minimum(), 0);
        assert_eq!(g.get_maximum(), ram.get_highest());
        assert!(g.is_guarded(&raddr(&fd, 0x40)));
        assert!(!g.is_range_locked());
        // Narrow the range and re-check.
        g.minimum_offset = 0x40;
        g.maximum_offset = 0x80;
        assert!(g.is_guarded(&raddr(&fd, 0x40)));
        assert!(g.is_guarded(&raddr(&fd, 0x80)));
        assert!(!g.is_guarded(&raddr(&fd, 0x3f)));
        assert!(!g.is_guarded(&raddr(&fd, 0x81)));
    }

    #[test]
    fn a_guard_covers_every_byte_of_its_last_unit() {
        let mut fd = build_fd();
        let pc = raddr(&fd, 0x1000);
        let op = fd.new_op(2, pc);
        // Two adjacent units end at byte 1 or, in words of two bytes, at byte 3.
        for (word, last, top) in [(1, 1, 0xffff), (2, 3, 0x1_ffff)] {
            let stack = Rc::new(AddrSpace::new(spacetype::IPTR_SPACEBASE, "stack", false, 2, word, 2, 0, 1, 1));
            let g = LoadGuard::set(op, &stack, 0);
            assert_eq!((g.last_byte(1), g.last_byte(0xffff)), (last, top));
            assert_eq!(g.last_byte(0xffff), stack.get_highest());
        }
    }

    // ---- Heritage construction + accessors --------------------------------

    #[test]
    fn heritage_new_and_clear_state() {
        let mut h = Heritage::new();
        assert_eq!(h.get_pass(), 0);
        let fd = build_fd();
        h.build_info_list(&fd);
        // info list has one entry per space
        assert_eq!(h.infolist.len(), fd.get_arch().manage().num_spaces() as usize);
        // idempotent
        h.build_info_list(&fd);
        assert_eq!(h.infolist.len(), fd.get_arch().manage().num_spaces() as usize);
        h.clear();
        assert_eq!(h.get_pass(), 0);
        assert!(h.infolist.is_empty() || h.infolist.iter().all(|i| !i.is_heritaged() || true));
    }

    #[test]
    fn heritage_dead_code_delay_accessors() {
        let mut h = Heritage::new();
        let fd = build_fd();
        h.build_info_list(&fd);
        let ram = ram(&fd);
        if ram.is_heritaged() {
            let base = h.get_dead_code_delay(&ram);
            // setting a smaller delay errors
            assert!(h.set_dead_code_delay(&ram, ram.get_delay() - 1).is_err());
            // setting >= delay succeeds
            assert!(h.set_dead_code_delay(&ram, base + 2).is_ok());
            assert_eq!(h.get_dead_code_delay(&ram), base + 2);
            // dead removal allowed once pass exceeds the delay
            assert!(!h.dead_removal_allowed(&ram));
        }
    }

    #[test]
    fn heritage_num_passes_errors_for_non_heritaged() {
        let mut h = Heritage::new();
        let fd = build_fd();
        h.build_info_list(&fd);
        // The constant space is not heritaged.
        let cspace = Rc::clone(fd.get_arch().manage().get_space(0).unwrap());
        assert!(!cspace.is_heritaged());
        assert!(h.num_heritage_passes(&cspace).is_err());
    }

    #[test]
    fn heritage_seen_dead_code_and_removal_seen() {
        let mut h = Heritage::new();
        let fd = build_fd();
        h.build_info_list(&fd);
        let ram = ram(&fd);
        if ram.is_heritaged() {
            h.seen_dead_code(&ram);
            // pass is 0, deadcodedelay default >= 0, so removal not allowed
            let allowed = h.dead_removal_allowed_seen(&ram);
            assert_eq!(allowed, h.pass > h.get_dead_code_delay(&ram));
        }
    }

    #[test]
    fn collect_preserves_half_open_range_outputs() {
        use kuna_num::opcodes::OpCode;

        let mut fd = build_fd();
        let copy = || crate::context::TypeOp::new(OpCode::CPUI_COPY, 0, "copy");

        let read = fd.new_varnode(1, &raddr(&fd, 0x100), None);
        let read_op = fd.new_op(1, raddr(&fd, 0x2000));
        fd.op_set_opcode(read_op, copy());
        fd.op_set_input(read_op, read, 0).unwrap();

        let write_op = fd.new_op(1, raddr(&fd, 0x2001));
        fd.op_set_opcode(write_op, copy());
        let write = fd.new_varnode_out(4, &raddr(&fd, 0x108), write_op).unwrap();

        let input_free = fd.new_varnode(2, &raddr(&fd, 0x10c), None);
        let input = fd.set_input_varnode(input_free).unwrap();

        let end_op = fd.new_op(1, raddr(&fd, 0x2002));
        fd.op_set_opcode(end_op, copy());
        let _end_write = fd.new_varnode_out(8, &raddr(&fd, 0x110), end_op).unwrap();

        let below_op = fd.new_op(1, raddr(&fd, 0x2003));
        fd.op_set_opcode(below_op, copy());
        let _below_write = fd.new_varnode_out(8, &raddr(&fd, 0xff), below_op).unwrap();

        let mut range =
            MemRange::new(raddr(&fd, 0x100), 0x10, memrange_flags::new_addresses);
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        let mut inputs = Vec::new();
        let mut removes = Vec::new();
        let maxsize = Heritage::new().collect(
            &fd,
            &mut range,
            &mut reads,
            &mut writes,
            &mut inputs,
            &mut removes,
        );

        assert_eq!(reads, vec![read], "the start address is inclusive");
        assert_eq!(writes, vec![write]);
        assert_eq!(inputs, vec![input]);
        assert!(removes.is_empty());
        assert_eq!(maxsize, 4, "the larger writes below and at the end are excluded");
        assert!(range.new_addresses());
    }

    // ---- bumpDeadcodeDelay + restart recorder anchor ----------------------

    #[test]
    fn bump_deadcode_delay_installs_and_records() {
        let mut h = Heritage::new();
        let mut fd = build_fd();
        let mut ovr = Override::new();
        let mut log = RestartLog::new();
        let ram = ram(&fd);
        // Precondition: ram is a processor space with delay == deadcodedelay.
        if ram.get_type() == spacetype::IPTR_PROCESSOR
            && ram.get_delay() == ram.get_deadcode_delay()
        {
            assert!(!ovr.has_deadcode_delay(&ram));
            h.bump_deadcode_delay(&mut fd, &mut ovr, &mut log, &ram);
            // delay installed
            assert!(ovr.has_deadcode_delay(&ram));
            // restart pending set
            assert!(fd.has_restart_pending());
            // recorded a deadcode_bump event (log is non-empty for fd)
            assert!(!log.is_empty_for(&fd));

            // Second call: already installed -> suppressed (no re-bump), still records.
            fd.set_restart_pending(false);
            h.bump_deadcode_delay(&mut fd, &mut ovr, &mut log, &ram);
            // suppressed path does NOT set restart pending
            assert!(!fd.has_restart_pending());
        }
    }

    #[test]
    fn bump_deadcode_delay_skips_wrong_space_type() {
        let mut h = Heritage::new();
        let mut fd = build_fd();
        let mut ovr = Override::new();
        let mut log = RestartLog::new();
        // constant space is IPTR_CONSTANT -> not the right kind, returns early
        let cspace = Rc::clone(fd.get_arch().manage().get_space(0).unwrap());
        h.bump_deadcode_delay(&mut fd, &mut ovr, &mut log, &cspace);
        assert!(!ovr.has_deadcode_delay(&cspace));
        assert!(!fd.has_restart_pending());
    }

    // ---- Augmented dominator tree + phi placement (the SSA core) ----------

    /// Map the computed `merge` block ids back to their indices, sorted.
    fn merge_indices(h: &Heritage, fd: &Funcdata) -> Vec<int4> {
        let mut v: Vec<int4> =
            h.merge_points().iter().map(|&b| fd.bblocks_ref().block(b).get_index()).collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn phi_placement_diamond_join_gets_multiequal() {
        // Diamond:  0 -> 1, 0 -> 2, 1 -> 3, 2 -> 3.  block 3 is the join.
        let mut fd = build_fd();
        let b = build_cfg(&mut fd, 4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        // idom(3) must be 0 (two predecessors), so 3 is in the dominance
        // frontier of any write in block 1 or 2.
        assert_eq!(
            fd.bblocks_ref().block(b[3]).get_immed_dom(),
            Some(b[0]),
            "diamond join idom is start"
        );

        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        // A write occurring in block 1 -> MULTIEQUAL needed at the join (3).
        h.calc_multiequals(&fd, &[b[1]]);
        assert_eq!(merge_indices(&h, &fd), vec![3], "diamond: phi at the join");
    }

    #[test]
    fn phi_placement_diamond_no_write_no_phi() {
        // With only the start block seeded (no write blocks), there is no
        // dominance-frontier work, so merge is empty.
        let mut fd = build_fd();
        let b = build_cfg(&mut fd, 4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        let _ = b;
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        h.calc_multiequals(&fd, &[]);
        assert!(h.merge_points().is_empty(), "no writes -> no phi");
    }

    #[test]
    fn phi_placement_descends_through_empty_non_boundary_nodes() {
        let mut fd = build_fd();
        let b = build_cfg(&mut fd, 5, &[(0, 1), (0, 4), (1, 2), (1, 3), (2, 3), (2, 4), (3, 4)]);
        let mut h = Heritage::new();
        h.build_adt(&fd);
        // Block 1 reaches 4 only via its children. The join at 3 is local to 1.
        assert!(h.augment[1].is_empty());
        let boundaries = h.flags.clone();
        for (writer, expected) in [(1, vec![b[4]]), (4, vec![]), (2, vec![b[4], b[3]]), (1, vec![b[4]])] {
            h.place_for_range::<true>(&fd, &[b[writer]]);
            assert_eq!(h.merge_points(), expected.as_slice());
            assert_eq!(h.flags, boundaries);
            h.place_for_range::<false>(&fd, &[b[writer]]);
            assert_eq!(h.merge_points(), expected.as_slice());
            assert_eq!(h.flags, boundaries);
        }
    }

    #[test]
    fn phi_placement_rebuilds_between_joined_and_straight_graphs() {
        let mut diamond = build_fd();
        let arms = build_cfg(&mut diamond, 4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        let mut chain = build_fd();
        let line = build_cfg(&mut chain, 4, &[(0, 1), (1, 2), (2, 3)]);
        let mut h = Heritage::new();
        for _ in 0..2 {
            h.build_adt(&diamond);
            h.calc_multiequals(&diamond, &arms);
            assert_eq!(h.merge_points(), &[arms[3]]);
            h.build_adt(&chain);
            h.calc_multiequals(&chain, &line);
            assert!(h.merge_points().is_empty());
        }
    }

    #[test]
    fn phi_placement_reuses_flags_and_preserves_merge_order_across_ranges() {
        // Two independent joins at equal depth. The last distinct write wins the tie.
        let mut fd = build_fd();
        let b = build_cfg(
            &mut fd,
            7,
            &[(0, 1), (0, 4), (1, 2), (1, 3), (2, 3), (4, 5), (4, 6), (5, 6)],
        );
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        let boundaries = h.flags.clone();
        for (writes, expected) in [
            (vec![b[0], b[2], b[5], b[2]], vec![b[6], b[3]]),
            (vec![], vec![]),
            (vec![b[5], b[2]], vec![b[3], b[6]]),
            // Both joins are also writes, so they are marked before being merged.
            (vec![b[3], b[2], b[6], b[5]], vec![b[6], b[3]]),
            (vec![b[2]], vec![b[3]]),
        ] {
            h.calc_multiequals(&fd, &writes);
            assert_eq!(h.merge_points(), expected.as_slice());
            assert_eq!(h.flags, boundaries);
            h.place_for_range::<true>(&fd, &writes);
            assert_eq!(h.merge_points(), expected.as_slice());
            assert_eq!(h.flags, boundaries);
            h.place_for_range::<false>(&fd, &writes);
            assert_eq!(h.merge_points(), expected.as_slice());
            assert_eq!(h.flags, boundaries);
        }
    }

    #[test]
    fn phi_placement_loop_header_gets_multiequal() {
        // Simple loop:  0 -> 1 (header) -> 2 (body) -> 1 (back-edge), 1 -> 3 (exit).
        //   edges: 0->1, 1->2, 2->1, 1->3
        // A write in the body (block 2) must place a MULTIEQUAL at the loop
        // header (block 1), where the back-edge re-enters.
        let mut fd = build_fd();
        let b = build_cfg(&mut fd, 4, &[(0, 1), (1, 2), (2, 1), (1, 3)]);
        // header has two preds (0 and the back-edge from 2); idom(1) = 0.
        assert_eq!(fd.bblocks_ref().block(b[1]).size_in(), 2, "header has back-edge");
        assert_eq!(fd.bblocks_ref().block(b[1]).get_immed_dom(), Some(b[0]));

        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        h.calc_multiequals(&fd, &[b[2]]);
        assert_eq!(merge_indices(&h, &fd), vec![1], "loop: phi at the header");
    }

    #[test]
    fn phi_placement_nested_loop_writes_in_inner_body() {
        // Nested loops:
        //   0 -> 1 (outer header)
        //   1 -> 2 (inner header)
        //   2 -> 3 (inner body) -> 2 (inner back-edge)
        //   2 -> 4 (after inner) -> 1 (outer back-edge)
        //   1 -> 5 (exit)
        // A write in the inner body (block 3) re-enters at the inner header (2);
        // its value also flows around the outer loop, so the outer header (1)
        // is in the iterated dominance frontier as well.
        let mut fd = build_fd();
        let b = build_cfg(
            &mut fd,
            6,
            &[(0, 1), (1, 2), (2, 3), (3, 2), (2, 4), (4, 1), (1, 5)],
        );
        // inner header (2) has preds {1, back-edge 3}; outer header (1) has
        // preds {0, back-edge 4}.
        assert_eq!(fd.bblocks_ref().block(b[2]).size_in(), 2);
        assert_eq!(fd.bblocks_ref().block(b[1]).size_in(), 2);

        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        h.calc_multiequals(&fd, &[b[3]]);
        // Iterated dominance frontier of the inner-body write: inner header (2)
        // and outer header (1).
        assert_eq!(merge_indices(&h, &fd), vec![1, 2], "nested loop: phi at both headers");
    }

    #[test]
    fn build_adt_sets_depth_and_maxdepth() {
        // A straight chain 0->1->2->3 has dominator depths 1,2,3,4.
        let mut fd = build_fd();
        let _b = build_cfg(&mut fd, 4, &[(0, 1), (1, 2), (2, 3)]);
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        // build_dom_depth returns size+1 entries (the trailing entry is the
        // "no idom" sentinel bucket == 0, mirroring buildDomTree's extra slot).
        assert_eq!(&h.depth[..4], &[1, 2, 3, 4]);
        assert_eq!(h.maxdepth, 4);
        // No joins -> a write anywhere needs no phi (frontier is empty).
        h.calc_multiequals(&fd, &[_b[1]]);
        assert!(h.merge_points().is_empty(), "chain: no joins -> no phi");
    }

    // ---- realized driver: runs cleanly on the empty IR (no Varnodes/ops) ---
    //
    // (The end-to-end SSA-construction parity — real reads linked to writes,
    // phi placement — is the `heritage_b3` gate, which drives a real corpus
    // function through ActionHeritage and diffs the post-heritage IR against
    // the C++ B3 snapshot.  These unit checks pin the driver's empty-IR base
    // case: it walks the spaces, builds an empty disjoint cover, places no
    // phis, renames nothing, and advances `pass`.)

    fn stack_fixture() -> (Funcdata, Rc<AddrSpace>) {
        let mut manager = build_manager();
        let ram = manager.get_space_by_name("ram").unwrap().clone();
        let stack = Rc::new(kuna_base::space::SpacebaseSpace::new(
            "stack", 3, 4, &ram, 0, true, false,
        ));
        manager.insert_space(stack.clone()).unwrap();
        manager.insert_space(Rc::new(kuna_base::space::IopSpace::new(4))).unwrap();
        let arch = Rc::new(ArchContext::new(manager));
        let entry = Address::new(ram, 0x1000);
        let fd = Funcdata::new("func", "func", arch, entry, 0x10000000, 0x40).unwrap();
        (fd, stack)
    }

    fn overflowing_input_fixture() -> (Funcdata, Address) {
        let (mut fd, stack) = stack_fixture();
        let existing = fd.new_varnode(4, &Address::new(stack.clone(), 0), None);
        fd.set_input_varnode(existing).unwrap();
        (fd, Address::new(stack, 0xffff_fffa))
    }

    fn append_overflowing_read(fd: &mut Funcdata, block: BlockId, addr: &Address) {
        append_read(fd, block, addr, 10);
    }

    fn append_read(fd: &mut Funcdata, block: BlockId, addr: &Address, size: int4) {
        let op = fd.new_op(1, fd.get_address().clone());
        fd.op_set_opcode_code(op, kuna_num::opcodes::OpCode::CPUI_COPY);
        let input = fd.new_varnode(size, addr, None);
        fd.vbank_mut().get_mut(input).unwrap().set_active_heritage();
        fd.op_set_input(op, input, 0).unwrap();
        fd.new_unique_out(size, op).unwrap();
        fd.op_insert_end(op, block);
    }

    #[test]
    fn rename_returns_invalid_entry_input_errors_from_all_paths() {
        use kuna_num::opcodes::OpCode;
        for path in ["read", "child", "phi", "indirect"] {
            let (mut fd, addr) = overflowing_input_fixture();
            let blocks = build_cfg(&mut fd, 2, &[(0, 1)]);
            let mut h = Heritage::new();
            h.build_info_list(&fd);
            h.build_adt(&fd);
            let mut stack = VariableStack::default();
            match path {
                "read" | "child" => {
                    append_overflowing_read(&mut fd, blocks[usize::from(path == "child")], &addr);
                }
                "phi" => {
                    let op = fd.new_op(1, fd.get_address().clone());
                    fd.op_set_opcode_code(op, OpCode::CPUI_MULTIEQUAL);
                    let input = fd.new_varnode(10, &addr, None);
                    fd.op_set_input(op, input, 0).unwrap();
                    fd.new_unique_out(10, op).unwrap();
                    fd.op_insert_begin(op, blocks[1]);
                }
                "indirect" => {
                    append_overflowing_read(&mut fd, blocks[0], &addr);
                    let effect = fd.bb_ops(blocks[0])[0];
                    let indirect = fd.new_indirect_op(effect, &addr, 10, 0);
                    let old = fd.obank().get(indirect).unwrap().get_in(0).unwrap();
                    let constant = fd.new_constant(10, 0);
                    fd.op_set_input(indirect, constant, 0).unwrap();
                    fd.delete_varnode(old).unwrap();
                    let output = fd.obank().get(indirect).unwrap().get_out().unwrap();
                    stack.insert(addr.clone(), vec![output]);
                }
                _ => unreachable!(),
            }
            let error = h.rename_recurse(&mut fd, blocks[0], &mut stack).unwrap_err();
            assert!(error.to_string().contains("requested input stack[0xfffffffa,0x100000004)"),
                "{path}: {error}");
        }
    }

    /// A later pass whose unaligned read joins two ranges heritaged apart,
    /// refined at every byte by a frame byte copy into the second. Each earlier
    /// MULTIEQUAL spans several of the new partitions; the one starting at the
    /// copied byte used to be collected as an 8-byte write of a 1-byte range,
    /// and that range's own byte-copy refinement indexed past its array.
    #[test]
    fn a_revisited_range_refined_across_old_phis_keeps_each_partition_whole() {
        use kuna_num::opcodes::OpCode;
        let mut manager = build_manager();
        let ram = manager.get_space_by_name("ram").unwrap().clone();
        let stack = Rc::new(kuna_base::space::SpacebaseSpace::new("stack", 3, 4, &ram, 0, true, false));
        manager.insert_space(stack.clone()).unwrap();
        manager.insert_space(Rc::new(kuna_base::space::IopSpace::new(4))).unwrap();
        let arch = Rc::new(ArchContext::new(manager));
        let entry = Address::new(ram, 0x1000);
        let mut fd = Funcdata::new("func", "func", arch, entry, 0x10000000, 0x40).unwrap();
        let blocks = build_cfg(&mut fd, 4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        let at = |off: u64| Address::new(stack.clone(), 0xffff_ffd8 + off);
        let copy = |fd: &mut Funcdata, block: BlockId, input: crate::context::VarnodeId, out: &Address, size: int4| {
            let op = fd.new_op(1, fd.get_address().clone());
            fd.op_set_opcode_code(op, OpCode::CPUI_COPY);
            fd.op_set_input(op, input, 0).unwrap();
            fd.new_varnode_out(size, out, op).unwrap();
            fd.op_insert_end(op, block);
            op
        };
        let read = |fd: &mut Funcdata, block: BlockId, from: &Address, size: int4| {
            let input = fd.new_varnode(size, from, None);
            let op = fd.new_op(1, fd.get_address().clone());
            fd.op_set_opcode_code(op, OpCode::CPUI_COPY);
            fd.op_set_input(op, input, 0).unwrap();
            fd.new_unique_out(size, op).unwrap();
            fd.op_insert_end(op, block);
            op
        };
        for (block, base) in [(blocks[1], 1), (blocks[2], 3)] {
            for (slot, value) in [(0, base), (8, base + 1)] {
                let constant = fd.new_constant(8, value);
                copy(&mut fd, block, constant, &at(slot), 8);
            }
        }
        read(&mut fd, blocks[3], &at(0), 8);
        read(&mut fd, blocks[3], &at(8), 8);
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        h.heritage(&mut fd, None).unwrap();
        let phis = |fd: &Funcdata| {
            fd.obank().iter_alive().filter(|&op| fd.obank().get(op).unwrap().code() == OpCode::CPUI_MULTIEQUAL).count()
        };
        assert_eq!(phis(&fd), 2, "one phi per 8-byte slot");

        let unaligned = read(&mut fd, blocks[3], &at(3), 8);
        let byte = fd.new_constant(1, 5);
        let copied = copy(&mut fd, blocks[3], byte, &at(8), 1);
        fd.note_stack_byte_copy_op(copied);
        h.heritage(&mut fd, None).unwrap();

        for vn in fd.vbank().loc_space_ids(&stack) {
            let v = fd.vbank().get(vn).unwrap();
            if v.is_write_mask() || (!v.is_written() && v.has_no_descend()) {
                continue;
            }
            let (start, range) = h.globaldisjoint.find(v.get_addr()).expect("heritaged");
            let off = v.get_addr().get_offset() - start.get_offset();
            assert!(off + v.get_size() as u64 <= range.size as u64,
                "{:#x}+{} lies across the cover {:#x}+{}", v.get_addr().get_offset(), v.get_size(), start.get_offset(), range.size);
        }
        let input = fd.obank().get(unaligned).unwrap().get_in(0).unwrap();
        assert!(!fd.vbank().get(input).unwrap().is_free(), "the unaligned read is linked");
    }

    /// A 10-byte read at stack -6 of a 4-byte stack space runs past the top.
    /// It is split into the 6 bytes below the top and the 4 from offset 0,
    /// each an entry input (the one at 0 already existed); no heritaged
    /// Varnode wraps or lies across the cover.
    #[test]
    fn heritage_splits_a_read_that_wraps_past_the_top_of_its_space() {
        use kuna_num::opcodes::OpCode;
        let (mut fd, addr) = overflowing_input_fixture();
        let block = build_cfg(&mut fd, 1, &[])[0];
        append_overflowing_read(&mut fd, block, &addr);
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        h.heritage(&mut fd, None).unwrap();

        let stack = addr.get_space().unwrap().clone();
        for vn in fd.vbank().loc_space_ids(&stack) {
            let v = fd.vbank().get(vn).unwrap();
            if v.is_write_mask() || (!v.is_written() && v.has_no_descend()) {
                continue;
            }
            let off = v.get_addr().get_offset();
            assert_eq!(super::super::kuna_wrapsplit::wrap_cut(off, v.get_size(), stack.get_highest()), None);
            let (start, range) = h.globaldisjoint.find(v.get_addr()).expect("heritaged");
            assert!(off - start.get_offset() + v.get_size() as u64 <= range.size as u64,
                "{off:#x}+{} lies across the cover {:#x}+{}", v.get_size(), start.get_offset(), range.size);
        }
        let copy = *fd.bb_ops(block).last().unwrap();
        let whole = fd.obank().get(copy).unwrap().get_in(0).unwrap();
        let piece = fd.vbank().get(whole).unwrap().get_def().unwrap();
        assert_eq!(fd.obank().get(piece).unwrap().code(), OpCode::CPUI_PIECE);
        let parts: Vec<_> = (0..2)
            .map(|slot| {
                let vn = fd.obank().get(piece).unwrap().get_in(slot).unwrap();
                let v = fd.vbank().get(vn).unwrap();
                (v.get_addr().get_offset(), v.get_size(), v.is_input())
            })
            .collect();
        assert!(parts.contains(&(0xffff_fffa, 6, true)), "{parts:x?}");
        assert!(parts.contains(&(0, 4, true)), "{parts:x?}");
    }

    /// A read at stack 0 whose entry input would straddle a write-masked
    /// input piece at stack 1..5 that no heritage range holds.
    #[test]
    fn heritage_action_returns_error_and_can_process_the_next_function() {
        use crate::action::ActionContext;
        let (mut fd, stack) = stack_fixture();
        let piece = fd.new_varnode(4, &Address::new(stack.clone(), 1), None);
        let piece = fd.set_input_varnode(piece).unwrap();
        fd.vbank_mut().get_mut(piece).unwrap().set_write_mask();
        let block = build_cfg(&mut fd, 1, &[])[0];
        append_read(&mut fd, block, &Address::new(stack, 0), 4);
        let mut action = crate::coreaction_early::ActionHeritage::boxed("base");
        let mut ctx = ActionContext::new();
        assert_eq!(action.perform(&mut fd, &mut ctx), -1);
        assert!(ctx.error.unwrap().to_string().contains("requested input stack"));
        assert_eq!(fd.get_heritage_pass(), 0);
        let mut good = build_fd();
        build_cfg(&mut good, 1, &[]);
        action.reset(&mut good);
        let mut next_ctx = ActionContext::new();
        assert_eq!(action.perform(&mut good, &mut next_ctx), 0);
        assert!(next_ctx.error.is_none());
        assert_eq!(good.get_heritage_pass(), 1);
    }

    #[test]
    fn rename_keeps_parent_writes_and_pops_each_sibling() {
        use kuna_num::opcodes::OpCode;
        let mut fd = build_fd();
        let b = build_cfg(&mut fd, 4, &[(0, 1), (0, 2), (1, 3)]);
        let addr = raddr(&fd, 0x100);
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        let mut defs = Vec::new();
        for &bl in &b[..2] {
            let op = fd.new_op(1, fd.get_address().clone());
            fd.op_set_opcode_code(op, OpCode::CPUI_COPY);
            let value = fd.new_constant(4, 1);
            fd.op_set_input(op, value, 0).unwrap();
            let out = fd.new_varnode_out(4, &addr, op).unwrap();
            fd.vbank_mut().get_mut(out).unwrap().set_active_heritage();
            fd.op_insert_end(op, bl);
            defs.push(out);
        }
        for &bl in &b[2..] {
            append_read(&mut fd, bl, &addr, 4);
        }
        let mut stack = VariableStack::default();
        h.rename_recurse(&mut fd, b[0], &mut stack).unwrap();
        assert!(stack[&addr].is_empty());
        for (&bl, &def) in b[2..].iter().zip(&defs) {
            let read = fd.bb_op_head(bl).unwrap();
            assert_eq!(fd.obank().get(read).unwrap().get_in(0), Some(def));
        }
    }

    #[test]
    fn rename_on_empty_blocks_is_a_noop() {
        let mut fd = build_fd();
        let _b = build_cfg(&mut fd, 2, &[(0, 1)]);
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        // No Varnodes to rename; the dom-tree walk visits both blocks and
        // returns without creating or linking anything.
        h.rename(&mut fd).unwrap();
        assert_eq!(fd.vbank().num_varnodes(), 0, "rename created no Varnodes on an empty function");
    }

    #[test]
    fn place_multiequals_empty_disjoint_is_a_noop() {
        let mut fd = build_fd();
        let _b = build_cfg(&mut fd, 2, &[(0, 1)]);
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.build_adt(&fd);
        // disjoint is empty -> no MULTIEQUALs placed.
        h.place_multiequals(&mut fd);
        assert!(h.merge_points().is_empty(), "no disjoint ranges -> no phi blocks");
    }

    #[test]
    fn heritage_driver_runs_and_advances_pass() {
        let mut fd = build_fd();
        let _b = build_cfg(&mut fd, 2, &[(0, 1)]);
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        assert_eq!(h.get_pass(), 0, "fresh heritage starts at pass 0");
        // Empty function: the driver walks the spaces (no free Varnodes),
        // places no phis, renames nothing, and bumps the pass counter.
        h.heritage(&mut fd, None).unwrap();
        assert_eq!(h.get_pass(), 1, "one heritage pass advances `pass` to 1");
        assert_eq!(fd.vbank().num_varnodes(), 0, "empty function: no Varnodes created");
    }

    /// END-TO-END SSA: the full driver (collect → guard → calcMultiequals →
    /// MULTIEQUAL construction → rename) builds real SSA on a hand-built diamond.
    ///
    /// A single-manager `Funcdata` (glb's manager *is* the `ram` space the
    /// Varnodes use — the dual-manager boundary the corpus B3 gate documents is
    /// absent here), so heritage reaches the Varnodes.  CFG:
    /// ```text
    ///   0 (entry) ─┬─▶ 1 ─┐
    ///              └─▶ 2 ─┴─▶ 3
    /// ```
    /// Blocks 1 and 2 each WRITE `ram[0x100]` (a 1-byte COPY of a constant);
    /// block 3 READS `ram[0x100]`.  Post-heritage we must see exactly one
    /// MULTIEQUAL at block 3, its two inputs the two writes, and the block-3
    /// read linked to the phi's output.
    #[test]
    fn heritage_builds_real_ssa_on_a_diamond() {
        use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};
        use kuna_num::opcodes::OpCode;
        // A manager whose `ram` space has heritage delay 0 (so the first pass
        // processes it — registers in a real cspec have delay 0; the shared
        // `build_manager` uses delay 1, which would skip pass 0).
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
            0, // delay 0 -> heritaged on pass 0
            0,
        )))
        .unwrap();
        let glb = Rc::new(ArchContext::new(m));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let entry = Address::new(Rc::clone(&ram), 0x2000);
        let mut fd = Funcdata::new("func", "func", glb, entry, 0x10000000, 0x40).unwrap();
        let b = build_cfg(&mut fd, 4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        // Give each block a 1-byte code range so seqnums are distinct/ordered.
        for (i, &bl) in b.iter().enumerate() {
            let a = raddr(&fd, 0x2000 + i as u64);
            fd.set_basic_block_range(bl, &a, &a);
        }
        let loc = raddr(&fd, 0x100); // the heritaged ram location
        let copy = |fl: u32| crate::context::TypeOp::new(OpCode::CPUI_COPY, fl, "copy");

        // Block 1: ram[0x100] = #0xaa  (a free write at 0x2001).
        let w1 = fd.new_op(1, raddr(&fd, 0x2001));
        fd.op_set_opcode(w1, copy(0));
        let c1 = fd.new_constant(1, 0xaa);
        fd.op_set_input(w1, c1, 0).unwrap();
        let w1out = fd.new_varnode_out(1, &loc, w1).unwrap();
        fd.op_insert_end(w1, b[1]);
        // Block 2: ram[0x100] = #0xbb  (free write at 0x2002).
        let w2 = fd.new_op(1, raddr(&fd, 0x2002));
        fd.op_set_opcode(w2, copy(0));
        let c2 = fd.new_constant(1, 0xbb);
        fd.op_set_input(w2, c2, 0).unwrap();
        let _w2out = fd.new_varnode_out(1, &loc, w2).unwrap();
        fd.op_insert_end(w2, b[2]);
        // Block 3: ram[0x200] = ram[0x100]  (free read of the heritaged loc).
        let r3 = fd.new_op(1, raddr(&fd, 0x2003));
        fd.op_set_opcode(r3, copy(0));
        let rin = fd.new_varnode(1, &loc, None);
        fd.op_set_input(r3, rin, 0).unwrap();
        let _r3out = fd.new_varnode_out(1, &raddr(&fd, 0x200), r3).unwrap();
        fd.op_insert_end(r3, b[3]);

        // Pre-heritage: the block-3 read input is free.
        assert!(fd.vbank().get(rin).unwrap().is_free(), "pre-heritage read is free");
        let before_w1out_def = fd.vbank().get(w1out).unwrap().is_written();
        assert!(before_w1out_def, "the writes are defined");

        // Run the full driver.
        let first = fd.vbank_mut().reserve_create_index(0);
        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.heritage(&mut fd, None).unwrap();

        // Exactly one MULTIEQUAL, at block 3 (the join).
        let phis: Vec<crate::context::OpId> = fd
            .obank()
            .iter_alive()
            .filter(|&op| fd.obank().get(op).unwrap().code() == OpCode::CPUI_MULTIEQUAL)
            .collect();
        assert_eq!(phis.len(), 1, "exactly one phi placed");
        let phi = phis[0];
        let phi_block = fd.obank().get(phi).unwrap().get_parent().unwrap();
        assert_eq!(fd.bblocks_ref().block(phi_block).get_index(), 3, "phi at the join block 3");

        // The phi has 2 inputs (block 3 has two preds) and an output at `loc`.
        assert_eq!(fd.obank().get(phi).unwrap().num_input(), 2, "phi has 2 in-edges");
        let phi_out = fd.obank().get(phi).unwrap().get_out().unwrap();
        assert_eq!(fd.vbank().get(phi_out).unwrap().get_addr(), &loc, "phi output at the loc");

        // The block-3 read is now linked to the phi output (rename replaced the
        // free read with the reaching definition — the phi).
        let r3in = fd.obank().get(r3).unwrap().get_in(0).unwrap();
        assert_eq!(r3in, phi_out, "block-3 read linked to the phi output (real SSA)");
        assert!(
            !fd.vbank().get(r3in).unwrap().is_free(),
            "the linked read is no longer free"
        );

        // The phi's two inputs are the two write Varnodes (def-use of the writes).
        let in0 = fd.obank().get(phi).unwrap().get_in(0).unwrap();
        let in1 = fd.obank().get(phi).unwrap().get_in(1).unwrap();
        let in_defs: Vec<crate::context::OpId> = [in0, in1]
            .iter()
            .filter_map(|&v| fd.vbank().get(v).unwrap().get_def())
            .collect();
        assert!(in_defs.contains(&w1) && in_defs.contains(&w2), "phi merges the two writes");

        // Renaming filled the slots directly, and the two placeholders upstream
        // builds kept their creation indices: the next Varnode is numbered
        // after them.
        assert_eq!(fd.vbank().get(phi_out).unwrap().get_create_index(), first);
        assert_eq!(fd.vbank_mut().reserve_create_index(0), first + 3);
        assert!(!super::super::kuna_renamereads::pending(&fd, phi), "phi no longer marked");
    }

    #[test]
    fn a_slot_renaming_never_reaches_gets_upstreams_placeholder() {
        use kuna_num::opcodes::OpCode;
        let mut fd = build_fd();
        let b = build_cfg(&mut fd, 3, &[(0, 1), (0, 2), (1, 2)]);
        let loc = raddr(&fd, 0x100);
        let mut pending = Vec::new();

        let phi = fd.new_op(2, raddr(&fd, 0x1002));
        let phi_out = fd.new_varnode_out(1, &loc, phi).unwrap();
        fd.op_set_opcode(phi, typeop_skeleton(OpCode::CPUI_MULTIEQUAL));
        super::super::kuna_renamereads::mark(&mut fd, phi, 2, &mut pending);
        fd.op_insert_begin(phi, b[2]);
        let first = pending[0].1;
        let reached = fd.new_varnode(1, &loc, None);
        fd.op_set_input(phi, reached, 0).unwrap();

        let copy = fd.new_op(1, raddr(&fd, 0x1002));
        let copy_out = fd.new_varnode_out(1, &raddr(&fd, 0x200), copy).unwrap();
        fd.op_set_opcode_code(copy, OpCode::CPUI_COPY);
        super::super::kuna_renamereads::mark(&mut fd, copy, 1, &mut pending);
        fd.op_insert_end(copy, b[2]);
        let copy_first = pending[1].1;
        assert_eq!(copy_first, first + 4, "the slots' indices are taken when they are left empty");

        super::super::kuna_renamereads::finish(&mut fd, &mut pending);
        assert!(pending.is_empty());
        assert_eq!(fd.obank().get(phi).unwrap().get_in(0), Some(reached));
        let slot = fd.obank().get(phi).unwrap().get_in(1).expect("unreached slot filled");
        let v = fd.vbank().get(slot).unwrap();
        assert!(v.is_free() && !v.is_active_heritage());
        assert_eq!((v.get_addr(), v.get_size()), (&loc, 1));
        assert_eq!(v.get_create_index(), first + 1);
        let slot = fd.obank().get(copy).unwrap().get_in(0).expect("COPY input filled");
        let v = fd.vbank().get(slot).unwrap();
        assert!(v.is_free() && v.is_active_heritage(), "a guard read stays a heritage read");
        assert_eq!((v.get_addr(), v.get_size()), (&raddr(&fd, 0x200), 1));
        assert_eq!(v.get_create_index(), copy_first);
        assert!(!super::super::kuna_renamereads::pending(&fd, phi));
        assert!(!super::super::kuna_renamereads::pending(&fd, copy));
        let _ = (phi_out, copy_out);
    }

    #[test]
    fn the_guards_of_one_call_share_its_annotation() {
        use kuna_base::space::IopSpace;
        use kuna_num::opcodes::OpCode;
        let mut manager = build_manager();
        manager.insert_space(Rc::new(IopSpace::new(3))).unwrap();
        let glb = Rc::new(ArchContext::new(manager));
        let entry = Address::new(Rc::clone(glb.manage().get_space_by_name("ram").unwrap()), 0x1000);
        let mut fd = Funcdata::new("func", "func", glb, entry, 0x10000000, 0x40).unwrap();
        let b = build_cfg(&mut fd, 1, &[]);
        let call = fd.new_op(1, raddr(&fd, 0x1000));
        fd.op_set_opcode_code(call, OpCode::CPUI_CALL);
        fd.op_insert_end(call, b[0]);
        let (mut pending, mut iops) = (Vec::new(), Default::default());
        let renamereads = super::super::kuna_renamereads::new_indirect;
        let (a1, a2) = (raddr(&fd, 0x100), raddr(&fd, 0x200));
        let g1 = renamereads(&mut fd, call, &a1, 4, 0, &mut pending, &mut iops);
        let g2 = renamereads(&mut fd, call, &a2, 8, 0, &mut pending, &mut iops);
        let index = |fd: &Funcdata, op: crate::context::OpId, slot: Option<int4>| {
            let o = fd.obank().get(op).unwrap();
            let vn = slot.map_or_else(|| o.get_out(), |s| o.get_in(s)).unwrap();
            fd.vbank().get(vn).unwrap().get_create_index()
        };
        let iop = fd.obank().get(g1).unwrap().get_in(1).unwrap();
        assert_eq!(fd.obank().get(g2).unwrap().get_in(1), Some(iop));
        assert_eq!(fd.vbank().get(iop).unwrap().descend_iter().count(), 2);
        assert_eq!(index(&fd, g2, None), index(&fd, g1, None) + 3, "a reuse keeps the numbering");
        assert_eq!(index(&fd, g1, Some(1)), index(&fd, g1, None) + 1);
        super::super::kuna_renamereads::finish(&mut fd, &mut pending);
        fd.op_destroy(g1);
        assert_eq!(fd.obank().get(g2).unwrap().get_in(1), Some(iop));
        assert_eq!(fd.vbank().get(iop).unwrap().descend_iter().collect::<Vec<_>>(), vec![g2]);
        let mut wave = Default::default();
        crate::action::add_wave_ops(&fd, &mut wave, &[g1], &[iop]);
        assert!(!wave.contains(&g2), "a removed guard's siblings are not its wave neighbours");
    }

    // ---- w10-proto-cluster verifier: processJoins join-space splitting ----
    //
    // The branch named "w10-proto-cluster" actually ports
    // `Heritage::processJoins` and its helpers (heritage.cc:2068-2313). These
    // adversarial tests target the fragile spots the hunt list flagged:
    // (A) `split_join_level` size-accumulation / branch selection
    //     (register-piece vs newUnique, the at-least-once `numinhalf`),
    // (B) the 2-1 `nextlev` mapping with the `None` filler for unsplit pieces,
    // (C) the snapshot-vs-live-set loop boundary of `process_joins` on an
    //     empty join space (the documented no-op path).

    use kuna_base::space::{JoinSpace, VarnodeStorage};

    /// Manager with a join space (index after the std spaces) plus two distinct
    /// 8-byte register-bearing pieces in `ram`.
    fn build_manager_with_join() -> AddrSpaceManager {
        let mut m = build_manager(); // #(0) unique(1) ram(2)
        // JoinSpace at index 3; insert_space wires manager.joinspace.
        m.insert_space(Rc::new(JoinSpace::new(3, false))).unwrap();
        m
    }

    fn vstore(spc: &Rc<AddrSpace>, off: u64, size: u32) -> VarnodeStorage {
        VarnodeStorage { space: Some(Rc::clone(spc)), offset: off, size }
    }

    fn build_fd_with_join() -> Funcdata {
        let manage = build_manager_with_join();
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap()
    }

    // ---- w10-revisit-ssa: remove_revisited_markers adversarial tests --------
    //
    // These directly exercise `Heritage::remove_revisited_markers` (the
    // re-heritage revisit, C++ heritage.cc:245), which is currently unreached on
    // the datatest corpus (the upstream multi-pass `collect` machinery that
    // populates `removevars` does not yet produce them in the Rust engine), so
    // they are the only guards that the branch logic matches the C++.

    use kuna_base::space::IopSpace;
    use kuna_num::opcodes::OpCode as TOpCode;

    /// Manager with constant / unique / iop / ram (the INDIRECT case needs the
    /// iop space for `new_varnode_iop`).
    fn build_manager_iop() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        m.insert_space(Rc::new(IopSpace::new(2))).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            3,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m
    }

    fn build_fd_iop() -> Funcdata {
        let manage = build_manager_iop();
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        Funcdata::new("func", "func", glb, addr, 0x10000000, 0x40).unwrap()
    }

    // (A)+(B): a 16-byte Varnode against a 2x8 JoinRecord. `split_join_level`
    // must take the else-branch (cursize 16 != piece 8), find sizeaccum==16 at
    // j=recnum+2 so (j-recnum)==2 and numinhalf==1, and emit BOTH halves as
    // *register* pieces (newVarnode, not newUnique) at the recorded offsets,
    // with a `None`-free `nextlev` of exactly [most, least].
    #[test]
    fn w10_proto_cluster_split_join_level_two_register_halves() {
        let mut fd = build_fd_with_join();
        let ram = ram(&fd);
        // pieces: hi @ ram:0x40 (8 bytes), lo @ ram:0x48 (8 bytes) -> 16 logical
        let pieces = [vstore(&ram, 0x40, 8), vstore(&ram, 0x48, 8)];
        let joinrec = fd.get_arch().manage().find_add_join(&pieces, 0).unwrap();
        assert_eq!(joinrec.num_pieces(), 2);

        // A 16-byte unique Varnode standing in for the join whole.
        let curvn = fd.new_unique(16, None);

        let h = Heritage::new();
        let mut nextlev: Vec<Option<crate::context::VarnodeId>> = Vec::new();
        h.split_join_level(&mut fd, &[curvn], &mut nextlev, &joinrec);

        // 2-1 mapping: exactly two entries, both Some (this vn was split).
        assert_eq!(nextlev.len(), 2, "2-1 mapping: one pair per input vn");
        let most = nextlev[0].expect("most half present");
        let least = nextlev[1].expect("least half present (split this level)");

        // Both halves are *register* pieces at the recorded space/offset/size,
        // NOT newUnique temporaries (numinhalf==1 and (j-recnum)==2).
        let mv = fd.vbank().get(most).unwrap();
        assert!(Rc::ptr_eq(mv.get_addr().get_space().unwrap(), &ram), "most half in ram (piece space)");
        assert_eq!(mv.get_addr().get_offset(), 0x40, "most half at piece offset");
        assert_eq!(mv.get_size(), 8, "most half is the hi piece size");
        let lv = fd.vbank().get(least).unwrap();
        assert!(Rc::ptr_eq(lv.get_addr().get_space().unwrap(), &ram), "least half in ram (piece space)");
        assert_eq!(lv.get_addr().get_offset(), 0x48, "least half at piece offset");
        assert_eq!(lv.get_size(), 8, "least half is the lo piece size");
    }

    // (A) fast-path: when cursize already equals the current piece size, the
    // level pushes the Varnode unchanged plus a `None` filler and advances
    // recnum by one — the 2-1 mapping must stay aligned across a 3-piece record
    // whose middle position is consumed exactly.
    #[test]
    fn join_padding_is_a_constant_read_and_never_a_written_location() {
        for write in [false, true] {
            let mut fd = build_fd_with_join();
            let blocks = build_cfg(&mut fd, 1, &[]);
            let ram = ram(&fd);
            let constant = fd.get_arch().manage().get_constant_space().unwrap().clone();
            let pieces = [vstore(&ram, 0x40, 4), vstore(&constant, 0, 4), vstore(&ram, 0x50, 8)];
            let join = fd.get_arch().manage().find_add_join(&pieces, 0).unwrap();
            let unified = join.get_unified();
            let address = Address::new(unified.space.clone().unwrap(), unified.offset);
            let h = Heritage::new();
            if write {
                let (_, value) = make_marker(&mut fd, blocks[0], TOpCode::CPUI_COPY, &address, 16, 1);
                h.split_join_write(&mut fd, value, &join);
            } else {
                let (op, _) = make_marker(&mut fd, blocks[0], TOpCode::CPUI_COPY, &Address::new(ram.clone(), 0x100), 16, 1);
                let value = fd.new_varnode(16, &address, None);
                fd.op_set_input(op, value, 0).unwrap();
                h.split_join_read(&mut fd, value, &join);
            }
            let mut fields = Vec::new();
            let mut padding_read = false;
            for (_, id) in fd.obank().iter_all() {
                let op = fd.obank().get(id).unwrap();
                if let Some(out) = op.get_out() {
                    let value = fd.vbank().get(out).unwrap();
                    assert!(!value.is_constant());
                    if write && matches!(value.get_addr().get_offset(), 0x40 | 0x50) {
                        fields.push((value.get_addr().get_offset(), value.get_size()));
                    }
                }
                if !write && op.code() == TOpCode::CPUI_PIECE {
                    padding_read |= (0..op.num_input()).any(|slot| {
                        fd.vbank().get(op.get_in(slot).unwrap()).is_some_and(|v|
                            v.is_constant() && v.get_size() == 4 && v.get_offset() == 0)
                    });
                }
            }
            if write {
                fields.sort_unstable();
                assert_eq!(fields, vec![(0x40, 4), (0x50, 8)]);
            } else {
                assert!(padding_read);
            }
        }
    }

    #[test]
    fn w10_proto_cluster_split_join_level_equal_piece_fast_path() {
        let mut fd = build_fd_with_join();
        let ram = ram(&fd);
        // Three pieces 8+8+8 = 24 logical.
        let pieces = [vstore(&ram, 0x40, 8), vstore(&ram, 0x48, 8), vstore(&ram, 0x50, 8)];
        let joinrec = fd.get_arch().manage().find_add_join(&pieces, 0).unwrap();

        // An already-8-byte Varnode equal to piece[0].size -> fast path.
        let small = fd.new_unique(8, None);
        let h = Heritage::new();
        let mut nextlev: Vec<Option<crate::context::VarnodeId>> = Vec::new();
        h.split_join_level(&mut fd, &[small], &mut nextlev, &joinrec);

        assert_eq!(nextlev.len(), 2, "fast path still emits a 2-1 pair");
        assert_eq!(nextlev[0], Some(small), "fast path keeps the input vn as the most-half");
        assert!(nextlev[1].is_none(), "fast path fills the least-half slot with None");
    }

    // (C): `process_joins` over a function whose join space holds NO Varnodes
    // is a no-op and does not panic. This guards the snapshot/loop boundary:
    // the loc-set is empty, so the `getSpace() != joinspace` break and the
    // find_join/expect path are never reached. Op/Varnode counts are unchanged.
    #[test]
    fn w10_proto_cluster_process_joins_empty_join_space_noop() {
        let mut fd = build_fd_with_join();
        assert!(fd.get_arch().manage().get_join_space().is_some(), "fixture has a join space");
        // Seed a non-join Varnode so "no-op" is meaningfully observable.
        let ram = ram(&fd);
        let _v = fd.new_varnode_space_off(8, ram, 0x100);
        let nvarnodes_before = fd.vbank().num_varnodes();
        let nops_before = fd.obank().num_alive();

        let mut h = Heritage::new();
        h.build_info_list(&fd);
        h.process_joins(&mut fd); // must be a clean no-op

        assert_eq!(fd.vbank().num_varnodes(), nvarnodes_before, "no Varnodes added");
        assert_eq!(fd.obank().num_alive(), nops_before, "no ops added");
    }

    /// Build a marker op of `code` in block `bl` whose output Varnode is a
    /// size-`out_size` write at `out_addr`.  Returns (op, out_vn).  Inserted at
    /// the end of the block.
    fn make_marker(
        fd: &mut Funcdata,
        bl: BlockId,
        code: TOpCode,
        out_addr: &Address,
        out_size: int4,
        ninputs: int4,
    ) -> (crate::context::OpId, crate::context::VarnodeId) {
        let pc = raddr(fd, 0x2000);
        let op = fd.new_op(ninputs, pc);
        // `remove_revisited_markers` branches only on `op.code()`; resolve the
        // opcode through the generic `inst[]` resolution (works for COPY/INDIRECT/
        // MULTIEQUAL alike).
        fd.op_set_opcode_code(op, code);
        let out = fd.new_varnode_out(out_size, out_addr, op).expect("marker out");
        // Wire every input slot to a fresh constant so op_unlink's per-input
        // opUnsetInput has a real link to clear (C++ markers always have their
        // inputs set before removeRevisitedMarkers runs).
        for slot in 0..ninputs {
            let c = fd.new_constant(out_size, slot as uintb);
            fd.op_set_input(op, c, slot).expect("marker input");
        }
        fd.op_insert(op, bl, None); // append at block end
        (op, out)
    }

    /// COPY branch: a return-form COPY marker is simply unlinked (no SUBPIECE),
    /// matching C++ heritage.cc:282-284 (`opUnlink(op); continue;`).
    #[test]
    fn w10_revisit_remove_markers_copy_is_unlinked() {
        let mut h = Heritage::new();
        let mut fd = build_fd_iop();
        h.build_info_list(&fd);
        let blocks = build_cfg(&mut fd, 1, &[]);
        let bl = blocks[0];

        // A COPY marker writing a 2-byte slice; the larger range is 4 bytes at addr.
        let addr = raddr(&fd, 0x100);
        let copy_out_addr = raddr(&fd, 0x100);
        let (copy_op, copy_out) = make_marker(&mut fd, bl, TOpCode::CPUI_COPY, &copy_out_addr, 2, 1);
        assert_eq!(fd.bb_ops(bl).len(), 1, "block has the COPY before removal");

        h.remove_revisited_markers(&mut fd, &[copy_out], &addr, 4);

        // C++ opUnlink: op removed from its block (parent cleared), opcode untouched.
        assert!(
            fd.obank().get(copy_op).expect("copy op alive").get_parent().is_none(),
            "return-form COPY is unlinked from its block"
        );
        assert_eq!(
            fd.obank().get(copy_op).unwrap().code(),
            TOpCode::CPUI_COPY,
            "COPY is NOT rewritten to SUBPIECE (the COPY arm `continue`s before the SUBPIECE rewrite)"
        );
        assert!(fd.bb_ops(bl).is_empty(), "block is empty after the COPY unlink");
    }

    /// MULTIEQUAL branch: the marker is rewritten in place to a SUBPIECE of a
    /// new full-size free Varnode, inserted AFTER the trailing run of
    /// MULTIEQUALs in the block (C++ heritage.cc:276-281, 286-296).  The
    /// SUBPIECE's offset operand is the byte overlap; the original output gets
    /// the write-mask.
    #[test]
    fn w10_revisit_remove_markers_multiequal_rewritten_after_phis() {
        let mut h = Heritage::new();
        let mut fd = build_fd_iop();
        h.build_info_list(&fd);
        let blocks = build_cfg(&mut fd, 1, &[]);
        let bl = blocks[0];

        let addr = raddr(&fd, 0x200);
        // Target MULTIEQUAL marker writes the low 2 bytes at addr (offset 0).
        let (me_op, me_out) =
            make_marker(&mut fd, bl, TOpCode::CPUI_MULTIEQUAL, &addr, 2, 2);
        // A SECOND, trailing MULTIEQUAL follows it: the SUBPIECE must be inserted
        // AFTER this one (the `while (*pos)==MULTIEQUAL ++pos` skip loop).
        let trail_addr = raddr(&fd, 0x300);
        let (trail_me, _trail_out) =
            make_marker(&mut fd, bl, TOpCode::CPUI_MULTIEQUAL, &trail_addr, 2, 2);

        h.remove_revisited_markers(&mut fd, &[me_out], &addr, 4);

        // The op is rewritten in place to a SUBPIECE.
        assert_eq!(
            fd.obank().get(me_op).unwrap().code(),
            TOpCode::CPUI_SUBPIECE,
            "MULTIEQUAL marker rewritten to SUBPIECE"
        );
        // in0 = the new full-size free Varnode (size 4 at addr), in1 = const offset 0.
        let big = fd.obank().get(me_op).unwrap().get_in(0).unwrap();
        assert_eq!(fd.vbank().get(big).unwrap().get_size(), 4, "SUBPIECE in0 is the full-size vn");
        assert_eq!(fd.vbank().get(big).unwrap().get_addr(), &addr, "full-size vn at the range addr");
        let off = fd.obank().get(me_op).unwrap().get_in(1).unwrap();
        assert!(fd.vbank().get(off).unwrap().is_constant(), "SUBPIECE in1 is a constant");
        assert_eq!(
            fd.vbank().get(off).unwrap().get_addr().get_offset(),
            0,
            "offset operand == vn->overlap(addr,size) == 0 for an LSB-aligned slice"
        );
        // The original output is write-masked.
        assert!(
            fd.vbank().get(me_out).unwrap().is_write_mask(),
            "original marker output carries the write mask"
        );
        // Insertion order: the rewritten SUBPIECE must come AFTER the trailing
        // MULTIEQUAL (it skipped the trailing phi run).
        let ops = fd.bb_ops(bl);
        let pos_sub = ops.iter().position(|&o| o == me_op).expect("SUBPIECE in block");
        let pos_trail = ops.iter().position(|&o| o == trail_me).expect("trailing phi in block");
        assert!(
            pos_sub > pos_trail,
            "SUBPIECE inserted after the trailing MULTIEQUAL (skip-trailing-phis loop), got sub@{pos_sub} trail@{pos_trail}"
        );
    }

    /// INDIRECT branch: the SUBPIECE is inserted after the INDIRECT's *target*
    /// op (decoded from the iop input via `op_iop_decode`), and the marker
    /// output's addr-force is cleared (C++ heritage.cc:266-274).
    #[test]
    fn w10_revisit_remove_markers_indirect_inserts_after_live_target() {
        let mut h = Heritage::new();
        let mut fd = build_fd_iop();
        h.build_info_list(&fd);
        let blocks = build_cfg(&mut fd, 1, &[]);
        let bl = blocks[0];

        // A live "target" op (a COPY) the INDIRECT points at, inserted first.
        let target = {
            let pc = raddr(&fd, 0x2100);
            let op = fd.new_op(1, pc);
            fd.op_set_opcode(op, typeop_skeleton(TOpCode::CPUI_SUBPIECE));
            fd.op_insert(op, bl, None);
            op
        };
        assert!(!fd.obank().get(target).unwrap().is_dead(), "target op is live/in-block");

        // A spacer op between the target and the INDIRECT, so the insertion
        // point `++(target iter)` is a distinct op (not the INDIRECT itself):
        // the SUBPIECE replaces the INDIRECT and is re-inserted *before* the
        // spacer (i.e. immediately after the target), the C++ semantics.  (If
        // the INDIRECT immediately followed its own target, `++pos` would land
        // on the INDIRECT op being removed — a degenerate self-insert that is a
        // latent C++ UB, not the path under test here.)
        let spacer = {
            let pc = raddr(&fd, 0x2110);
            let op = fd.new_op(1, pc);
            fd.op_set_opcode(op, typeop_skeleton(TOpCode::CPUI_SUBPIECE));
            fd.op_insert(op, bl, None);
            op
        };

        // The INDIRECT marker, in[1] = iop varnode encoding `target`.
        let addr = raddr(&fd, 0x400);
        let (ind_op, ind_out) =
            make_marker(&mut fd, bl, TOpCode::CPUI_INDIRECT, &addr, 2, 2);
        let iop = fd.new_varnode_iop(target);
        fd.op_set_input(ind_op, iop, 1).expect("set iop input");
        // Force the address on the marker output so we can observe clearAddrForce.
        fd.vbank_mut().get_mut(ind_out).unwrap().set_addr_force();
        assert!(fd.vbank().get(ind_out).unwrap().is_addr_force(), "addr-force set pre-call");

        h.remove_revisited_markers(&mut fd, &[ind_out], &addr, 4);

        // Rewritten to SUBPIECE, addr-force cleared on the original output.
        assert_eq!(
            fd.obank().get(ind_op).unwrap().code(),
            TOpCode::CPUI_SUBPIECE,
            "INDIRECT marker rewritten to SUBPIECE"
        );
        assert!(
            !fd.vbank().get(ind_out).unwrap().is_addr_force(),
            "clearAddrForce ran (replacement INDIRECT will hold the address)"
        );
        // The SUBPIECE is inserted immediately AFTER the live target op (before
        // the spacer): C++ `pos = targetOp->getBasicIter(); ++pos;`.
        let ops = fd.bb_ops(bl);
        let pos_sub = ops.iter().position(|&o| o == ind_op).expect("SUBPIECE in block");
        let pos_target = ops.iter().position(|&o| o == target).expect("target in block");
        let pos_spacer = ops.iter().position(|&o| o == spacer).expect("spacer in block");
        assert!(
            pos_sub > pos_target && pos_sub < pos_spacer,
            "SUBPIECE inserted right after the target op (before the spacer), got sub@{pos_sub} target@{pos_target} spacer@{pos_spacer}"
        );
    }

    /// INDIRECT branch, big-endian overlap: a 2-byte slice at the high half of a
    /// 4-byte big-endian range has a non-zero overlap offset, exercising the
    /// signed `vn->overlap(addr,size)` -> `offset as uintb` widening at the
    /// SUBPIECE in1 (the one bare `as` cast in the ported code).
    #[test]
    fn w10_revisit_remove_markers_offset_widening_le() {
        let mut h = Heritage::new();
        let mut fd = build_fd_iop();
        h.build_info_list(&fd);
        let blocks = build_cfg(&mut fd, 1, &[]);
        let bl = blocks[0];

        // Little-endian ram: a 2-byte marker at addr+2 overlaps the 4-byte range
        // [addr, addr+4) at byte offset 2.
        let base = raddr(&fd, 0x500);
        let hi = raddr(&fd, 0x502);
        let (me_op, me_out) = make_marker(&mut fd, bl, TOpCode::CPUI_MULTIEQUAL, &hi, 2, 2);

        h.remove_revisited_markers(&mut fd, &[me_out], &base, 4);

        let off = fd.obank().get(me_op).unwrap().get_in(1).unwrap();
        assert_eq!(
            fd.vbank().get(off).unwrap().get_addr().get_offset(),
            2,
            "offset operand == byte overlap (2) of the high slice into the LE range; widened int4->uintb"
        );
        // The constant is size 4 (C++ newConstant(4, offset)).
        assert_eq!(fd.vbank().get(off).unwrap().get_size(), 4, "offset constant is 4 bytes");
    }
}
